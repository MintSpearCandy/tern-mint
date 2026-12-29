# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Two explicitly pinned loopback jumps. No shell or desktop dialog is launched."""
import asyncio
from contextlib import AsyncExitStack
from pathlib import Path
import os
import secrets
import socket
import subprocess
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
    async def probe_error(record, expected):
        sha = c.save(dict(record, fingerprint=""))
        proc = await asyncio.to_thread(
            subprocess.run, [exe, "--expected-sha256", sha, c.file, "one", "probe"],
            input=b"", capture_output=True, timeout=10, creationflags=subprocess.CREATE_NO_WINDOW,
            env=dict(os.environ, MINT_SSH_PROBE_DIAGNOSTIC="1"))
        assert proc.returncode == 1 and not proc.stdout
        assert proc.stderr == b"MINT-SSH/1 " + expected + b"\n"

    await probe_error(dict(target, jump=dict(a, fingerprint=b["fingerprint"])), b"jump pin")
    await probe_error(dict(target, jump=dict(b, fingerprint=a["fingerprint"])), b"second pin")
    await probe_error(dict(target, jump=dict(b, identity=a["identity"])), b"second key")
    for gateway in [outer, inner]:
        port = gateway.allowed
        before = dest.connections
        gateway.allowed = None
        await c.call(target, "list-json", ".", fails=True)
        await probe_error(target, b"first next" if gateway is outer else b"second forward")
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
              [], visible=["SSH 跳板 1/2：主机密钥", "host key"], absent=[b["fingerprint"]])
    assert (outer.logins, inner.logins, dest.logins) == before
    await run(dict(entry, jump=dict(both, fingerprint=a["fingerprint"])), [outer.secret],
              visible=["SSH 跳板 2/2：主机密钥", "host key"],
              absent=["SSH 跳板 2/2  主机", a["fingerprint"]])
    assert inner.logins == before[1] and dest.logins == before[2]
    await run(entry, [outer.secret, ""])
    assert not inner.attempts and dest.logins == before[2]
    await run(dict(entry, fingerprint=a["fingerprint"]), [outer.secret, inner.secret],
              visible=["SSH 目标主机：主机密钥", "host key"], absent=[a["fingerprint"]])
    assert dest.logins == before[2]
    answers = [outer.secret, inner.secret, dest.secret]
    await run(entry, answers, True, visible=["SSH 跳板 1/2", "SSH 跳板 2/2", "请输入 SSH 密码"])
    await run(entry, answers, True, action="files", steps=[(b"sftp>", b"exit\r")])
    assert dest.attempts == [True, True] and all(outer.attempts) and all(inner.attempts)
    print("PASS: pin before each prompt, no background input, cancellation, three hidden secrets and files")

    prior = outer.connections, inner.connections, dest.connections
    wrong = secrets.token_hex(16)
    previous_attempts = len(outer.attempts), len(inner.attempts)
    await run(entry, [wrong], visible=["SSH 跳板 1/2：密码认证未通过"], absent=["SSH 跳板 2/2"])
    assert (outer.connections, inner.connections, dest.connections) == (prior[0] + 1, *prior[1:])
    await run(entry, [outer.secret, wrong], action="files",
              visible=["SSH 跳板 2/2：密码认证未通过"], absent=["请输入 SSH 密码"])
    assert (outer.connections, inner.connections, dest.connections) == (prior[0]+2, prior[1]+1, prior[2])
    assert outer.attempts[previous_attempts[0]:] == [False, True]
    assert inner.attempts[previous_attempts[1]:] == [False]
    await run(entry, answers[:2] + [wrong] * 3, visible=["SSH 目标主机：SSH 登录失败"])
    assert dest.attempts == [True, True, False, False, False]
    for gateway, text in [(outer, "SSH 跳板 1/2：无法转发至跳板 2/2"),
                          (inner, "SSH 跳板 2/2：无法转发至目标主机")]:
        port = gateway.allowed
        gateway.allowed = None
        before = dest.connections
        await run(target, [], action="files", visible=[text], absent=["host key"])
        assert dest.connections == before
        gateway.allowed = port
    print("PASS: rejection stops exactly at the failing hop, target and forwarding errors are separate")

    # A bound non-listening socket avoids contacting any other process.
    with socket.socket() as refused:
        refused.bind((LOCAL, 0))
        port = refused.getsockname()[1]
        await run(dict(target, jump=dict(b, jump=dict(a, port=port))), [],
                  visible=["SSH 跳板 1/2：无法连接"], absent=["host key", LOCAL])
        await run(dict(target, jump=None, port=port), [],
                  visible=["SSH 目标主机：无法连接"], absent=["跳板", "host key", LOCAL])
    async def broken_ssh(reader, writer):
        writer.close()
        await writer.wait_closed()
    server = await stack.enter_async_context(await asyncio.start_server(broken_ssh, LOCAL, 0))
    port = server.sockets[0].getsockname()[1]
    outer.allowed = port
    await run(dict(target, jump=dict(b, port=port)), [],
              visible=["SSH 跳板 2/2：SSH 握手失败"], absent=["host key", LOCAL])
    outer.allowed, inner.allowed = inner.port, port
    await probe_error(dict(target, port=port), b"target target")
    print("PASS: network and handshake errors do not claim a changed key; exact probe codes only")


async def main(exe):
    with tempfile.TemporaryDirectory(prefix="mint route ") as folder:
        async with asyncio.timeout(60), AsyncExitStack() as stack:
            await check(exe, Path(folder), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
