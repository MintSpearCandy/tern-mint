# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Simulated desktop decisions over local Windows pipes, using synthetic loopback endpoints."""
import asyncio
from contextlib import AsyncExitStack
import hashlib
import json
from pathlib import Path
import secrets
import sys
import tempfile

import asyncssh

from check_channel import attach
from check_jump_password import PasswordEndpoint
from check_routes import LOCAL, Proxy
from conpty_fixture import console


async def check(binary, root, stack):
    gateway = PasswordEndpoint("bastion", root)
    target = PasswordEndpoint("one", root)
    catalog = root / "shell-one.json"
    remote = root / "remote"
    remote.mkdir()
    release = asyncio.Event()

    async def shell(proc):
        assert proc.command is None
        proc.stdout.write("READY\n")
        line = await proc.stdin.readline()
        await asyncio.wait_for(release.wait(), 5)
        proc.stdout.write("pty " + line)
        proc.exit(0)

    key = await target.start(stack, process_factory=shell,
                             sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=bytes(remote)))
    pin = key["fingerprint"]
    jump = dict(await gateway.start(stack), auth="password", identity="", timeout=2)
    gateway.allowed = target.port
    base = dict(key, fingerprint="", auth="password", identity="", timeout=2)
    routed = dict(base, jump=jump)

    def save(entry):
        data = json.dumps([entry], ensure_ascii=False).encode()
        (root / f"shell-{entry['id']}.json").write_bytes(data)
        return hashlib.sha256(data).hexdigest()

    async def run(entry, secret, outcome, action="shell", skip=False):
        profile = root / f"shell-{entry['id']}.json"
        release.clear()
        success = outcome == "saved"
        nonce = secrets.token_hex(16)
        name = rf"\\.\pipe\tern-mint-trust-{nonce}"
        before = target.logins
        pid = asyncio.get_running_loop().create_future()
        prompted = asyncio.Event()
        attempts = [secret]
        if outcome == "wrong-jump-pin":
            attempts = []
        if outcome == "disconnect-input":
            attempts = [None]
        if success and entry.get("auth") == "password":
            attempts.append(target.secret)
        save(entry)
        steps = [(b"sftp>", b"exit\r")] if action == "files" and success else None
        process = asyncio.create_task(console(
            binary, profile, attempts, success, action=action, steps=steps, checked=True,
            files_channel=nonce, first_route=not skip, started=pid.set_result, prompted=prompted,
            host_id=entry["id"], rejoin="--first-route-skip-login" if skip else None,
            visible={"wrong-jump-pin": ["SSH 跳板：主机密钥"],
                     "wrong-jump-password": ["SSH 跳板：密码认证未通过"]}.get(outcome, []),
            absent=(pin, secret, target.secret, "must-not-run"),
        ))
        async with attach(name, await pid) as (pipe, reader):
            if outcome == "disconnect-input":
                await asyncio.wait_for(prompted.wait(), 5)
            elif outcome not in ("wrong-jump-pin", "wrong-jump-password"):
                data = await asyncio.to_thread(reader.readline, 4096)
                assert data.endswith(b"\n") and secret.encode() not in data
                assert json.loads(data) == dict(event="verified", version=1, id=entry["id"], host=LOCAL,
                                                port=target.port, user="one", fingerprint=pin)
                assert target.logins == before
                if success and "jump" in entry and action == "shell":
                    # A desktop decision can legitimately take longer than
                    # the configured TCP handshake timeout.
                    await asyncio.sleep(entry["timeout"] + .2)
                    assert target.logins == before
                if outcome == "cancel":
                    reply = dict(event="cancel")
                elif outcome == "disconnect":
                    reply = None
                else:
                    result = dict(entry, fingerprint=pin)
                    if outcome == "changed-hop":
                        result["jump"] = dict(entry["jump"], jump=dict(jump, user="different"))
                    if outcome == "changed":
                        result["login"] = [{"send": "unapproved"}]
                    if outcome == "wrong-pin":
                        result["fingerprint"] = jump["fingerprint"]
                    digest = save(result)
                    if outcome == "wrong-digest":
                        digest = "0" * 64
                    reply = dict(event="saved", digest=digest)
                if reply:
                    pipe.write(json.dumps(reply).encode() + b"\n")
            if outcome not in ("disconnect", "disconnect-input"):
                try:
                    assert not await asyncio.to_thread(reader.read, 1)
                except BrokenPipeError:
                    pass
        if success and action == "shell":
            async with attach(rf"\\.\pipe\tern-mint-files-{nonce}", pid.result()) as (pipe, reader):
                ready = json.loads(await asyncio.to_thread(reader.readline, 4096))
                assert ready["event"] == "ready" and ready["port"] == target.port
                pipe.write(b'{"op":"list","id":1,"remote":"."}\n')
                listing = json.loads(await asyncio.to_thread(reader.readline, 4096))
                assert listing["event"] == "listing" and listing["entries"] == []
            release.set()
        await asyncio.wait_for(process, 5)
        assert target.logins == before + int(success)
        assert secret.encode() not in profile.read_bytes() and target.secret.encode() not in profile.read_bytes()
        if skip and success:
            assert json.loads(profile.read_bytes()) == [dict(entry, fingerprint=pin)]

    for invalid in [base, dict(routed, fingerprint=pin), dict(base, jump=key)]:
        save(invalid)
        await console(binary, catalog, [], False, checked=True, first_route=True,
                      files_channel=secrets.token_hex(16))
    save(routed)
    await console(binary, catalog, [], False, checked=False, first_route=True,
                  files_channel=secrets.token_hex(16))
    await console(binary, catalog, [], False, checked=True, first_route=True)
    assert target.connections == gateway.connections == 0
    await run(dict(base, jump=dict(jump, fingerprint=pin)), gateway.secret, "wrong-jump-pin")
    await run(routed, gateway.secret, "disconnect-input")
    assert not gateway.attempts and not target.connections
    await run(routed, secrets.token_hex(16), "wrong-jump-password", action="files")
    assert gateway.attempts == [False] and not target.connections
    for outcome in ["cancel", "disconnect", "changed", "wrong-pin", "wrong-digest"]:
        await run(routed, gateway.secret, outcome)
    assert not target.logins
    print("PASS: explicit route only, pin before input, GUI loss, cancellation, changed snapshot and digest")
    for entry, action in [(routed, "shell"), (dict(key, jump=jump, fingerprint=""), "files")]:
        prior = len(gateway.attempts), target.connections
        await run(entry, gateway.secret, "saved", action)
        assert (len(gateway.attempts), target.connections) == (prior[0] + 1, prior[1] + 1)
    assert all(gateway.attempts[1:]) and target.attempts == [True]
    print("PASS: one bastion login and one target connection across desktop approval, shell and files")
    saved = dict(routed, id=secrets.token_hex(16), group="manager",
                 login=[dict(send="must-not-run")])
    profile = root / f"shell-{saved['id']}.json"
    for entry, action in [(saved, "files"), (dict(saved, fingerprint=pin), "shell"),
                          (dict(saved, login=[]), "shell")]:
        save(entry)
        prior = gateway.connections
        await console(binary, profile, [], False, checked=True, action=action,
                      rejoin="--first-route-skip-login", host_id=saved["id"],
                      files_channel=secrets.token_hex(16))
        assert gateway.connections == prior
    await run(saved, gateway.secret, "changed", skip=True)
    prior = len(gateway.attempts), target.connections
    # The shell echoes the first line. The console requires 'pty hello'
    # from manual input, so an unexpected immediate step fails the test.
    await run(saved, gateway.secret, "saved", skip=True)
    assert (len(gateway.attempts), target.connections) == (prior[0] + 1, prior[1] + 1)
    print("PASS: skip once retains reviewed steps, rejects edits and takes manual input")
    inner = PasswordEndpoint("inner", root)
    inner.allowed = target.port
    second = dict(await inner.start(stack), jump=jump)
    gateway.allowed = inner.port
    via = dict(base, jump=second)
    await run(via, gateway.secret, "changed-hop")
    before = gateway.logins, inner.logins, target.connections
    await run(via, gateway.secret, "saved")
    assert (gateway.logins, inner.logins, target.connections) == tuple(n + 1 for n in before)
    print("PASS: outer password, inner key, changed outer identity rejected, single first-route tunnel")
    for kind in ["http", "socks5"]:
        secret = "试" + secrets.token_hex(16)
        proxy = Proxy(kind, target.port, ("operator", secret))
        server = await stack.enter_async_context(await asyncio.start_server(proxy.serve, LOCAL, 0))
        address = dict(kind=kind, host=LOCAL, port=server.sockets[0].getsockname()[1], user="operator")
        before = target.connections
        await run(dict(base, proxy=address), secret, "saved")
        assert proxy.requests == 1 and not proxy.errors and target.connections == before + 1
        print(f"PASS: one {kind} CONNECT with hidden Unicode input across approval")


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint first 验证 ") as tmp:
        async with asyncio.timeout(75), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
