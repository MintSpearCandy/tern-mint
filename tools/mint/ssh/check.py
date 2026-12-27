# /// script
# requires-python = ">=3.11"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Offline loopback integration after uv has provisioned dependencies."""
from contextlib import AsyncExitStack
import argparse
import asyncio
import json
import tempfile
import time
from pathlib import Path

import asyncssh


async def check(binary, count, desktop):
    identity = asyncssh.generate_private_key("ssh-ed25519")
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    active = peak = 0
    ready = asyncio.Event()

    class Endpoint(asyncssh.SSHServer):
        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "tester" and key == identity.convert_to_public()

    async def process(proc):
        nonlocal active, peak
        if proc.command is None:
            assert proc.get_terminal_type() == "xterm-256color"
            proc.stdout.write("pty " + await proc.stdin.readline())
            proc.exit(0)
        elif proc.command == "compile":
            proc.stderr.write("diagnostic\n")
            proc.stdout.write("output\n")
            proc.exit(23)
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
            sftp_factory=lambda ch: asyncssh.SFTPServer(ch, chroot=str(remote)),
        ) as server:
            item = dict(id="one", group="lab/test", host="127.0.0.1",
                        port=server.get_port(), user="tester", identity=str(key),
                        fingerprint=host_key.get_fingerprint(),
                        tasks={"build": "compile", "stream": "burst", "verify": "verify-tree"})

            async def call(*args, expected=0, data=b""):
                p = await asyncio.create_subprocess_exec(
                    binary, catalog, *args, stdin=-1, stdout=-1, stderr=-1)
                try:
                    out, err = await asyncio.wait_for(p.communicate(data), 45)
                finally:
                    if p.returncode is None:
                        p.kill()
                        await p.wait()
                assert p.returncode == expected, (args, p.returncode, out[:150], err[:500])
                return out, err

            catalog.write_text(json.dumps([item, item]))
            assert b"duplicate" in (await call(expected=1))[1]
            catalog.write_text(json.dumps([dict(item, fingerprint=identity.get_fingerprint())]))
            # Rejecting a bad pin deliberately drops the transport during the handshake.
            # Windows Proactor can report that reset a second time while closing.
            loop = asyncio.get_running_loop()
            unexpected = []

            def on_error(loop, ctx):
                if not isinstance(ctx.get("exception"), ConnectionResetError):
                    unexpected.append(ctx)

            loop.set_exception_handler(on_error)
            try:
                assert b"host key" in (await call("one", "run", "build", expected=1))[1]
                await asyncio.sleep(0.1)
            finally:
                loop.set_exception_handler(None)
            assert not unexpected, unexpected
            catalog.write_text(json.dumps([dict(item, user="other")]))
            assert b"authentication failed" in (await call("one", "run", "build", expected=1))[1]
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
                    ps = await asyncio.create_subprocess_exec(
                        "powershell.exe", "-NoProfile", "-NonInteractive", "-File", test,
                        "-Binary", binary, "-Catalog", catalog, "-Desktop", desktop.resolve(strict=True),
                        "-Count", str(count))
                    assert await ps.wait() == 0, "Desktop project integration failed"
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
    asyncio.run(check(opts.binary.resolve(strict=True), opts.count, opts.desktop))
