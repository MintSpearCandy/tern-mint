# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Private loopback fixtures for raw RX without live user sessions or ports."""
import asyncio
import ctypes as c
import json
import msvcrt
import os
from pathlib import Path
import secrets
import select
import socket
import struct
import subprocess
import sys
import tempfile
import time

import asyncssh

from check_sync import connect, console, device, endpoint, here, kernel


def authorize(path, pid, age=0):
    ticket = secrets.token_bytes(16)
    with connect(path, pid) as ctrl:
        packet = struct.pack("<QI", time.time_ns() // 1_000_000 - age, os.getpid()) + ticket
        assert ctrl.write(packet) == len(packet)
    return rf"\\.\pipe\tern-mint-rx-reader-{ticket.hex()}"


def read(pipe, size):
    raw = c.c_void_p(msvcrt.get_osfhandle(pipe.fileno()))
    deadline = time.monotonic() + 3
    pending = c.c_uint32()
    data = bytearray()
    while len(data) < size:
        assert time.monotonic() < deadline
        assert kernel.PeekNamedPipe(raw, None, 0, None, c.byref(pending), None)
        if pending.value:
            data.extend(pipe.read(min(pending.value, size - len(data))))
        else:
            time.sleep(.005)
    return bytes(data)


def frame(pipe, lane):
    code, generation, seq, offset, us, n = struct.unpack("<BQQQQI", read(pipe, 37))
    assert code == lane and n <= 8192 and generation > 0
    return generation, seq, offset, us, read(pipe, n)


def device_test():
    path = endpoint().replace("-sync-", "-rx0-")
    binary = here / "device/target/debug/mint-device.exe"
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(5)
        with device.console(binary, "tcp", "127.0.0.1", str(listener.getsockname()[1])) as term:
            pid = kernel.GetProcessId(term.proc)
            with device.connected(listener, term) as peer:
                stale = authorize(path, pid, age=3000)
                peer.sendall(b"BEFORE")
                term.expect("BEFORE")
                assert not kernel.WaitNamedPipeW(stale, 100)
                # A different local PID cannot consume the grant. No payload
                # may be exposed even while it owns the first connection.
                stolen = authorize(path, pid)
                deadline = time.monotonic() + 2
                while not kernel.WaitNamedPipeW(stolen, 20):
                    assert time.monotonic() < deadline
                    time.sleep(.01)
                subprocess.run([sys.executable, "-B", "-c",
                                "import sys\nwith open(sys.argv[1], 'r+b', buffering=0) as p:\n"
                                "    try: assert not p.read(1)\n    except OSError: pass",
                                stolen], check=True, timeout=3)
                assert not kernel.WaitNamedPipeW(stolen, 50)
                ticket = authorize(path, pid)
                with connect(ticket, pid) as first:
                    g, seq, pos, _, data = frame(first, 0)
                    assert not data and pos == 6
                    peer.sendall(b"ONE")
                    assert frame(first, 1)[4] == b"ONE"
                    with connect(authorize(path, pid), pid) as second:
                        assert frame(second, 0)[:3] == (g, seq + 1, 9)
                        term.key(b"local")
                        device.received(peer, b"local")
                        raw = bytes(range(256))
                        peer.sendall(raw)
                        for reader in first, second:
                            received = bytearray()
                            while len(received) < len(raw):
                                gen, _, offset, _, chunk = frame(reader, 1)
                                assert gen == g and offset == 9 + len(received)
                                received.extend(chunk)
                            assert received == raw
                        assert not select.select([peer], [], [], .1)[0]
                        peer.shutdown(socket.SHUT_WR)
                        for reader in first, second:
                            assert frame(reader, 3)[2] == 265
                term.expect(device.RECONNECT)
                assert not kernel.WaitNamedPipeW(ticket, 100)
                assert not kernel.WaitNamedPipeW(path, 100)
                term.key(b"\r")
                with device.connected(listener, term):
                    with connect(authorize(path, pid), pid) as new:
                        gen, seq, pos, _, _ = frame(new, 0)
                        assert gen != g and (seq, pos) == (0, 0)
    print("PASS TCP two independent cursors, all bytes, no TX, expired grant, end and reconnect")


async def ssh_test(root):
    path = endpoint().replace("-sync-", "-rx0-")
    key = asyncssh.generate_private_key("ssh-ed25519")
    secret = secrets.token_hex(12)
    ready = asyncio.Event()
    send = asyncio.Event()
    done = asyncio.Event()

    class Server(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            assert not kernel.WaitNamedPipeW(path, 20)
            return password == secret

    async def shell(proc):
        await asyncio.sleep(.15)
        assert not kernel.WaitNamedPipeW(path, 20)
        proc.stdout.write(b"READY\n")
        assert await proc.stdin.readexactly(6) == b"setup\r"
        ready.set()
        await send.wait()
        proc.stdout.write(b"\xff\x00\x1b[31m")
        proc.stderr.write(b"remote")
        await done.wait()
        proc.exit(0)

    async with await asyncssh.listen("127.0.0.1", 0, server_factory=Server, encoding=None,
                                     server_host_keys=[key], process_factory=shell) as server:
        catalog = root / "one.json"
        catalog.write_text(json.dumps([dict(id="one", host="127.0.0.1", port=server.get_port(),
                                            fingerprint=key.get_fingerprint(), user="tester",
                                            identity="", auth="password", group="lab",
                                            login=[dict(expect="READY", send="setup")])]))
        ids = []
        proc = asyncio.create_task(console(here / "ssh/target/debug/mint-ssh.exe", catalog,
                                           [secret], True, checked=True, steps=[],
                                           started=ids.append, timeout=12))
        await asyncio.wait_for(ready.wait(), 6)
        name = await asyncio.to_thread(authorize, path, ids[0])
        with await asyncio.to_thread(connect, name, ids[0]) as pipe:
            assert (await asyncio.to_thread(frame, pipe, 0))[4] == b""
            send.set()
            assert (await asyncio.to_thread(frame, pipe, 1))[4] == b"\xff\x00\x1b[31m"
            assert (await asyncio.to_thread(frame, pipe, 2))[4] == b"remote"
            done.set()
            await asyncio.to_thread(frame, pipe, 3)
        await proc
    print("PASS SSH authenticated shell only, no login replay, binary RX and extended output")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization")
    device_test()
    with tempfile.TemporaryDirectory() as tmp:
        asyncio.run(ssh_test(Path(tmp)))
