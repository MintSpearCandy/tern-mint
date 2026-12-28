# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Exercise a real Windows PTY and isolated SFTP root. No real server or commands."""
import asyncio
import json
from pathlib import Path
import secrets
import sys
import tempfile

import asyncssh

from conpty_fixture import console


async def check(binary, root):
    key = asyncssh.generate_private_key("ssh-ed25519")
    password = secrets.token_hex(12)
    remote = root / "server"
    remote.mkdir()
    (remote / "build").mkdir()
    (remote / "build" / "image file.bin").write_bytes(b"firmware")
    (root / "notes.txt").write_bytes(b"local file")
    catalog = root / "profiles.json"
    logins = []
    received = []

    class Server(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, user, value):
            logins.append(user)
            return user == "tester" and value == password

    async def shell(process):
        process.stdout.write(b"SHELL-READY\r\n")
        received.append(await process.stdin.readuntil(b"\r"))
        process.exit(0)

    async with await asyncssh.listen(
            "127.0.0.1", 0, server_factory=Server, server_host_keys=[key],
            process_factory=shell, encoding=None, line_editor=False,
            sftp_factory=lambda chan: asyncssh.SFTPServer(chan, chroot=bytes(remote))) as listener:
        host = dict(id="one", group="test", host="127.0.0.1", user="tester",
                    port=listener.get_port(), identity="", auth="password",
                    fingerprint=key.get_fingerprint(),
                    login=[dict(expect=r"image file\.bin", regex=True, send="must not run")])
        catalog.write_text(json.dumps([host]), encoding="utf-8")
        await console(binary, catalog, [password], True, cwd=root,
                      steps=[(b"SHELL-READY", b"\x1d"), (b"sftp>", b"cd build\r"),
                             (b"sftp>", b"ls\r"), (b"sftp>", b"get image file.bin\r"),
                             (b"sftp>", b"put notes.txt\r"), (b"sftp>", b"\x1d"),
                             (b"[Mint] SSH", b"back\r")],
                      visible=("image file.bin", "Downloaded 8 bytes", "Uploaded 10 bytes"),
                      absent=("must not run",))
        assert logins == ["tester"] and received == [b"back\r"]
        assert (root / "image file.bin").read_bytes() == b"firmware"
        assert (remote / "build" / "notes.txt").read_bytes() == b"local file"
        print("PASS: shell and SFTP share one password login; input isolated, get/put and PTY return")
        (root / "image file.bin").write_bytes(b"preserve")
        (root / "notes.txt").write_bytes(b"changed")
        host["login"] = [{"send": "must not run"}]
        catalog.write_text(json.dumps([host]), encoding="utf-8")
        await console(binary, catalog, [password], True, cwd=root, action="files",
                      steps=[(b"sftp>", b"cd build\r"), (b"sftp>", b"get image file.bin\r"),
                             (b"sftp>", b"put notes.txt\r"), (b"sftp>", b"exit\r")],
                      absent=("must not run", "SHELL-READY", "Uploaded", "Downloaded"))
        assert (root / "image file.bin").read_bytes() == b"preserve"
        assert (remote / "build" / "notes.txt").read_bytes() == b"local file"
        assert logins == ["tester"] * 2 and len(received) == 1
        print("PASS: password files mode without shell, no overwrite in either direction")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        asyncio.run(check(Path(sys.argv[1]).resolve(strict=True), Path(folder)),
                    loop_factory=asyncio.SelectorEventLoop)
