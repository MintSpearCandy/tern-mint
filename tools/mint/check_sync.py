# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Local-only ConPTY tests for the shared live input pipe."""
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

here = Path(__file__).resolve().parent
sys.path[:0] = [str(here / "device"), str(here / "ssh")]
import check as device
from conpty_fixture import console, kernel

kernel.CreateFileW.restype = c.c_void_p


def endpoint():
    name = secrets.token_hex(16)
    os.environ["TERN_MINT_SYNC"] = f"{name}:{os.getpid()}"
    return rf"\\.\pipe\tern-mint-sync-{name}"


def connect(path, pid):
    deadline = time.monotonic() + 3
    while True:
        raw = kernel.CreateFileW(path, 0xc0000000, 0, None, 3, 0x110000, None)
        if raw != c.c_void_p(-1).value:
            break
        if time.monotonic() > deadline:
            raise c.WinError(c.get_last_error())
        time.sleep(.02)
    fd = msvcrt.open_osfhandle(raw, os.O_RDWR | os.O_BINARY)
    reported = c.c_uint32()
    assert kernel.GetNamedPipeServerProcessId(c.c_void_p(raw), c.byref(reported))
    assert reported.value == pid
    assert kernel.SetNamedPipeHandleState(c.c_void_p(raw), c.byref(c.c_uint32(1)), None, None)
    return os.fdopen(fd, "r+b", buffering=0)


def send(pipe, data, age=0):
    frame = struct.pack("<Q", time.time_ns() // 1_000_000 - age) + data
    assert pipe.write(frame) == len(frame)


def acknowledged(pipe, count):
    deadline = time.monotonic() + 2
    raw = c.c_void_p(msvcrt.get_osfhandle(pipe.fileno()))
    available = c.c_uint32()
    while True:
        assert kernel.PeekNamedPipe(raw, None, 0, None, c.byref(available), None)
        if available.value >= count:
            assert pipe.read(count) == b"\x01" * count
            return
        assert time.monotonic() < deadline, "input was not acknowledged"
        time.sleep(.002)


def claims(path, pid):
    # The daemon claims a new handle for every reviewed submission. Include
    # an abandoned claim, then keep one handle for a complete broadcast.
    # Fill the daemon's outstanding-key window without waiting between keys.
    keys = [bytes([b]) for b in b"manual keys-123\r"]
    batches = [[b"\x00quick\r"], [b"\x00draft\r"], [], keys, [b"\x00after broadcast\r"]]
    for index, packets in enumerate(batches, 1):
        try:
            with connect(path, pid) as pipe:
                for data in packets:
                    send(pipe, data)
                if packets:
                    acknowledged(pipe, len(packets))
        except OSError as exc:
            raise AssertionError(f"Input claim {index} unavailable") from exc


def closed(pipe):
    deadline = time.monotonic() + 2
    raw = c.c_void_p(msvcrt.get_osfhandle(pipe.fileno()))
    while kernel.PeekNamedPipe(raw, None, 0, None, None, None):
        assert time.monotonic() < deadline, "input pipe survived session change"
        time.sleep(.02)


def tcp(binary):
    path = endpoint()
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        listener.settimeout(4)
        with device.console(binary, "tcp", "127.0.0.1", str(listener.getsockname()[1]),
                            "--enter", "crlf", "--backspace", "bs") as term:
            pid = kernel.GetProcessId(term.proc)
            with device.connected(listener, term) as peer:
                # A different PID must not inject or leave prefetched bytes for us.
                subprocess.run([sys.executable, "-B", "-c",
                                "import os,sys,struct,time; p=open(sys.argv[1],'r+b',buffering=0);"
                                "frame=struct.pack('<Q',time.time_ns()//1000000)+b'other'\n"
                                "try: p.write(frame)\nexcept OSError: pass", path],
                               check=True, timeout=4)
                claims(path, pid)
                device.received(peer, b"quick\r\ndraft\r\nmanual keys-123\r\nafter broadcast\r\n")
                with connect(path, pid) as pipe:
                    for key in ["测试".encode(), b"\x03", b"\x7f", b"\x1b[A", b"\r"]:
                        send(pipe, key)
                    device.received(peer, "测试".encode() + b"\x03\x08\x1b[A\r\n")
                    send(pipe, b"\x00tagged line\r")
                    device.received(peer, b"tagged line\r\n")
                    term.key(b"\x1c")
                    term.expect("调试>")
                    closed(pipe)
                    assert not kernel.WaitNamedPipeW(path, 40)
                    term.key(b"\x1c")
                for key, age in [(b"old", 1000), (b"\x1d", 0)]:
                    with connect(path, pid) as pipe:
                        send(pipe, key, age)
                        closed(pipe)
                        assert not select.select([peer], [], [], .1)[0]
                with connect(path, pid) as old:
                    send(old, b"final")
                    device.received(peer, b"final")
                    term.key(b"\x1d")
                    device.disconnected(listener, term, peer)
                    closed(old)
                    assert not kernel.WaitNamedPipeW(path, 40)
                    term.key(b"\r")
                    with device.connected(listener, term) as new:
                        closed(old)
                        assert not select.select([new], [], [], .1)[0]
                        with connect(path, pid) as fresh:
                            send(fresh, b"new")
                            device.received(new, b"new")
    print("PASS TCP repeated claims, abandoned claim, keys, debug pause, expiry, disconnect and new selection")


async def ssh(binary, root):
    path = endpoint()
    key = asyncssh.generate_private_key("ssh-ed25519")
    secret = secrets.token_hex(10)
    ready = asyncio.Event()
    done = asyncio.Event()

    class Server(asyncssh.SSHServer):
        def password_auth_supported(self):
            return True

        def validate_password(self, username, password):
            assert not kernel.WaitNamedPipeW(path, 40)
            return password == secret

    async def shell(proc):
        await asyncio.sleep(.15)
        assert not kernel.WaitNamedPipeW(path, 40), "enabled during login script"
        proc.stdout.write("READY\n")
        assert (await proc.stdin.readline()).strip() == "login"
        ready.set()
        for expected in ("quick", "draft", "manual keys-123", "after broadcast"):
            assert (await proc.stdin.readline()).strip() == expected
        assert (await proc.stdin.readline()).strip() == "tagged line"
        proc.exit(0)
        done.set()

    async with await asyncssh.listen("127.0.0.1", 0, server_factory=Server,
                                     server_host_keys=[key], process_factory=shell) as server:
        catalog = root / "one.json"
        catalog.write_text(json.dumps([dict(id="one", host="127.0.0.1", port=server.get_port(),
                                            fingerprint=key.get_fingerprint(), user="tester",
                                            identity="", auth="password", group="lab",
                                            login=[dict(expect="READY", send="login")])]))
        ids = []
        proc = asyncio.create_task(console(binary, catalog, [secret], True, checked=True,
                                           steps=[], started=ids.append, timeout=8))
        await asyncio.wait_for(ready.wait(), 6)
        await asyncio.to_thread(claims, path, ids[0])
        with await asyncio.to_thread(connect, path, ids[0]) as pipe:
            send(pipe, b"\x00tagged line\r")
            await proc
            assert done.is_set()
            closed(pipe)
    print("PASS SSH login exclusion, quick and draft claims, abandoned claim, broadcast, final send and close")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without Python optimization")
    tcp(here / "device/target/debug/mint-device.exe")
    with tempfile.TemporaryDirectory() as tmp:
        asyncio.run(ssh(here / "ssh/target/debug/mint-ssh.exe", Path(tmp)))
