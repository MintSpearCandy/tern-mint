# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Exercise mint-ssh routes, forwards and login using only private loopback endpoints."""

import argparse
import asyncio
import base64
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


LOCAL = "127.0.0.1"
LOGIN = [
    {"expect": "", "send": "start"},
    {"expect": "pick[0]?", "send": "first"},
    {"expect": "optional:", "optional": True, "send": "skip"},
    {"expect": r"next:\d+>", "regex": True, "send": "second"},
    {"expect": "done:", "send": "third"},
]


def reserved():
    sock = socket.socket()
    sock.bind((LOCAL, 0))
    return sock


async def echo(reader, writer):
    try:
        while data := await reader.read(16384):
            writer.write(data)
            await writer.drain()
    finally:
        writer.close()


async def round_trip(port):
    reader, writer = await asyncio.open_connection(LOCAL, port)
    try:
        token = secrets.token_bytes(20000)
        writer.write(token)
        await writer.drain()
        assert await reader.readexactly(len(token)) == token, "forwarded bytes changed"
    finally:
        writer.close()
        await writer.wait_closed()


async def released(port):
    try:
        _, writer = await asyncio.open_connection(LOCAL, port)
    except ConnectionRefusedError:
        return
    writer.close()
    raise AssertionError(f"listener still active on {port} after shell exit")


class Endpoint(asyncssh.SSHServer):
    """No shell commands are executed. Only a fixture-owned peer may be reached."""

    def __init__(self, name, root):
        self.identity = asyncssh.generate_private_key("ssh-ed25519")
        self.key = asyncssh.generate_private_key("ssh-ed25519")
        self.path = root / name
        self.path.write_bytes(self.identity.export_private_key("openssh"))
        self.connections = self.logins = 0
        self.destinations = []
        self.listeners = []
        self.allowed = self.listen = None
        self.name = name

    async def start(self, stack, **kwargs):
        server = await stack.enter_async_context(await asyncssh.listen(
            LOCAL, 0, server_factory=lambda: self, server_host_keys=[self.key], **kwargs))
        self.port = server.get_port()
        return dict(id=self.name, group="fixture", host=LOCAL, port=self.port, user=self.name,
                    identity=str(self.path), fingerprint=self.key.get_fingerprint())

    def connection_made(self, conn):
        self.connections += 1

    def begin_auth(self, username):
        self.logins += 1
        return True

    def public_key_auth_supported(self):
        return True

    def validate_public_key(self, username, key):
        return username == self.name and key == self.identity.convert_to_public()

    def connection_requested(self, dest_host, dest_port, orig_host, orig_port):
        self.destinations.append((dest_host, dest_port))
        return (dest_host, dest_port) == (LOCAL, self.allowed)

    def server_requested(self, listen_host, listen_port):
        self.listeners.append((listen_host, listen_port))
        return (listen_host, listen_port) == (LOCAL, self.listen)


async def relay(reader, writer):
    try:
        while data := await reader.read(65536):
            writer.write(data)
            await writer.drain()
    except ConnectionError:
        pass
    finally:
        writer.close()


class Proxy:
    """Verify CONNECT on the wire. Always dial the fixed fixture, never a supplied address."""

    def __init__(self, kind, target, auth=None):
        self.auth = auth
        self.kind = kind
        self.target = target
        self.reject = False
        self.requests = 0
        self.errors = []

    async def serve(self, reader, writer):
        try:
            if self.kind == "http":
                headers = await reader.readuntil(b"\r\n\r\n")
                line = f"CONNECT {LOCAL}:{self.target} HTTP/1.1\r\n".encode()
                assert headers.startswith(line)
                if self.auth is None:
                    assert b"authorization:" not in headers.lower()
                else:
                    encoded = base64.b64encode(":".join(self.auth).encode())
                    assert b"Proxy-Authorization: Basic " + encoded in headers.split(b"\r\n")
                reply = b"HTTP/1.1 403 Forbidden\r\n\r\n" if self.reject else (
                    b"HTTP/1.1 200 Connection Established\r\nX-Fixture: yes\r\n\r\n")
            else:
                if self.auth is None:
                    assert await reader.readexactly(3) == b"\x05\x01\x00"
                    writer.write(b"\x05\x00")
                else:
                    assert await reader.readexactly(3) == b"\x05\x01\x02"
                    writer.write(b"\x05\x02")
                    assert await reader.readexactly(1) == b"\x01"
                    for value in self.auth:
                        length = (await reader.readexactly(1))[0]
                        assert await reader.readexactly(length) == value.encode()
                    writer.write(b"\x01\x00")
                prefix = await reader.readexactly(4)
                assert prefix[:3] == b"\x05\x01\x00"
                if prefix[3] == 1:
                    assert await reader.readexactly(4) == socket.inet_aton(LOCAL)
                else:
                    assert prefix[3] == 3
                    size = (await reader.readexactly(1))[0]
                    assert await reader.readexactly(size) == LOCAL.encode()
                assert await reader.readexactly(2) == self.target.to_bytes(2)
                reply = bytes([5, int(self.reject), 0, 1]) + socket.inet_aton(LOCAL) + b"\x00\x01"
            self.requests += 1
            writer.write(reply)
            await writer.drain()
            if not self.reject:
                source, sink = await asyncio.open_connection(LOCAL, self.target)
                await asyncio.gather(relay(reader, sink), relay(source, writer))
        except Exception as exc:
            self.errors.append(exc)
        finally:
            writer.close()


