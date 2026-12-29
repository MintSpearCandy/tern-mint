# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""One private ConPTY, a local pipe and one loopback SSH authentication."""
import asyncio
from contextlib import asynccontextmanager, contextmanager
import ctypes as c
import json
import msvcrt
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys
import tempfile
import time

import asyncssh

from conpty_fixture import console, kernel


@contextmanager
def connect(path, pid):
    assert re.fullmatch(r"\\\\\.\\pipe\\tern-mint-(files|trust|forward|auth)-[0-9a-f]{32}", path)
    kernel.CreateFileW.restype = c.c_void_p
    deadline = time.monotonic() + 3
    while True:
        # Read/write, OPEN_EXISTING, SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION
        handle = kernel.CreateFileW(path, 0xc0000000, 0, None, 3, 0x110000, None)
        if handle != c.c_void_p(-1).value:
            break
        error = c.get_last_error()
        if error not in (2, 231) or time.monotonic() >= deadline:
            raise c.WinError(error)
        time.sleep(.02)
    fd = msvcrt.open_osfhandle(handle, os.O_RDWR | os.O_BINARY)
    with os.fdopen(fd, "r+b", buffering=0) as pipe:
        reported = c.c_uint32()
        if kernel.GetNamedPipeServerProcessId(c.c_void_p(handle), c.byref(reported)):
            assert reported.value == pid
        else:
            assert len(sys.argv) == 3 and c.get_last_error() in (109, 233)
        with os.fdopen(os.dup(fd), "rb") as reader:
            yield pipe, reader


def intruder(path, pid):
    with connect(path, pid) as (pipe, _):
        count = c.c_uint32()
        data = c.create_string_buffer(1)
        raw = c.c_void_p(msvcrt.get_osfhandle(pipe.fileno()))
        assert not kernel.ReadFile(raw, data, 1, c.byref(count), None)
        assert c.get_last_error() in (109, 233) and count.value == 0


@asynccontextmanager
async def attach(path, pid):
    # A previous view may still be finishing the removal of its staging file.
    # Keep the loopback server runnable while waiting for a free pipe.
    client = connect(path, pid)
    pair = await asyncio.to_thread(client.__enter__)
    try:
        yield pair
    finally:
        client.__exit__(None, None, None)


async def check_file_ops(request, remote):
    await request("mkdir", "inspect", "changed")
    folder = remote / "inspect"
    assert folder.is_dir()
    await request("mkdir", "inspect", "error")
    await request("mkdir", "inspect/新目录", "changed")
    await request("rename", "inspect/新目录", "changed", to="inspect/config")
    assert (folder / "config").is_dir() and not (folder / "新目录").exists()

    content = 'name: "样例"\r\n\tport: 8008\n'.encode()
    source = folder / "draft.yaml"
    source.write_bytes(content)
    os.utime(source, (1700000000, 1700000000))
    page = await request("list", "inspect", "listing")
    row = next(e for e in page["entries"] if e["name"] == "draft.yaml")
    assert row["size"] == len(content) and row["mtime"] == 1700000000
    assert row["mode"] == stat.S_IMODE(source.stat().st_mode)
    preview = await request("preview", "inspect/draft.yaml", "text",
                            size=row["size"], mtime=row["mtime"])
    assert preview["text"].encode() == content
    await request("preview", "inspect/draft.yaml", "error", size=len(content) - 1)
    await request("preview", "inspect/draft.yaml", "error", size=len(content), mtime=row["mtime"] - 1)
    attrs = {k: row[k] for k in ("kind", "size", "mtime")}
    for stale in [dict(kind="dir"), dict(size=len(content) + 1), dict(mtime=row["mtime"] - 1)]:
        await request("rename", "inspect/draft.yaml", "error", to="inspect/stale", expected=attrs | stale)
    await request("rename", "inspect/draft.yaml", "error", to="inspect/config")
    await request("rename", "inspect/draft.yaml", "error", to="other.yaml")
    await request("rename", "inspect/draft.yaml", "error", to="inspect/raced.yaml")
    assert (folder / "raced.yaml").read_bytes() == b"other writer"
    assert source.read_bytes() == content and not (remote / "other.yaml").exists()
    await request("rename", "inspect/draft.yaml", "changed", to="inspect/最终.yaml", expected=attrs)
    assert not source.exists() and (folder / "最终.yaml").read_bytes() == content

    limit = 64 * 1024
    text = folder / "tail.txt"
    text.write_bytes(b"\n" * limit)
    largest = await request("preview", "inspect/tail.txt", "text", size=limit)
    assert largest["text"] == "\n" * limit
    assert (await request("preview", "empty", "text", size=0))["text"] == ""
    for data in [b"a" * (limit + 1), b"bad\x00", b"bad\xff", b"\x1b[3m", "a\u202eb".encode()]:
        text.write_bytes(data)
        refused = await request("preview", "inspect/tail.txt", "error", size=len(data))
        assert "text" not in refused
    # LSTAT said these were regular, short files. The helper must check
    # the opened file and stop exactly at the selected byte count.
    for name in ["changed-at-open", "extra-data", "missing-eof"]:
        (folder / name).write_bytes(b"abc")
        refused = await request("preview", f"inspect/{name}", "error", size=3)
        assert "text" not in refused
    for name in ["virtual-link", "virtual-fifo", "inspect/config"]:
        await request("preview", name, "error", size=0)
    for name in ["virtual-link", "virtual-fifo"]:
        await request("mkdir", name + "/folder", "error")
        await request("rename", name, "error", to="renamed")
    await request("mkdir", "inspect/../escaped", "error")
    await request("mkdir", "inspect/\u202ehidden", "error")
    assert not (remote / "escaped").exists()


