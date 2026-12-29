# /// script
# requires-python = ">=3.11"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Offline loopback integration after uv has provisioned dependencies."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import AsyncExitStack
import argparse
import asyncio
import hashlib
import json
import secrets
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import asyncssh


async def check(binary, count, desktop):
    identity = asyncssh.generate_private_key("ssh-ed25519")
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    active = peak = 0
    ready = asyncio.Event()
    connections = 0
    logins = 0
    rejected_keys = []
    secret = secrets.token_hex(16)
    attempts = []
    otp = secrets.token_hex(4)
    challenge_replies = []
    keepalives = asyncio.Event()
    tree_commands = []

    class Endpoint(asyncssh.SSHServer):
        def connection_made(self, conn):
            nonlocal connections
            connections += 1

        def begin_auth(self, username):
            nonlocal logins
            logins += 1
            return True

        def kbdint_auth_supported(self):
            return True

        def get_kbdint_challenge(self, username, lang, submethods):
            self.round = 0
            cases = {
                "escape": ("", "unsafe\x1b[2J", "", [("OTP", False)]),
                "bidi": ("", "", "", [("unsafe\u202e", True)]),
                "long": ("", "", "", [("unsafe" * 50, False)]),
                "many": ("unsafe", "", "", [("OTP", False)] * 5),
                "loop": ("", "", "", []),
            }
            return cases.get(username, ("MFA", "Verify\nlogin", "", [("Password", False)]))

        async def validate_kbdint_response(self, username, responses):
            self.round += 1
            challenge_replies.append(len(responses))
            if username == "loop":
                return ("", "", "", [])
            if username == "delayed":
                await asyncio.sleep(4)
                return True
            if self.round == 1 and responses == [secret]:
                return ("", "", "", [("OTP", True), ("PIN", False)])
            return self.round == 2 and responses == [otp, secret]

        def public_key_auth_supported(self):
            return True

        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            attempts.append(password == secret and username == "tester")
            return attempts[-1]

        def validate_public_key(self, username, key):
            if username != "tester" and key == identity.convert_to_public():
                rejected_keys.append(username)
            return username == "tester" and key == identity.convert_to_public()

    class FileServer(asyncssh.SFTPServer):
        async def scandir(self, path):
            if path.endswith(b"many"):
                for i in range(600):
                    yield asyncssh.SFTPName(f"entry-{i}".encode(), attrs=asyncssh.SFTPAttrs(
                        permissions=stat.S_IFREG | 0o600, size=i))
                return
            if path.endswith(b"browse"):
                # Emit POSIX entries even on Windows, without creating symlinks or devices.
                for name, mode in ((b"alias", stat.S_IFLNK), (b"pipe", stat.S_IFIFO),
                                   (b"12:00", stat.S_IFREG)):
                    yield asyncssh.SFTPName(name, attrs=asyncssh.SFTPAttrs(permissions=mode | 0o600))
            if path.endswith(b"mixed"):
                for name in (b"invalid\nname", b"a/b", b"z" * 260):
                    yield asyncssh.SFTPName(name, attrs=asyncssh.SFTPAttrs(permissions=stat.S_IFREG))
            async for entry in super().scandir(path):
                if path.endswith(b"browse") and entry.filename in (b"alias", b"pipe"):
                    continue
                yield entry

        def lstat(self, path):
            if path.endswith(b"alias"):
                return asyncssh.SFTPAttrs(permissions=stat.S_IFLNK | 0o777)
            if path.endswith(b"pipe"):
                return asyncssh.SFTPAttrs(permissions=stat.S_IFIFO | 0o600)
            return super().lstat(path)

        async def read(self, file_obj, offset, size):
            if file_obj is self.download:
                if self.mode in {b"broken", b"short", b"growing"} and offset > 0:
                    # Let the server process a client's close between pipelined
                    # reads after we deliberately interrupt or corrupt a reply.
                    await asyncio.sleep(0)
                if self.mode == b"broken" and offset > 0:
                    raise asyncssh.SFTPFailure("Interrupted download")
                if self.mode == b"short" and offset > 0:
                    return b""
                if self.mode == b"race" and offset == 0:
                    (root / "race").write_bytes(b"created concurrently")
                if self.mode == b"growing" and offset == 0:
                    return super().read(file_obj, offset, size) + b"!"
            return super().read(file_obj, offset, size)

        def open(self, path, pflags, attrs):
            if path.endswith(b"/denied.c"):
                raise asyncssh.SFTPPermissionDenied("Fixture rejected this file")
            if path.endswith(b"/tamper.c") and pflags & asyncssh.FXF_READ:
                (remote / "altered/tamper.c").write_bytes(b"bad")
            file_obj = super().open(path, pflags, attrs)
            self.download = file_obj
            self.mode = path.rsplit(b"/", 1)[-1]
            return file_obj

    async def process(proc):
        nonlocal active, peak
        if proc.command is None:
            assert proc.get_terminal_type() == "xterm-256color"
            proc.stdout.write("READY\n")
            proc.stdout.write("pty " + await proc.stdin.readline())
            proc.exit(0)
        elif proc.command == "compile":
            proc.stderr.write("diagnostic\n")
            proc.stdout.write("output\n")
            proc.exit(23)
        elif proc.command == "wait-keepalive":
            # Observe an actual OpenSSH global request on this one fixture.
            conn = proc.get_extra_info("connection")
            respond = conn._process_keepalive_at_openssh_dot_com_global_request

            def observed(packet):
                respond(packet)
                keepalives.set()

            conn._process_keepalive_at_openssh_dot_com_global_request = observed
            await asyncio.wait_for(keepalives.wait(), 6)
            proc.exit(0)
        elif proc.command.startswith("cd ./"):
            tree_commands.append(proc.command)
            # Verify the uploaded source only. Never run shell input or uploaded code.
            if proc.command == "cd ./build-001 || exit 125\ncheck-upload":
                path = remote / "build-001/app/sample.py"
            elif proc.command == "cd ./project-build || exit 125\ncheck-upload":
                path = remote / "project-build/Components/app/sample.py"
                assert (remote / "project-build/Libs/driver/device.h").read_bytes() == b"#define LED 1\n"
            else:
                proc.exit(98)
                return
            compile(path.read_bytes(), "sample.py", "exec")
            proc.stdout.write("TREE-COMPILE-PASSED\n")
            proc.exit(0)
        elif proc.command == "verify-tree":
            # Only parse a known fixture, never execute uploaded code.
            content = (remote / "sample.py").read_bytes()
            compile(content, "sample.py", "exec")
            assert content == b"result = 6 * 7\n"
            proc.stdout.write("MINT-COMPILE-PASSED\n")
            proc.exit(0)
        elif proc.command == "burst":
            active += 1
            peak = max(active, peak)
            if active == count:
                ready.set()
            try:
                await asyncio.wait_for(ready.wait(), 75)
                for i in range(512):
                    proc.stdout.write(f"frame-{i:04}\n")
                proc.exit(0)
            finally:
                active -= 1
        else:
            proc.exit(99)

    with tempfile.TemporaryDirectory(prefix="mint ssh ") as tmp:
        root = Path(tmp)
        remote = root / "files"
        remote.mkdir()
        key = root / "identity"
        key.write_bytes(identity.export_private_key("openssh"))
        catalog = root / "hosts.json"
        async with await asyncssh.listen(
            "127.0.0.1", 0, server_factory=Endpoint, server_host_keys=[host_key],
            process_factory=process,
            sftp_factory=lambda ch: FileServer(ch, chroot=str(remote)),
        ) as server:
            item = dict(id="one", group="lab/test", host="127.0.0.1",
                        port=server.get_port(), user="tester", identity=str(key),
                        fingerprint=host_key.get_fingerprint(),
                        tasks={"build": "compile", "stream": "burst", "verify": "verify-tree",
                               "check": "check-upload"})

            async def call(*args, expected=0, data=b"", inventory_sha=None, probe=False, quick=False):
                flags = ["--expected-sha256", inventory_sha] if inventory_sha else []
                flags += ["--fingerprint"] if probe else ["--quick-shell"] if quick else [catalog]
                p = await asyncio.to_thread(
                    subprocess.run, [binary, *flags, *args], input=data, capture_output=True, timeout=45)
                out, err = p.stdout, p.stderr
                assert p.returncode == expected, (args, p.returncode, out[:150], err[:500])
                return out, err

            catalog.write_text(json.dumps([item, item]))
            assert b"duplicate" in (await call(expected=1))[1]
            catalog.write_text(json.dumps([dict(item, fingerprint=identity.get_fingerprint())]))
            # Rejecting a bad pin deliberately drops the transport during the handshake.
            # The loopback listener can observe a reset when closing the socket.
            loop = asyncio.get_running_loop()
            unexpected = []

            def on_error(loop, ctx):
                if not isinstance(ctx.get("exception"), ConnectionResetError):
                    unexpected.append(ctx)

            loop.set_exception_handler(on_error)
            password_host = dict(item, auth="password", identity="", prompt=False)
            interactive = dict(password_host, auth="interactive")
            try:
                host, port = item["host"], str(item["port"])
                out, err = await call(host, port, probe=True)
                out_pin = (item["fingerprint"] + "\n").encode()
                assert out == out_pin and not err
                assert connections == 1 and logins == 0
                for args in [(host, "0"), (host, "65536"), (host, port, host)]:
                    out, err = await call(*args, probe=True, expected=1)
                    assert not out and err
                assert connections == 1
                for value in ["0", "120"]:
                    assert await call(host, port, value, probe=True) == (out_pin, b"")
                for args in [(host, port, "121"), (host, port, "3", "extra")]:
                    await call(*args, probe=True, expected=1)
                assert connections == 3 and logins == 0
                assert b"host key" in (await call("one", "run", "build", expected=1))[1]
                for args in [("list-json", "."), ("get", "f", root / "missing", "--max-bytes", "1")]:
                    out, err = await call("one", *args, expected=1)
                    assert out == b"" and b"host key" in err
                assert logins == 0
                if sys.platform == "win32":
                    from conpty_fixture import console
                    quick = (host, port, "tester", item["fingerprint"])
                    await console(binary, None, [], False, quick=(*quick[:3], identity.get_fingerprint()))
                    catalog.write_text(json.dumps([dict(interactive, fingerprint=identity.get_fingerprint())]))
                    await console(binary, catalog, [], False)
                    wrong = dict(password_host, fingerprint=identity.get_fingerprint())
                    catalog.write_text(json.dumps([wrong]))
                    await console(binary, catalog, [], False)
                    assert logins == 0
                    catalog.write_text(json.dumps([password_host]))
                    await console(binary, catalog, [""], False)
                    assert not attempts
                    await console(binary, catalog, ["incorrect-one", "incorrect-two", "incorrect-three"], False)
                    assert attempts == [False] * 3
                    await console(binary, catalog, ["incorrect-four", secret], True)
                    assert attempts == [False] * 4 + [True]
                    print("PASS: interactive password login, cancellation, hidden input and retry")
                    await console(binary, None, [secret], True, quick=quick, visible=[host, port])
                    assert attempts[-1]
                    before = connections
                    for invalid in [quick[:3], (*quick, "shell"), (*quick[:3], "SHA256:" + "!" * 43)]:
                        await console(binary, None, [], False, quick=invalid)
                    assert connections == before
                    for mode in ["escape", "bidi", "long", "many"]:
                        catalog.write_text(json.dumps([dict(interactive, user=mode)]))
                        await console(binary, catalog, [], False, absent=["unsafe"])
                    catalog.write_text(json.dumps([interactive]))
                    await console(binary, catalog, [""], False)
                    await console(binary, catalog, ["x" * 1025], False)
                    assert not challenge_replies
                    await console(binary, catalog, [secret, otp, secret], True,
                                  visible=[host, port, "MFA", "Password", "OTP", "PIN"])
                    assert challenge_replies == [1, 2]
                    catalog.write_text(json.dumps([dict(interactive, user="loop")]))
                    await console(binary, catalog, [], False)
                    assert challenge_replies[2:] == [0] * 8
                    catalog.write_text(json.dumps([dict(interactive, user="delayed", timeout=1)]))
                    await console(binary, catalog, [secret], False, visible=["交互式验证超时"])
                    assert challenge_replies[-1] == 1
                    print("PASS: pinned quick shell, multi-round OTP, echo suppression and challenge bounds")
                await asyncio.sleep(0.1)
            finally:
                loop.set_exception_handler(None)
            assert not unexpected, unexpected
            before = connections
            for invalid in [dict(prompt=True), dict(identity=str(key)), dict(fingerprint=""),
                            dict(auth="interactive", prompt=True), dict(auth="interactive", identity=str(key)),
                            dict(keepalive=3601), dict(keepalive=-1), dict(timeout=121), dict(timeout=-1),
                            dict(auth="unknown"), dict(password="")]:
                catalog.write_text(json.dumps([dict(password_host, **invalid)]))
                await call(expected=1)
            for entry in [password_host, interactive]:
                catalog.write_text(json.dumps([entry]))
                assert b"lab/test/one" in (await call())[0]
                for args in [("shell",), ("run", "build"), ("ls", "."), ("list-json", "."),
                             ("put", "file", "file"), ("get", "file", "file"), ("put-tree", "plan")]:
                    out, err = await call("one", *args, expected=1)
                    assert not out and err
            await call(host, port, "tester", item["fingerprint"], quick=True, expected=1)
            assert connections == before
            print("PASS: fingerprint only, no user authentication, no password over pipes or tasks")
            async def silent(reader, writer):
                try:
                    await reader.read()
                finally:
                    writer.close()

            async with await asyncio.start_server(silent, host, 0) as stalled:
                stalled_port = stalled.sockets[0].getsockname()[1]
                catalog.write_text(json.dumps([dict(item, port=stalled_port, timeout=1, keepalive=0)]))
                start = time.monotonic()
                failed = await asyncio.wait_for(asyncio.gather(
                    call(host, str(stalled_port), "1", probe=True, expected=1),
                    call("one", "run", "build", expected=1),
                ), 6)
                assert time.monotonic() - start >= 0.9
                assert all(not out and err for out, err in failed)
            catalog.write_text(json.dumps([dict(item, keepalive=1, timeout=120, tasks={"wait": "wait-keepalive"})]))
            await call("one", "run", "wait")
            assert keepalives.is_set()
            print("PASS: configured handshake and fingerprint timeouts, SSH keepalive")
            catalog.write_text(json.dumps([dict(item, user="other")]))
            out, err = await call("one", "run", "build", expected=1)
            assert "other" in rejected_keys and not out and err and str(key).encode() not in err
            catalog.write_text(json.dumps([item]))
            assert b"lab/test/one" in (await call())[0]
            assert b"Unknown task" in (await call("one", "run", "missing", expected=1))[1]
            assert (await call("one", "run", "build", expected=23)) == (b"output\n", b"diagnostic\n")
            assert b"pty hello" in (await call("one", "shell", data=b"hello\n"))[0]
            source, dest = root / "source", root / "download"
            payload = bytes(range(256)) * 1025
            source.write_bytes(payload)
            await call("one", "put", source, "test.bin")
            assert b"test.bin" in (await call("one", "ls", "."))[0]
            await call("one", "get", "test.bin", dest)
            source.write_bytes(b"new")
            await call("one", "put", source, "test.bin", expected=1)
            await call("one", "get", "test.bin", dest, expected=1)
            assert dest.read_bytes() == (remote / "test.bin").read_bytes() == payload

            before = connections
            catalog.write_text(json.dumps([dict(item, prompt=True)]))
            await call("one", "list-json", ".", expected=1)
            await call("one", "get", "test.bin", root / "unused", "--max-bytes", "32", expected=1)
            catalog.write_text(json.dumps([item]))
            await call("one", "list-json", ".", expected=1, inventory_sha="0" * 64)
            for path in ("../outside", "a//b", "a/./b", "a\\b", "12:00", "//share", "bad\nname"):
                await call("one", "list-json", path, expected=1)
                await call("one", "get", path, root / "unused", expected=1)
            for path in ("unused:stream", "COM1.log", "nul", "aux.txt", "unsafe."):
                await call("one", "get", "test.bin", root / path, expected=1)
            await call("one", "get", "test.bin", root / "unused", "--max-bytes", "-2", expected=1)
            assert connections == before and not (root / "unused").exists()

            browse = remote / "browse"
            # The backing files are accessible if a client skips lstat checks.
            (browse / "alias/child").mkdir(parents=True)
            (browse / "alias/f").write_bytes(payload)
            (browse / "pipe").write_bytes(payload)
            (browse / "child").mkdir(parents=True)
            (browse / "报告 1.txt").write_bytes(payload)
            (remote / "many").mkdir()
            (remote / "mixed").mkdir()
            (remote / "mixed/visible").write_bytes(b"")
            digest = hashlib.sha256(catalog.read_bytes()).hexdigest()

            async def listing(path):
                out, err = await call("one", "list-json", path, inventory_sha=digest)
                assert not err and len(out.splitlines()) == 1, (path, err)
                return json.loads(out.decode("utf-8"))

            assert not (await listing("."))["truncated"]
            assert (await listing("/browse/child")) == {"entries": [], "truncated": False}
            result = await listing("browse")
            kinds = {entry["name"]: entry["kind"] for entry in result["entries"]}
            assert not result["truncated"] and kinds == {
                "alias": "link", "pipe": "other", "12:00": "file", "child": "dir", "报告 1.txt": "file"}
            assert any(e["size"] == len(payload) for e in result["entries"] if e["name"] == "报告 1.txt")
            mixed = await listing("mixed")
            assert mixed == {"entries": [{"name": "visible", "kind": "file", "size": 0}], "truncated": True}
            many = await listing("many")
            assert many["truncated"] and len(many["entries"]) == 200
            assert {e["size"] for e in many["entries"]} == set(range(200))
            await call("one", "list-json", "browse/alias", expected=1)
            await call("one", "list-json", "browse/alias/child", expected=1)
            for name in ("browse/alias", "browse/alias/f", "browse/pipe", "browse/child"):
                await call("one", "get", name, root / "unused", expected=1)
            assert not (root / "unused").exists()

            target = root / "下载报告"
            await call("one", "get", "browse/报告 1.txt", target, "--max-bytes", str(len(payload) - 1), expected=1)
            assert not target.exists()
            await call("one", "get", "browse/报告 1.txt", target, "--max-bytes", str(len(payload)),
                       inventory_sha=digest)
            assert target.read_bytes() == payload
            await call("one", "get", "mixed/visible", root / "empty", "--max-bytes", "0")
            assert (root / "empty").read_bytes() == b""
            for name in ("broken", "short", "race", "growing"):
                body = b"x" if name == "growing" else payload
                (remote / name).write_bytes(body)
                await call("one", "get", name, root / name, "--max-bytes", str(len(body)), expected=1)
                if name == "race":
                    assert (root / name).read_bytes() == b"created concurrently"
                else:
                    assert not (root / name).exists()
                assert not list(root.glob(".mint-*.part"))
            print("PASS: bounded SFTP JSON listing, pinned non-interactive access, staged no-overwrite downloads")
            checkout = root / "multi repo"
            for part in ("app", "lib"):
                (checkout / part / ".git").mkdir(parents=True)
            files = ["app/sample.py", "lib/a file.bin", "lib/empty.c"]
            sample = checkout / files[0]
            sample.write_bytes(b"result = 7 * 6\n")
            (checkout / files[1]).write_bytes(payload)
            (checkout / files[2]).write_bytes(b"")
            (checkout / "unlisted.c").write_bytes(b"not selected")
            (checkout / "app/.git/config").write_bytes(b"private")
            (checkout / "id_ed25519").write_bytes(b"private")
            (checkout / "cert.pem").write_bytes(b"private")
            (checkout / "disguised.txt").write_bytes(key.read_bytes())
            (checkout / "linked.c").hardlink_to(source)
            plan = root / "file list.json"
            spec = dict(root=str(checkout), directory="build-001", files=files, task="check")

            def save_plan(**updates):
                plan.write_text(json.dumps(dict(spec, **updates)), encoding="utf-8-sig")

            async def preview():
                return json.loads((await call("one", "put-tree", plan))[0])

            async def apply(approval, expected=0):
                return await call("one", "put-tree", plan, "--apply", approval, expected=expected)

            before = connections
            for bad in ["../source", "app//sample.py", "app/../lib/empty.c", "app/.git/config",
                        "linked.c", "id_ed25519", "cert.pem", "disguised.txt", "C:/secret", "lib\\empty.c"]:
                save_plan(files=[bad])
                await call("one", "put-tree", plan, expected=1)
            for bad in [dict(files=files * 2), dict(directory="../escape"), dict(directory="a;echo"),
                        dict(task="missing"), dict(root=str(checkout / "app/.git"), files=["config"])]:
                save_plan(**bad)
                await call("one", "put-tree", plan, expected=1)
            save_plan()
            review = await preview()
            assert [row["path"] for row in review["files"]] == files
            assert review["files"][1]["sha256"] == hashlib.sha256(payload).hexdigest()
            changed = dict(item, tasks=dict(item["tasks"], check="different-command"))
            catalog.write_text(json.dumps([changed]))
            assert b"Preview changed" in (await apply(review["approval"], 1))[1]
            catalog.write_text(json.dumps([item]))
            sample.write_bytes(b"result = 0\n")
            assert b"Preview changed" in (await apply(review["approval"], 1))[1]
            assert connections == before and not (remote / "build-001").exists()
            review = await preview()
            result, _ = await apply(review["approval"])
            assert connections == before + 1 and len(tree_commands) == 1
            rows = result.splitlines()
            assert rows[-1] == b"TREE-COMPILE-PASSED"
            assert [json.loads(row)["verified"] for row in rows[:-1]] == files
            for path in files:
                assert (remote / "build-001" / path).read_bytes() == (checkout / path).read_bytes()
            assert not (remote / "build-001/unlisted.c").exists()
            await apply(review["approval"], 1)
            assert len(tree_commands) == 1
            (remote / "existing").mkdir()
            save_plan(directory="existing")
            await apply((await preview())["approval"], 1)
            assert not list((remote / "existing").iterdir()) and len(tree_commands) == 1
            (checkout / "denied.c").write_bytes(b"int x;")
            save_plan(directory="partial", files=[files[0], "denied.c", files[1]])
            partial, error = await apply((await preview())["approval"], 1)
            assert b"No task started" in error and len(tree_commands) == 1
            rows = [json.loads(row) for row in partial.splitlines()]
            assert rows[0]["verified"] == files[0]
            assert [row["unverified"] for row in rows[1:]] == ["denied.c", files[1]]
            assert (remote / "partial" / files[0]).read_bytes() == sample.read_bytes()
            assert not (remote / "partial" / files[1]).exists()
            (checkout / "tamper.c").write_bytes(b"abc")
            save_plan(directory="altered", files=["tamper.c"])
            _, error = await apply((await preview())["approval"], 1)
            assert b"verification failed" in error and len(tree_commands) == 1
            save_plan(directory="no-task", task=None, files=[files[0]])
            await apply((await preview())["approval"])
            assert len(tree_commands) == 1
            print("PASS: put-tree preview, path checks, one connection, readback, compile and partial failure")
            async with AsyncExitStack() as stack:
                fleet = []
                for i in range(count):
                    key_i = asyncssh.generate_private_key("ssh-ed25519")
                    listener = await stack.enter_async_context(await asyncssh.listen(
                        "127.0.0.1", 0, server_factory=Endpoint, server_host_keys=[key_i],
                        process_factory=process))
                    fleet.append(dict(item, id=f"node-{i}", port=listener.get_port(),
                                      fingerprint=key_i.get_fingerprint()))
                catalog.write_text(json.dumps(fleet))
                start = time.monotonic()
                results = await asyncio.gather(*(call(h["id"], "run", "stream") for h in fleet))
                duration = time.monotonic() - start
                if desktop:
                    assert active == 0 and peak == count
                    peak = 0
                    ready.clear()
                    catalog.write_text(json.dumps([item, *fleet]))
                    test = Path(__file__).with_name("test-project.ps1")
                    command = ["powershell.exe", "-NoProfile", "-NonInteractive", "-File", test,
                               "-Binary", binary, "-Catalog", catalog, "-Desktop", desktop.resolve(strict=True),
                               "-Count", str(count)]
                    ps = await asyncio.to_thread(subprocess.run, command)
                    assert ps.returncode == 0, "Desktop project integration failed"
            frames = b"".join(f"frame-{i:04}\n".encode() for i in range(512))
            assert all(out == frames and not err for out, err in results)
            assert peak == count and active == 0
            print(f"PASS: pin, auth, PTY, exit, SFTP, {peak} concurrent SSH x 512 frames in {duration:.2f}s")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("binary", type=Path)
    parser.add_argument("--count", type=int, choices=range(1, 33), default=16)
    parser.add_argument("--desktop", type=Path, help="checkout or extracted Mint package root")
    opts = parser.parse_args()
    # On Windows a Proactor shutdown racing the SSH disconnect can raise
    # WSAECONNRESET before asyncio detaches the client, hanging wait_closed().
    # Use the same selector as check_channel.py and run child processes on
    # workers. The fleet waits for every client before producing output.
    with asyncio.Runner(loop_factory=asyncio.SelectorEventLoop) as runner:
        runner.get_loop().set_default_executor(ThreadPoolExecutor(max_workers=opts.count + 4))
        runner.run(check(opts.binary.resolve(strict=True), opts.count, opts.desktop))
