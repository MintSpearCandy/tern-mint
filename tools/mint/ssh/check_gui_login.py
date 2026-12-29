# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0", "bcrypt==5.1.0"]
# ///
"""Exercise one-use desktop challenges, private ConPTY and temporary loopback identities."""
import asyncio
from contextlib import AsyncExitStack, closing
import hashlib
import json
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import tempfile

import asyncssh
from cryptography.hazmat.primitives import serialization

from check_channel import attach
from check_jump_password import PasswordEndpoint
from check_routes import LOCAL, Proxy, reserved
from conpty_fixture import console


async def check(binary, root, stack):
    def invoke(*args, data=b""):
        result = subprocess.run([binary, *args], input=data, capture_output=True, timeout=8)
        assert not result.stderr and not result.returncode
        return result.stdout.strip()

    assert invoke("--gui-login-version") == b"1"
    phrase, wrong, otp, proxy_secret = (secrets.token_hex(20) for _ in range(4))
    release = asyncio.Event()
    script = None

    class Endpoint(PasswordEndpoint):
        def kbdint_auth_supported(self):
            return True

        def get_kbdint_challenge(self, username, lang, submethods):
            return "Identity", "Two\nsteps", "", [("First code", True)]

        def validate_kbdint_response(self, username, responses):
            if responses == [otp]:
                return "Identity", "Challenge", "", [("Second code", False)]
            return responses == [self.secret]

    async def shell(proc):
        assert proc.command is None
        if script == "auto":
            proc.stdout.write("sign:\n")
            assert (await proc.stdin.readline()).strip() == "automatic"
        # Only feed the terminal after desktop readiness. Closing the login
        # client at this point must have no effect on the running shell.
        await asyncio.wait_for(release.wait(), 6)
        proc.stdout.write("READY\n")
        proc.stdout.write("pty " + await proc.stdin.readline())
        proc.exit(0)

    target, gate = Endpoint("dest", root), PasswordEndpoint("gateway", root)
    key = await target.start(stack, process_factory=shell)
    jump = dict(await gate.start(stack), auth="password", identity="")
    gate.allowed = target.port
    key.update(id=secrets.token_hex(16), group="manager", auth="key", timeout=1)
    password = dict(key, auth="password", identity="", remember=True)
    protected = dict(key, prompt=True, remember=True, identity=str(root / "encrypted-key"))
    catalog = root / f"shell-{key['id']}.json"
    admin = root / f"credential-{key['id']}.json"
    dynamic_secret = secrets.token_hex(16)
    hidden = [wrong, phrase, otp, gate.secret, target.secret, proxy_secret, dynamic_secret]

    def save(path, row):
        data = json.dumps([row]).encode()
        assert all(word.encode() not in data for word in hidden)
        path.write_bytes(data)
        return hashlib.sha256(data).hexdigest()

    def manage(entry, operation, result, secret=""):
        digest = save(admin, entry)
        assert invoke("--expected-sha256", digest, admin, entry["id"], "credential-" + operation,
                      data=secret.encode()) == result

    async def run(entry, questions=(), *, outcome="ready", action="shell", quick=False,
                  first=False, rejoin=None, wait=False, automatic=True, opt_out=False):
        release.clear()
        nonce = secrets.token_hex(16)
        pid = asyncio.get_running_loop().create_future()
        save(catalog, entry)
        steps = [(b"sftp>", b"exit\r")] if action == "files" else None
        temp = [LOCAL, str(target.port), target.name, key["fingerprint"]] if quick else None
        process = asyncio.create_task(console(
            binary, catalog, [], outcome == "ready", absent=[*hidden, "First code", "Second code"],
            host_id=key["id"], checked=not quick, quick=temp, started=pid.set_result, timeout=16,
            gui_login=True, files_channel=nonce, action=action, steps=steps, rejoin=rejoin,
            first_route=first and not rejoin))
        try:
            helper = await pid
            endpoint = rf"\\.\pipe\tern-mint-auth-{nonce}"
            if wait:
                intruder = Path(__file__).with_name("check_channel.py")
                probe = await asyncio.to_thread(subprocess.run,
                    [sys.executable, intruder, endpoint, str(helper)], capture_output=True, timeout=5)
                assert probe.returncode == 0 and not probe.stdout and not probe.stderr
            async with AsyncExitStack() as pipes:
                pipe, reader = await pipes.enter_async_context(attach(endpoint, helper))
                if first:
                    trust, server = await pipes.enter_async_context(
                        attach(rf"\\.\pipe\tern-mint-trust-{nonce}", helper))
                count, stages = 0, []
                while True:
                    line = await asyncio.to_thread(reader.readline, 16384)
                    assert line.endswith(b"\n"), "unexpected end of login channel"
                    assert all(word.encode() not in line for word in hidden)
                    event = json.loads(line)
                    if event["event"] == "start":
                        assert event == dict(event="start", version=1, method=entry["auth"],
                                             host=LOCAL, port=target.port, user=target.name)
                    elif event["event"] == "stage":
                        stages.append(event["stage"])
                        if first and event["stage"] == "host":
                            notice = json.loads(await asyncio.to_thread(server.readline, 4096))
                            assert notice["event"] == "verified"
                            assert notice["fingerprint"] == key["fingerprint"]
                            verified = dict(entry, fingerprint=key["fingerprint"])
                            digest = save(catalog, verified)
                            if entry.get("remember"):
                                manage(verified, "promote", b"saved")
                            trust.write(json.dumps(dict(event="saved", digest=digest)).encode() + b"\n")
                    elif event["event"] == "prompt":
                        assert count < len(questions), event["kind"]
                        kind, secret, attempt = questions[count]
                        count += 1
                        assert event["id"] == count and event["attempt"] == attempt
                        assert event["kind"] == kind and event["host"] == LOCAL
                        assert event["remember"] == (kind in ("password", "passphrase")
                                                     and bool(entry.get("remember")) and not quick)
                        if kind == "interactive":
                            expected = "First code" if count == 1 else "Second code"
                            assert event["label"].startswith(expected) and "\n" not in event["label"]
                        if kind == "jump":
                            assert (event["port"], event["user"]) == (gate.port, gate.name)
                        if kind == "dynamic":
                            assert event["user"] == "mint" and event["port"] == entry["forwards"][0]["listen"]
                            assert str(event["port"]) in event["label"]
                        if wait:
                            await asyncio.sleep(entry["timeout"] + .2)
                        if outcome == "disconnect":
                            break
                        reply = dict(op="answer", id=count, secret=secret)
                        if secret is None:
                            reply = dict(op="cancel", id=count)
                        if secret == "stale-id":
                            reply["id"] += 1
                        if opt_out:
                            reply["remember"] = False
                        pipe.write(json.dumps(reply).encode() + b"\n")
                    elif event["event"] == "ready":
                        assert stages == ["connecting", "host", "auth", "shell"]
                        assert outcome == "ready" and event["input"] == automatic
                        if "forwards" in entry:
                            port = entry["forwards"][0]["listen"]
                            if questions[-1][1]:
                                source, sink = await asyncio.open_connection(LOCAL, port)
                                try:
                                    sink.write(b"\x05\x01\x02")
                                    assert await source.readexactly(2) == b"\x05\x02"
                                    sink.write(b"\x01\x04mint" + bytes([len(dynamic_secret)]) + dynamic_secret.encode())
                                    assert await source.readexactly(2) == b"\x01\x00"
                                finally:
                                    sink.close()
                                    await sink.wait_closed()
                            else:
                                with socket.socket() as test:
                                    test.bind((LOCAL, port))
                        break
                    else:
                        assert event == dict(event="failed", reason=outcome), event["event"]
                        break
                assert count == len(questions)
        finally:
            release.set()
            await process

    manual = [("password", target.secret, 1)]
    try:
        await run(password, [("password", None, 1)], outcome="cancelled")
        await run(password, [("password", "stale-id", 1)], outcome="cancelled")
        await run(password, manual, outcome="disconnect")
        await run(dict(password, fingerprint=jump["fingerprint"]), outcome="host")
        assert not target.attempts
        await run(password, [("password", wrong, i) for i in range(1, 4)], outcome="auth")
        assert target.attempts == [False] * 3
        manage(password, "status", b"missing")
        await run(password, manual, wait=True, opt_out=True)
        manage(password, "status", b"missing")
        await run(password, manual, quick=True)
        manage(password, "status", b"missing")
        await run(password, [("password", wrong, 1), ("password", target.secret, 2)])
        manage(password, "status", b"saved")
        await run(password)
        await run(password, action="files", automatic=False)
        manage(password, "set", b"saved", wrong)
        await run(password, [("password", target.secret, 2)])
        await run(password)
        print("PASS: desktop delay, cancel, stale ID, EOF, host pin, retry, opt-out, vault, quick, SFTP")

        await run(key)
        await run(dict(key, prompt=True, remember=True))
        encrypted = serialization.load_ssh_private_key(target.path.read_bytes(), None)
        Path(protected["identity"]).write_bytes(encrypted.private_bytes(
            serialization.Encoding.PEM, serialization.PrivateFormat.PKCS8,
            serialization.BestAvailableEncryption(phrase.encode())))
        manage(protected, "status", b"missing")
        await run(protected, [("passphrase", wrong, 1), ("passphrase", phrase, 2)])
        manage(protected, "status", b"saved")
        await run(protected)
        manage(protected, "forget", b"")
        for account in (gate, target):
            openssh = serialization.load_ssh_private_key(account.path.read_bytes(), None)
            Path(protected["identity"]).write_bytes(openssh.private_bytes(
                serialization.Encoding.PEM, serialization.PrivateFormat.OpenSSH,
                serialization.BestAvailableEncryption(phrase.encode())))
            if account is gate:
                await run(protected, [("passphrase", phrase, 1)], outcome="auth")
                manage(protected, "status", b"missing")
            else:
                manage(protected, "set", b"saved", wrong)
                await run(protected, [("passphrase", phrase, 2)])
                await run(protected)
        await run(dict(password, auth="interactive", remember=False),
                  [("interactive", otp, 1), ("interactive", target.secret, 1)])
        print("PASS: encrypted PKCS8 and OpenSSH, denied key never saved, stale key rotation, keyboard-interactive")

        script = "auto"
        commands = dict(password, login=[dict(expect="sign:", send="automatic")])
        await run(commands, rejoin="--run-login")
        script = None
        await run(commands, rejoin="--skip-login")
        await run(dict(password, login=[dict(expect="never", send="unused", timeout=1)]),
                  automatic=False)
        print("PASS: login script before ready, skip, manual recovery without automatic input")

        for answer in ("", dynamic_secret):
            with closing(reserved()) as sock:
                rule = dict(direction="dynamic", host="", port=0, listen=sock.getsockname()[1])
            await run(dict(password, forwards=[rule]), [("dynamic", answer, 1)])
        print("PASS: skip dynamic forwarding or enable a separate password for the local SOCKS5 listener")

        manage(password, "forget", b"")
        routed = dict(password, fingerprint="", jump=jump)
        manage(routed, "set", b"saved", target.secret)
        await run(routed, [("jump", gate.secret, 1)], first=True)
        manage(routed, "status", b"missing")
        manage(password, "status", b"saved")
        assert gate.attempts == [True]
        for kind in ("http", "socks5"):
            proxy = Proxy(kind, target.port, ("tester", proxy_secret))
            server = await stack.enter_async_context(await asyncio.start_server(proxy.serve, LOCAL, 0))
            route = dict(kind=kind, host=LOCAL, port=server.sockets[0].getsockname()[1], user="tester")
            await run(dict(password, proxy=route), [("proxy", proxy_secret, 1)])
            assert proxy.requests == 1 and not proxy.errors
        print("PASS: first-route trust + pending promotion, password jump, SOCKS5 and HTTP credentials")
    finally:
        for entry in [password, dict(password, fingerprint=""), protected, dict(key, prompt=True, remember=True)]:
            manage(entry, "forget", b"")
            manage(entry, "status", b"missing")


async def main(binary, root):
    async with AsyncExitStack() as stack:
        await check(binary, root, stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    with tempfile.TemporaryDirectory(prefix="mint-login-") as tmp:
        asyncio.run(main(Path(sys.argv[1]).resolve(strict=True), Path(tmp)),
                    loop_factory=asyncio.SelectorEventLoop)