async def check(binary, root):
    local, remote = root / "local", root / "remote"
    local.mkdir()
    remote.mkdir()
    (remote / "中文 目录").mkdir()
    for i in range(205):
        (remote / "中文 目录" / str(i)).touch()
    payload = secrets.token_bytes(1024 * 1024)
    (remote / "data.bin").write_bytes(payload)
    (remote / "new-version").write_bytes(secrets.token_bytes(len(payload)))
    os.utime(remote / "data.bin", (1700000000, 1700000000))
    os.utime(remote / "new-version", (1700000002, 1700000002))
    (remote / "write-fault").mkdir()
    (remote / "remove-fault").mkdir()
    (local / "upload.bin").write_bytes(payload)
    (local / "empty").touch()
    (remote / "empty").touch()
    passwords = []
    shell_input = []
    gated_download = False
    after_exit = []
    authenticated, end_shell, closed = asyncio.Event(), asyncio.Event(), asyncio.Event()
    dedicated, listing, resume = False, asyncio.Event(), asyncio.Event()
    secret = secrets.token_hex(18)
    key = asyncssh.generate_private_key("ssh-ed25519")
    nonce = secrets.token_hex(16)
    name = rf"\\.\pipe\tern-mint-files-{nonce}"

    class Endpoint(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            passwords.append(username == "tester" and password == secret)
            return passwords[-1]

    write_opens = 0
    read_opens = 0
    refused_attempts = []
    replaced = set()
    rechecked = {}
    removed = []

    class Files(asyncssh.SFTPServer):
        def lstat(self, path):
            for name, kind in [(b"virtual-link", stat.S_IFLNK), (b"virtual-fifo", stat.S_IFIFO)]:
                if path.endswith(name):
                    return asyncssh.SFTPAttrs(permissions=kind | 0o644, size=0)
            # Model a name being replaced independently of an open handle,
            # even on Windows where renaming an open file may be disallowed.
            if path == b"no-time":
                return asyncssh.SFTPAttrs(permissions=stat.S_IFREG | 0o600, size=len(payload))
            if path in (b"at-open", b"at-resume", b"edited", b"before-commit"):
                if path in replaced and path != b"edited":
                    rechecked[path] = next(local.glob(".mint-*.part")).stat().st_size
                    return super().lstat(b"new-version")
                return super().lstat(b"data.bin")
            return super().lstat(path)

        def fstat(self, file_obj):
            if self.filename == b"edited" and self.filename in replaced:
                rechecked[self.filename] = next(local.glob(".mint-*.part")).stat().st_size
                return super().lstat(b"new-version")
            return super().fstat(file_obj)

        def rename(self, oldpath, newpath):
            if oldpath.startswith(b"virtual-"):
                refused_attempts.append(oldpath)
            if newpath.endswith(b"/raced.yaml"):
                (remote / "inspect" / "raced.yaml").write_bytes(b"other writer")
            return super().rename(oldpath, newpath)

        def mkdir(self, path, attrs):
            if path.startswith(b"virtual-"):
                refused_attempts.append(path)
            return super().mkdir(path, attrs)

        def open(self, path, pflags, attrs):
            nonlocal write_opens, read_opens
            if path.startswith(b"virtual-"):
                refused_attempts.append(path)
            self.filename = path.rsplit(b"/", 1)[-1]
            if self.filename == b"changed-at-open":
                (remote / "inspect" / "changed-at-open").write_bytes(b"other")
            if pflags & asyncssh.FXF_WRITE:
                write_opens += 1
                self.stage = path
                self.writer = super().open(path, pflags, attrs)
                return self.writer
            read_opens += 1
            if path in (b"at-open", b"at-resume", b"edited", b"before-commit", b"no-time"):
                path = b"new-version" if path == b"at-open" else b"data.bin"
            return super().open(path, pflags, attrs)

        def remove(self, path):
            assert path == self.stage and self.writer.closed
            removed.append(path)
            if path.startswith(b"remove-fault/"):
                raise asyncssh.SFTPPermissionDenied("private fixture message")
            return super().remove(path)

        async def scandir(self, path):
            if dedicated and not listing.is_set():
                listing.set()
                await asyncio.wait_for(resume.wait(), 5)
            async for entry in super().scandir(path):
                yield entry

        async def read(self, file_obj, offset, size):
            if self.filename == b"before-commit":
                replaced.add(self.filename)
            if self.filename == b"extra-data" and offset == 0:
                return b"abcd"
            if self.filename == b"missing-eof" and offset == 3:
                return b"!"
            if offset == 0:
                if gated_download:
                    # Do not release any bytes until the PTY channel has closed.
                    await asyncio.wait_for(closed.wait(), 5)
                    after_exit.append(True)
                else:
                    await asyncio.sleep(.12)
            return super().read(file_obj, offset, size)

        async def write(self, file_obj, offset, data):
            if offset == 0:
                await asyncio.sleep(.12)
                if self.stage.startswith(b"write-fault/"):
                    raise asyncssh.SFTPFailure("private fixture message")
            return super().write(file_obj, offset, data)

    async def shell(proc):
        assert proc.command is None
        proc.stdout.write("READY\n")
        shell_input.append(await proc.stdin.readline())
        authenticated.set()
        await asyncio.wait_for(end_shell.wait(), 20)
        proc.stdout.write("pty hello\n")
        proc.exit(0)
        await proc.wait_closed()
        closed.set()

    async with await asyncssh.listen(
        "127.0.0.1", 0, server_factory=Endpoint, server_host_keys=[key], process_factory=shell,
        sftp_factory=lambda channel: Files(channel, chroot=bytes(remote)),
    ) as server:
        host = dict(id="one", group="lab", host="127.0.0.1", port=server.get_port(),
                    fingerprint=key.get_fingerprint(), user="tester", auth="password", identity="")
        catalog = root / "one.json"
        catalog.write_text(json.dumps([host]))
        pid = []
        steps = [(b"READY", b"\x1d"), (b"sftp>", b"\x1d"), (b"[Mint] SSH", b"hello\r")]
        process = asyncio.create_task(console(binary, catalog, [secret], True, checked=True, steps=steps,
                                               files_channel=nonce, started=pid.append, timeout=30))
        await asyncio.wait_for(authenticated.wait(), 6)
        attempt = await asyncio.to_thread(subprocess.run, [sys.executable, __file__, name, str(pid[0])],
                                          timeout=6)
        assert attempt.returncode == 0

        async def read():
            data = await asyncio.to_thread(reader.readline, 256 * 1024)
            assert data.endswith(b"\n") and secret.encode() not in data
            return json.loads(data)

        async def send(**request):
            line = json.dumps(request, ensure_ascii=False).encode() + b"\n"
            assert pipe.write(line) == len(line)

        sequence = 0

        async def request(op, remote, expected_event, cancel=False, finish=False, race=None,
                          after_pause=None, replace_paused=False, **fields):
            nonlocal sequence
            sequence += 1
            await send(op=op, id=sequence, remote=remote, **fields)
            progress = []
            held, released, paused_at = False, False, None
            while True:
                event = await read()
                assert event["id"] == sequence
                if event["event"] != "progress":
                    assert event["event"] == expected_event, event
                    if after_pause:
                        assert held and (after_pause == "cancel" or released)
                    if replace_paused:
                        assert progress[-1] == paused_at and rechecked[remote.encode()] <= paused_at
                    if expected_event == "done":
                        assert event["bytes"] == event["total"]
                    if cancel or finish or race:
                        assert progress
                    return event
                assert 0 <= event["bytes"] <= event["total"]
                assert not progress or event["bytes"] >= progress[-1]
                progress.append(event["bytes"])
                if after_pause:
                    if len(progress) == 1:
                        assert not event["paused"] and event["bytes"] < event["total"]
                        await send(op="pause", id=sequence)
                    elif event["paused"]:
                        assert not held and event["bytes"] < event["total"]
                        held = True
                        if op == "get":
                            assert not Path(fields["local"]).exists()
                        if after_pause == "close":
                            return event
                        if replace_paused:
                            paused_at = event["bytes"]
                            replaced.add(remote.encode())
                        await send(op=after_pause, id=sequence)
                    elif held:
                        assert after_pause == "resume"
                        released = True
                if len(progress) == 1 and cancel:
                    await send(op="cancel", id=sequence)
                if len(progress) == 1 and race:
                    race.write_bytes(b"other writer")
                if len(progress) == 1 and finish:
                    end_shell.set()
                    await asyncio.wait_for(closed.wait(), 3)

        ready = dict(event="ready", version=1, upload_stamp=1, file_ops=1, transfer_pause=1, download_mtime=1,
                     host=host["host"], port=host["port"], user=host["user"])
        original = str(local / "upload.bin")
        async with attach(name, pid[0]) as (pipe, reader):
            assert await read() == ready
            first = await request("list", "中文 目录", "listing")
            second = await request("list", "中文 目录", "listing", offset=200)
            assert first["truncated"] and not second["truncated"]
            assert len({e["name"] for e in first["entries"] + second["entries"]}) == 205
            await request("list", "..", "error")
            await check_file_ops(request, remote)
            assert not refused_attempts
            print("PASS: directory metadata, mkdir, same-directory rename, race refusal, "
                  "bounded UTF-8 preview and link/special-file rejection")
            sequence += 1
            await send(op="put", id=sequence, local=original, remote="interrupted")
            assert (await read())["event"] == "progress"
        assert not process.done()
        async with attach(name, pid[0]) as (pipe, reader):
            assert await read() == ready
            assert not (remote / "interrupted").exists() and not list(remote.glob(".mint-*.part"))
            target = str(local / "中文 路径.bin")
            await request("put", "data.bin", "error", local=original)
            await request("get", "empty", "error", local=original)
            assert (remote / "data.bin").read_bytes() == Path(original).read_bytes() == payload
            # No write or echo of file identity for a stale reviewed upload.
            before = write_opens
            stale = dict(volume=0, file=[0] * 16, written=0, changed=0)
            result = await request("put", "new", "error", local=original, size=len(payload), stamp=stale)
            assert write_opens == before
            assert result["code"] == "source_changed" and "stamp" not in result
            assert not (remote / "new").exists() and not list(remote.glob(".mint-*.part"))
            await request("put", "new", "error", local=original, size=1)
            await request("get", "data.bin", "error", local=target, size=1)
            await request("put", "raced", "error", local=original, race=remote / "raced")
            await request("get", "data.bin", "error", local=str(local / "raced"), race=local / "raced")
            assert (remote / "raced").read_bytes() == (local / "raced").read_bytes() == b"other writer"
            await request("put", "new", "cancelled", cancel=True, local=original)
            await request("get", "data.bin", "cancelled", cancel=True, local=target)
            assert not Path(target).exists() and not (remote / "new").exists()
            await request("put", "suspended", "cancelled", after_pause="cancel", local=original)
            assert not (remote / "suspended").exists()
            before = len(removed)
            failure = await request("put", "write-fault/new", "error", local=original)
            assert len(removed) == before + 1 and not list((remote / "write-fault").iterdir())
            assert "private fixture" not in failure["message"]
            failure = await request("put", "remove-fault/new", "error", after_pause="cancel", local=original)
            residue = list((remote / "remove-fault").glob(".mint-*.part"))
            assert len(residue) == 1 and not (remote / "remove-fault/new").exists()
            assert failure["message"] and "private fixture" not in failure["message"]
            residue[0].unlink()
            assert not list(root.rglob(".mint-*.part"))
            for source in ("at-open", "before-commit", "at-resume", "edited"):
                pause = source in ("at-resume", "edited")
                await request("get", source, "error", after_pause="resume" if pause else None,
                              replace_paused=pause, local=target, size=len(payload))
                assert not Path(target).exists() and not list(local.glob(".mint-*.part"))
            assert rechecked[b"before-commit"] == len(payload)
            before = read_opens
            for source in ("new-version", "no-time"):
                await request("get", source, "error", local=target, size=len(payload), mtime=1700000000)
            assert read_opens == before and not Path(target).exists()
            await request("get", "no-time", "done", local=str(local / "no-time"), size=len(payload), mtime=None)
            assert (local / "no-time").read_bytes() == payload
            print("PASS: close before staged cleanup, write and remove failures, same-size "
                  "download changes since listing, at open, resume (name or handle), and final check")
            resumed = local / "resumed.bin"
            await request("get", "data.bin", "done", after_pause="resume", local=str(resumed), mtime=1700000000)
            assert resumed.read_bytes() == payload
            await send(op="pause", id=sequence)  # stale controls leave the next operation alone
            await send(op="resume", id=sequence)
            await request("get", "empty", "done", local=str(local / "blank"), size=0)
            await request("put", "新 文件", "done", local=str(local / "empty"), size=0)
            assert (local / "blank").read_bytes() == (remote / "新 文件").read_bytes() == b""
            await request("put", "new", "done", after_pause="resume", local=original, size=len(payload))
            assert (remote / "new").read_bytes() == payload
            gated_download = True
            await request("get", "data.bin", "done", local=target, finish=True)
            assert after_exit and Path(target).read_bytes() == payload
            assert closed.is_set() and not process.done()
            await request("list", ".", "listing")
            gated_download = False
            held_target = local / "paused-at-close"
            await request("get", "data.bin", "progress", after_pause="close", local=str(held_target))
        await asyncio.wait_for(process, 5)
        assert passwords == [True] and shell_input == ["hello\n"]
        assert not held_target.exists()
        assert not list(root.rglob(".mint-*.part"))
        print("PASS: upload and download pause/resume, paused cancellation, stale controls, "
              "closing a paused download after shell exit releases process and staged file")
        # A pre-existing listener must neither receive data nor stop the shell.
        kernel.CreateNamedPipeW.restype = c.c_void_p
        blocker = kernel.CreateNamedPipeW(name, 3, 8, 1, 4096, 4096, 0, None)
        assert blocker != c.c_void_p(-1).value
        try:
            await console(binary, catalog, [secret], True, checked=True, files_channel=nonce,
                          visible=["图形文件通道"])
        finally:
            kernel.CloseHandle(c.c_void_p(blocker))
        assert passwords == [True, True] and shell_input == ["hello\n", "hello\n"]
        # A valid listener with no attached view must not keep a process alive.
        quick = (host["host"], str(host["port"]), host["user"], host["fingerprint"])
        await console(binary, None, [secret], True, files_channel=secrets.token_hex(16), quick=quick)
        assert passwords == [True] * 3 and shell_input == ["hello\n"] * 3
        # Standalone files shares with the graphical view without opening a PTY
        # on the server. Hold the first directory read until the second completes.
        dedicated = True
        nonce = secrets.token_hex(16)
        name = rf"\\.\pipe\tern-mint-files-{nonce}"
        pid.clear()
        process = asyncio.create_task(console(binary, catalog, [secret], True, checked=True,
                                               action="files", files_channel=nonce, started=pid.append,
                                               steps=[(b"sftp>", b"ls\r"), (b"sftp>", b"exit\r")]))
        await asyncio.wait_for(listing.wait(), 5)
        async with attach(name, pid[0]) as (pipe, reader):
            assert await read() == ready
            await request("list", ".", "listing")
            resume.set()
        await asyncio.wait_for(process, 5)
        assert passwords == [True] * 4 and shell_input == ["hello\n"] * 3
        print("PASS: verified local peer, reattach, one login, pagination, progress, no overwrite, "
              "size guards, cancellation, both directions, shell exit and standalone files")


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    if len(sys.argv) == 3:
        intruder(sys.argv[1], int(sys.argv[2]))
    else:
        with tempfile.TemporaryDirectory(prefix="mint files ") as tmp:
            asyncio.run(check(Path(sys.argv[1]).resolve(strict=True), Path(tmp)),
                        loop_factory=asyncio.SelectorEventLoop)
