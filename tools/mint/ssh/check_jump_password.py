# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Password bastion tests in private Windows pseudoconsoles. No desktop UI or real accounts."""

import asyncio
from contextlib import AsyncExitStack
import hashlib
import json
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

import asyncssh

from check_routes import Endpoint, LOCAL, Proxy
from conpty_fixture import console


class PasswordEndpoint(Endpoint):
    def __init__(self, name, root):
        super().__init__(name, root)
        self.secret = secrets.token_hex(16)
        self.attempts = []

    def password_auth_supported(self):
        return True

    def validate_password(self, username, password):
        self.attempts.append(username == self.name and password == self.secret)
        return self.attempts[-1]


async def check(binary, root, stack):
    gateway = PasswordEndpoint("bastion", root)
    target = PasswordEndpoint("one", root)
    remote = root / "remote"
    remote.mkdir()
    catalog = root / "shell-one.json"

    async def process(proc):
        assert proc.command is None
        proc.stdout.write("READY\n")
        proc.stdout.write("pty " + await proc.stdin.readline())
        proc.exit(0)

    key = await target.start(stack, process_factory=process,
                             sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=bytes(remote)))
    jump = dict(await gateway.start(stack), auth="password", identity="", timeout=2)
    gateway.allowed = target.port
    entry = dict(key, jump=jump, auth="password", identity="", timeout=2)

    def write(record):
        catalog.write_bytes(json.dumps([record]).encode())

    async def reject(*args, digest=True):
        prefix = ["--expected-sha256", hashlib.sha256(catalog.read_bytes()).hexdigest()] if digest else []
        command = [binary, *prefix, catalog, "one", *args]
        process = await asyncio.to_thread(subprocess.run, command, stdin=subprocess.DEVNULL,
                                          capture_output=True, timeout=6)
        assert process.returncode == 1 and not process.stdout and process.stderr

    write(dict(key, jump=jump, tasks={"test": "unused"}))
    for args in [("run", "test"), ("list-json", "."), ("shell",), ("files",), ("probe",)]:
        await reject(*args)
    await reject("probe-route", digest=False)
    for invalid in [dict(remember=True), dict(prompt=True), dict(identity=str(gateway.path)),
                    dict(auth="interactive"), dict(fingerprint=""), dict(jump=jump),
                    dict(proxy=dict(kind="http", host=LOCAL, port=1))]:
        write(dict(entry, jump=dict(jump, **invalid)))
        await console(binary, catalog, [], False, checked=True)
    assert gateway.connections == target.connections == 0

    write(dict(entry, jump=dict(jump, fingerprint=key["fingerprint"])))
    await console(binary, catalog, [], False, checked=True, visible=["SSH 跳板：主机密钥", "host key"],
                  absent=["1/2", "2/2", key["fingerprint"], jump["fingerprint"]])
    assert gateway.logins == target.connections == 0
    write(entry)
    await console(binary, catalog, [""], False, checked=True)
    assert not gateway.attempts
    await console(binary, catalog, [secrets.token_hex(16)], False, checked=True,
                  visible=["SSH 跳板：密码认证未通过"], absent=["请输入 SSH 密码"])
    assert gateway.attempts == [False] and target.connections == 0
    print("PASS: bounded one-hop validation, task and pipe refusal, pin before password, cancellation")

    write(dict(entry, fingerprint=""))
    for action in ("probe", "probe-route"):
        await console(binary, catalog, [gateway.secret], True, checked=True, action=action,
                      steps=[], visible=["SSH 跳板", "bastion", key["fingerprint"]])
    assert target.connections == 2 and target.logins == 0
    write(dict(entry, fingerprint=jump["fingerprint"]))
    await console(binary, catalog, [gateway.secret], False, checked=True,
                  visible=["SSH 目标主机：主机密钥", "host key"])
    assert target.logins == 0
    write(entry)
    await console(binary, catalog, [gateway.secret, target.secret], True, checked=True,
                  visible=["SSH 跳板", "请输入 SSH 密码"])
    await console(binary, catalog, [gateway.secret, target.secret], True, checked=True,
                  action="files", steps=[(b"sftp>", b"exit\r")])
    assert target.attempts == [True, True]
    assert gateway.attempts == [False] + [True] * 5
    assert gateway.destinations == [(LOCAL, target.port)] * 5
    print("PASS: probe without target login, independent target pin and hidden credentials, shell and files")

    for kind in ("http", "socks5"):
        secret = secrets.token_hex(16)
        proxy = Proxy(kind, target.port, ("proxy-user", secret))
        server = await stack.enter_async_context(await asyncio.start_server(proxy.serve, LOCAL, 0))
        address = dict(kind=kind, host=LOCAL, port=server.sockets[0].getsockname()[1], user="proxy-user")
        via = dict(key, proxy=address, auth="password", identity="", timeout=5)
        before = target.connections
        write(dict(via, fingerprint=""))
        await reject("probe")
        await console(binary, catalog, [secret], True, checked=True, action="probe-route",
                      steps=[], visible=["proxy-user", key["fingerprint"]])
        write(via)
        await console(binary, catalog, [secret, target.secret], True, checked=True,
                      visible=["proxy-user", "请输入 SSH 密码"])
        await console(binary, catalog, [secret, target.secret], True, checked=True,
                      action="files", steps=[(b"sftp>", b"exit\r")])
        proxy.reject = True
        await console(binary, catalog, [secret], False, checked=True)
        await console(binary, catalog, [""], False, checked=True)
        assert target.connections == before + 3 and not proxy.errors and proxy.requests == 4
        assert secret.encode() not in catalog.read_bytes()
        print(f"PASS: {kind} proxy credentials, probe, shell, files, cancellation and refusal")


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint jump ") as tmp:
        async with asyncio.timeout(60), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
