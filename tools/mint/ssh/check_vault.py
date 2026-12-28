# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Loopback only. Uses a random temporary profile and deletes its credential in finally."""
import asyncio
import hashlib
import json
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

import asyncssh

from conpty_fixture import console


async def check(binary, root):
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    other_key = asyncssh.generate_private_key("ssh-ed25519")
    old, new, bad = ("试-" + secrets.token_hex(18) for _ in range(3))
    active = old
    attempts = []
    invalidate = False
    remote = root / "files"
    remote.mkdir()

    class Endpoint(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            assert username == "tester"
            attempts.append(password == active)
            if invalidate:
                catalog.unlink()
                write()
            return attempts[-1]

    async def process(proc):
        proc.stdout.write("READY\n")
        proc.stdout.write("pty " + await proc.stdin.readline())
        proc.exit(0)

    async with await asyncssh.listen(
        "127.0.0.1", 0, server_factory=Endpoint,
        server_host_keys=[host_key], process_factory=process,
        sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=bytes(remote)),
    ) as server:
        host = dict(id="one", group="lab", host="127.0.0.1", port=server.get_port(),
                    user="tester", fingerprint=host_key.get_fingerprint(), identity="",
                    auth="password", remember=True)

        def write(entry=host, directory=root):
            path = directory / f"shell-{entry['id']}.json"
            path.write_bytes(json.dumps([entry]).encode())
            return path

        catalog = write()

        async def manage(action="credential-status", expected=b"missing", entry=host,
                         directory=root, invalid=False, fail=False):
            path = write(entry, directory)
            digest = "0" * 64 if invalid else hashlib.sha256(path.read_bytes()).hexdigest()
            command = [binary, "--expected-sha256", digest, path, entry["id"], action]
            result = await asyncio.to_thread(subprocess.run, command, capture_output=True, timeout=8)
            assert result.returncode == int(fail)
            assert result.stdout.strip() == expected
            assert bool(result.stderr) == fail
            assert all(word.encode() not in result.stderr for word in (old, new, bad))
            if action == "credential-forget":
                assert path.exists() == fail

        async def login(inputs, ok, outcomes, **kwargs):
            attempts.clear()
            await console(binary, catalog, inputs, ok, checked=True, absent=(old, new, bad), **kwargs)
            assert attempts == outcomes

        await manage()
        try:
            await login([bad, ""], False, [False])
            await manage()
            await login([old], True, [True])
            await manage(expected=b"saved")
            await login([], True, [True])
            await login([], True, [True], action="files", steps=[(b"sftp>", b"exit\r")])
            await manage("shell", b"", fail=True)
            await manage("files", b"", fail=True)
            write(dict(host, remember=False))
            await login([""], False, [])
            write()
            await console(binary, catalog, [], False)
            assert not attempts
            other = root / "other profile"
            other.mkdir()
            await manage(directory=other)
            for changed in [dict(id="two"), dict(user="different"), dict(port=1),
                            dict(host="127.0.0.2"), dict(fingerprint=other_key.get_fingerprint())]:
                await manage(entry=dict(host, **changed))
            await login([], False, [])
            await manage("credential-forget", b"", invalid=True, fail=True)
            await manage("credential-forget", b"", entry=dict(host, remember=False), fail=True)
            await manage(expected=b"saved")
            active = new
            await login([""], False, [False])
            await manage(expected=b"saved")
            await login([new], True, [False, True])
            await login([], True, [True])
            await manage("credential-forget", b"")
            await manage()
            invalidate = True
            await login([new], True, [True])
            await manage()
            for path in root.rglob("*.json"):
                assert all(word.encode() not in path.read_bytes() for word in (old, new, bad))
        finally:
            await manage("credential-forget", b"")
            await manage()
        print("PASS: hidden login, opt-in, scoped reuse, pin, rotation, cancellation, stale catalog, forget")


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    with tempfile.TemporaryDirectory(prefix="mint vault 临时 ") as tmp:
        asyncio.run(check(Path(sys.argv[1]).resolve(strict=True), Path(tmp)),
                    loop_factory=asyncio.SelectorEventLoop)