class Client:
    def __init__(self, exe, root):
        self.exe = exe
        self.file = root / "hosts.json"

    def save(self, host):
        data = json.dumps([host]).encode()
        self.file.write_bytes(data)
        return hashlib.sha256(data).hexdigest()

    async def call(self, host, *args, fails=False, digest=True):
        sha = self.save(host)
        flags = ["--expected-sha256", sha if digest is True else digest] if digest else []
        proc = await asyncio.to_thread(
            subprocess.run, [self.exe, *flags, self.file, "one", *args],
            input=b"", capture_output=True, timeout=12, creationflags=subprocess.CREATE_NO_WINDOW)
        out, err = proc.stdout, proc.stderr
        assert proc.returncode == int(fails), (args, proc.returncode, out[:120], err[:300])
        if fails:
            assert not out and err, (args, out, err)
        return out


async def check(binary, root, stack):
    client = Client(binary, root)
    target = Endpoint("one", root)
    gateway = Endpoint("gateway", root)
    files = root / "files"
    files.mkdir()
    (files / "sample").write_bytes(b"sample")
    shell_errors = []
    shells = []
    scenario = "ordered"

    async def process(proc):
        if proc.command is not None:
            if proc.command == "verify" and await proc.stdin.read() == b"":
                proc.stdout.write(b"verified\n")
                proc.exit(0)
            else:
                proc.exit(99)
            return
        try:
            shells.append(proc.get_terminal_type())
            if scenario in ("open", "resume"):
                proc.stdout.write(b"build$ ")
                if scenario == "open":
                    assert await proc.stdin.readuntil(b"\r") == b"initialize\r"
                else:
                    try:
                        await asyncio.wait_for(proc.stdin.read(1), 0.4)
                    except TimeoutError:
                        pass
                    else:
                        raise AssertionError("login command replayed after restart")
                proc.stdout.write(b"READY\r\n")
                assert await proc.stdin.readuntil(b"\r") == b"hello\r"
                proc.stdout.write(b"pty hello\r\n")
                proc.exit(0)
                return
            if scenario == "early-exit":
                assert await proc.stdin.readuntil(b"\r") == b"first\r"
                proc.exit(1)
                return
            if scenario == "timeout":
                # Optional timeout releases the unconditional step. After
                # a required timeout even a late matching prompt is inert.
                assert await proc.stdin.readuntil(b"\r") == b"resumed\r"
                await asyncio.sleep(1.4)
                proc.stdout.write(b"late:READY\r\n")
                assert await proc.stdin.readuntil(b"\r") == b"hello\r"
                proc.stdout.write(b"pty hello\r\n")
                proc.exit(0)
                return
            if scenario == "manual":
                proc.stdout.write(b"READY\r\n")
                assert await proc.stdin.readuntil(b"\r") == b"hello\r"
                proc.stdout.write(b"manual:")
                try:
                    await asyncio.wait_for(proc.stdin.read(1), 0.3)
                except TimeoutError:
                    proc.stdout.write(b"pty hello\r\n")
                    proc.exit(0)
                    return
                raise AssertionError("login continued after manual input")
            assert await proc.stdin.readuntil(b"\r") == b"start\r"
            # Regex-like punctuation is literal. Do not answer a near match or
            # a partial prompt, even when the two fragments arrive separately.
            proc.stdout.write(b"pick0 / pi")
            first = asyncio.create_task(proc.stdin.readuntil(b"\r"))
            done, _ = await asyncio.wait({first}, timeout=0.1)
            assert not done, "answered an incomplete prompt"
            proc.stdout.write(b"ck[0]?")
            assert await first == b"first\r"
            proc.stdout.write(b"\x1b]0;optional:\x07ne\x1b[3")
            reply = asyncio.create_task(proc.stdin.readuntil(b"\r"))
            done, _ = await asyncio.wait({reply}, timeout=0.1)
            assert not done, "answered a hidden title or partial regex"
            proc.stdout.write(b"2mxt:12>\x1b[0mdone:")
            assert await reply == b"second\r"
            assert await proc.stdin.readuntil(b"\r") == b"third\r"
            await asyncio.gather(round_trip(local), round_trip(remote))
            # Repeated prompts must be inert. READY wakes the real terminal
            # driver, whose hello should be the very next input.
            proc.stdout.write(b"pick[0]?next:12>done:READY\r\n")
            assert await proc.stdin.readuntil(b"\r") == b"hello\r"
            proc.stdout.write(b"pty hello\r\n")
            proc.exit(0)
        except Exception as exc:
            shell_errors.append(exc)
            proc.exit(1)

    host = await target.start(stack, process_factory=process, line_editor=False, encoding=None,
                              sftp_factory=lambda chan: asyncssh.SFTPServer(chan, chroot=str(files)))
    host.update(tasks={"check": "verify"})
    jump = await gateway.start(stack)
    gateway.allowed = target.port
    pin = (host["fingerprint"] + "\n").encode()
    wrong = target.identity.get_fingerprint()

    async def probe(entry):
        before, auth = target.connections, target.logins
        output = await client.call(dict(entry, fingerprint=""), "probe")
        assert output == pin and target.connections == before + 1 and target.logins == auth

    async def reject_pin(entry):
        before, auth = target.connections, target.logins
        await client.call(dict(entry, fingerprint=wrong), "run", "check", fails=True)
        assert target.connections == before + 1 and target.logins == auth

    routed = dict(host, jump=jump)
    for digest in [False, "0" * 64]:
        await client.call(dict(routed, fingerprint=""), "probe", digest=digest, fails=True)
    await client.call(dict(routed, fingerprint=""), "run", "check", fails=True)
    for invalid in [dict(jump, fingerprint=""), dict(jump, jump=jump), dict(jump, prompt=True)]:
        await client.call(dict(host, jump=invalid), "run", "check", fails=True)
    assert target.connections == gateway.connections == 0
    await probe(dict(routed, auth="password", identity=""))
    await reject_pin(routed)
    assert gateway.logins == 2 and gateway.destinations == [(LOCAL, target.port)] * 2
    before = target.connections
    await client.call(dict(host, jump=dict(jump, fingerprint=wrong)), "run", "check", fails=True)
    assert gateway.connections == 3 and gateway.logins == 2 and target.connections == before
    gateway.allowed = None
    await client.call(routed, "run", "check", fails=True)
    await client.call(dict(routed, fingerprint=""), "probe", fails=True)
    assert len(gateway.destinations) == 4 and target.connections == before
    gateway.allowed = target.port
    print("PASS: protected probe, pinned jump and target, rejected channel without fallback")

    for kind in ["socks5", "http"]:
        proxy = Proxy(kind, target.port)
        server = await stack.enter_async_context(await asyncio.start_server(proxy.serve, LOCAL, 0))
        address = dict(kind=kind, host=LOCAL, port=server.sockets[0].getsockname()[1])
        via = dict(host, proxy=address)
        await probe(via)
        await reject_pin(via)
        assert await client.call(via, "run", "check") == b"verified\n"
        before = target.connections
        proxy.reject = True
        await client.call(via, "run", "check", fails=True)
        await client.call(dict(via, fingerprint=""), "probe", fails=True)
        assert target.connections == before and proxy.requests == 5 and not proxy.errors
        print(f"PASS: {kind} CONNECT, probe, target pin and rejection without fallback")

    service = await stack.enter_async_context(await asyncio.start_server(echo, LOCAL, 0))
    target.allowed = service.sockets[0].getsockname()[1]
    with closing(reserved()) as a, closing(reserved()) as b:
        local, remote = a.getsockname()[1], b.getsockname()[1]
        target.listen = remote
        forwards = [dict(direction=direction, listen=port, host=LOCAL, port=target.allowed)
                    for direction, port in [("local", local), ("remote", remote)]]
        shell = dict(routed, forwards=forwards, login=LOGIN)
        # Occupy both requested listeners so even an attempted local bind
        # would break the non-shell actions.
        a.listen()
        b.listen()
        await probe(shell)
        assert await client.call(shell, "run", "check") == b"verified\n"
        listing = json.loads(await client.call(shell, "list-json", "."))
        assert [item["name"] for item in listing["entries"]] == ["sample"]
        assert not shells and not target.listeners and not target.destinations
        before = target.connections
        await client.call(dict(shell, forwards=forwards * 2), "shell", fails=True)
        assert target.connections == before
        await client.call(shell, "shell", fails=True)
        assert not shells and not target.listeners
    print("PASS: probe, task and SFTP skip shell login and both forwards")

    target.listen = None
    await client.call(shell, "shell", fails=True)
    assert not shells and target.listeners == [(LOCAL, remote)]
    await released(local)
    target.listeners.clear()
    target.listen = remote
    print("PASS: duplicate, occupied and refused forwarding rules prevent shell startup")

    from conpty_fixture import console

    async def terminal(entry):
        client.save(entry)
        try:
            await console(binary, client.file, [], True,
                          visible={"timeout": ("timed out", "skipped (timeout)"),
                                   "ordered": ("Login 1/5", "Login 3/5", "skipped", "Login 5/5"),
                                   "manual": ("cancelled by input",)}[scenario])
        finally:
            if shell_errors:
                raise shell_errors[0]

    before = target.connections
    for steps in [LOGIN * 2, [dict(expect="", send="first\nsecond")],
                  [dict(expect="[", regex=True, send="invalid")], [dict(send="x", timeout=121)]]:
        await client.call(dict(host, login=steps), "shell", fails=True)
    assert not shells and target.connections == before
    await terminal(shell)
    assert shells == ["xterm-256color"]
    assert target.listeners == [(LOCAL, remote)] and target.destinations == [(LOCAL, target.allowed)]
    await asyncio.gather(released(local), released(remote))
    print("PASS: ConPTY ordered login, split literal and regex prompts, two forwards and teardown")

    scenario = "manual"
    await terminal(dict(host, login=[dict(expect="manual:", send="unexpected")]))
    assert len(shells) == 2
    print("PASS: manual input cancels pending login")

    scenario = "timeout"
    await terminal(dict(host, login=[
        dict(expect="absent", send="skip", timeout=1, optional=True),
        dict(send="resumed"),
        dict(expect="late:", send="unexpected", timeout=1),
        dict(send="must not run"),
    ]))
    print("PASS: optional timeout continues and required timeout returns control to the user")

    scenario = "early-exit"
    client.save(dict(host, login=[dict(send="first"), dict(expect="later", send="never-send")]))
    await console(binary, client.file, [], False, steps=[],
                  visible=("Login 1/2", "Login 2/2", "waiting", "stopped"),
                  absent=("never-send", "later"))
    assert not shell_errors
    print("PASS: remote exit stops pending steps and reports only progress")

    native = root / "shell-one.json"
    native.write_text(json.dumps([dict(host, group="manager",
                                       login=[dict(expect="build$ ", send="initialize")])]),
                      encoding="utf8")
    for scenario in ("open", "resume", "open"):
        launch = secrets.token_hex(16) if scenario == "open" else None
        await console(binary, native, [], True, checked=True, files_channel=launch,
                      visible=("Login 1/1", "sent") if launch else ("skipped on resume",),
                      absent=("initialize",))
        assert not shell_errors
    print("PASS: only fresh native opens send login steps, restored catalogs stay interactive")

    host_id = secrets.token_hex(16)
    reviewed = root / f"shell-{host_id}.json"
    reviewed.write_text(json.dumps([dict(host, id=host_id, group="manager",
                                        login=[dict(expect="build$ ", send="initialize")])]),
                        encoding="utf8")
    before = target.connections
    for action, checked, channel in [("files", True, secrets.token_hex(16)),
                                     ("shell", False, secrets.token_hex(16)),
                                     ("shell", True, None), ("shell", True, "invalid")]:
        await console(binary, reviewed, [], False, checked=checked, files_channel=channel,
                      rejoin="--run-login", host_id=host_id, action=action)
    assert target.connections == before
    for scenario in ("resume", "open", "resume"):
        run = scenario == "open"
        await console(binary, reviewed, [], True, checked=True, files_channel=secrets.token_hex(16),
                      rejoin="--run-login" if run else "--skip-login", host_id=host_id,
                      visible=("Login 1/1", "sent") if run else (), absent=("initialize",))
        assert not shell_errors
    assert target.connections == before + 3
    print("PASS: GUI retry needs a fresh channel, saved shell and digest; login opt-in lasts once")


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint routes ") as tmp:
        async with asyncio.timeout(90), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with Python assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    # A deliberately rejected host key resets a transport. Windows Proactor
    # can miss the detach on reset, blocking Server.wait_closed indefinitely.
    asyncio.run(main(parser.parse_args().binary.resolve(strict=True)),
                loop_factory=asyncio.SelectorEventLoop)
