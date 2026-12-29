# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Two explicitly pinned loopback jumps. No shell or desktop dialog is launched."""
import asyncio
from contextlib import AsyncExitStack
from pathlib import Path
import sys
import tempfile

import asyncssh

from check_jump_password import PasswordEndpoint
from check_routes import Client, LOCAL
from conpty_fixture import console


async def check(exe, root, stack):
    outer, inner, dest = (PasswordEndpoint(name, root) for name in ("outer", "inner", "one"))
    files = root / "files"
    files.mkdir()

    async def session(proc):
        assert proc.command is None
        proc.stdout.write("READY\n")
        proc.stdout.write("pty " + await proc.stdin.readline())
        proc.exit(0)

    a = await outer.start(stack)
    b = dict(await inner.start(stack), jump=a)
    target = dict(await dest.start(stack, process_factory=session,
                                  sftp_factory=lambda ch: asyncssh.SFTPServer(ch, chroot=bytes(files))), jump=b)
    outer.allowed, inner.allowed = inner.port, dest.port
    c = Client(exe, root)
    for bad in [dict(a, id="one"), dict(a, id="inner"), dict(a, remember=True), dict(a, fingerprint=""),
                dict(a, jump=dict(a, id="extra")), dict(a, login=[{"send": "unused"}]),
                dict(a, proxy=dict(kind="http", host=LOCAL, port=1))]:
        await c.call(dict(target, jump=dict(b, jump=bad)), "list-json", ".", fails=True)
    assert outer.connections == inner.connections == dest.connections == 0
    assert (await c.call(dict(target, fingerprint=""), "probe")).decode().strip() == target["fingerprint"]
    assert dest.connections == 1 and not dest.logins
    await c.call(target, "list-json", ".")
    assert outer.destinations == [(LOCAL, inner.port)] * 2
    assert inner.destinations == [(LOCAL, dest.port)] * 2 and dest.logins == 1
    for gateway in [outer, inner]:
        port = gateway.allowed
        before = dest.connections
        gateway.allowed = None
        await c.call(target, "list-json", ".", fails=True)
        assert before == dest.connections
        gateway.allowed = port
    print("PASS: bounded chain, ordered channels, probe without destination auth, SFTP and no fallback")

    def password(host):
        return dict(host, auth="password", identity="")

    both = dict(password(b), jump=password(a))
    entry = dict(password(target), jump=both)
    for hop in [both, dict(b, jump=password(a))]:
        before = outer.connections
        await c.call(dict(target, jump=hop), "list-json", ".", fails=True)
        assert outer.connections == before

    async def run(record, attempts, success=False, **kwargs):
        c.save(record)
        await console(exe, c.file, attempts, success, checked=True, **kwargs)
        assert all(p.secret.encode() not in c.file.read_bytes() for p in [outer, inner, dest])

    before = (outer.logins, inner.logins, dest.logins)
    await run(dict(entry, jump=dict(both, jump=dict(password(a), fingerprint=b["fingerprint"]))),
              [], visible=["host key"])
    assert (outer.logins, inner.logins, dest.logins) == before
    await run(dict(entry, jump=dict(both, fingerprint=a["fingerprint"])), [outer.secret],
              visible=["host key"], absent=["SSH 跳板 2/2"])
    assert inner.logins == before[1] and dest.logins == before[2]
    await run(entry, [outer.secret, ""])
    assert not inner.attempts and dest.logins == before[2]
    await run(dict(entry, fingerprint=a["fingerprint"]), [outer.secret, inner.secret],
              visible=["host key"])
    assert dest.logins == before[2]
    secrets = [outer.secret, inner.secret, dest.secret]
    await run(entry, secrets, True, visible=["SSH 跳板 1/2", "SSH 跳板 2/2", "请输入 SSH 密码"])
    await run(entry, secrets, True, action="files", steps=[(b"sftp>", b"exit\r")])
    assert dest.attempts == [True, True] and all(outer.attempts) and all(inner.attempts)
    print("PASS: pin before each prompt, no background input, cancellation, three hidden secrets and files")


async def main(exe):
    with tempfile.TemporaryDirectory(prefix="mint route ") as folder:
        async with asyncio.timeout(60), AsyncExitStack() as stack:
            await check(exe, Path(folder), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
