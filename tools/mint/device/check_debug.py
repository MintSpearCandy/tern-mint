"""Run with uv run --no-project python -B check_debug.py target/debug/mint-device.exe."""
from contextlib import contextmanager
import ctypes as c
import json
import msvcrt
import os
from pathlib import Path
import secrets
import socket
import subprocess
import sys
import time

from check import LOOPBACK, TIMEOUT, console, connected, disconnected, received, kernel


@contextmanager
def attach(name):
    kernel.CreateFileW.restype = c.c_void_p
    path = rf"\\.\pipe\tern-mint-debug-{name}"
    end = time.monotonic() + TIMEOUT
    while True:
        handle = kernel.CreateFileW(path, 0xC0000000, 0, None, 3, 0x110000, None)
        if handle != c.c_void_p(-1).value:
            break
        if c.get_last_error() not in (2, 231) or time.monotonic() > end:
            raise c.WinError(c.get_last_error())
        time.sleep(.025)
    fd = msvcrt.open_osfhandle(handle, os.O_RDWR | os.O_BINARY)
    with os.fdopen(fd, "r+b", buffering=0) as client:
        yield client


def next_line(client):
    pending = bytearray()
    end = time.monotonic() + TIMEOUT
    available = c.c_uint32()
    handle = c.c_void_p(msvcrt.get_osfhandle(client.fileno()))
    while time.monotonic() < end:
        if not kernel.PeekNamedPipe(handle, None, 0, None, c.byref(available), None):
            raise c.WinError(c.get_last_error())
        if not available.value:
            time.sleep(.01)
            continue
        # Do not keep a synchronous read outstanding during a write.
        for _ in range(available.value):
            b = client.read(1)
            if b == b"\n":
                return json.loads(pending)
            pending.extend(b)
    raise TimeoutError("No channel event")


def intruder(name):
    with attach(name) as client:
        try:
            assert not client.read(1)
        except OSError as exc:
            assert exc.errno in (22, 32), exc


def verify(binary):
    name = secrets.token_hex(16)
    with socket.socket() as listener:
        listener.bind((LOOPBACK, 0))
        listener.listen()
        listener.settimeout(TIMEOUT)
        port = str(listener.getsockname()[1])
        with console(binary, "tcp", LOOPBACK, port, "--debug-channel", f"{name}:{os.getpid()}") as term:
            with connected(listener, term) as peer:
                subprocess.run([sys.executable, "-B", __file__, "--intruder", name],
                               timeout=TIMEOUT, check=True)
                with attach(name) as client:
                    def event(kind):
                        while True:
                            obj = next_line(client)
                            if obj["event"] != "progress":
                                assert obj["event"] == kind, obj
                                return obj

                    def send(**obj):
                        client.write(json.dumps(obj).encode() + b"\n")

                    assert event("ready")["target"] == f"TCP {LOOPBACK}:{port}"
                    # Watch an invalid UTF-8 sequence, control keys and a split glyph.
                    parts = [b"\x00\xff\x1c\x1d\x1b[32m\xe4", b"\xb8\xad\x1b[0m"]
                    offset = 0
                    for part in parts:
                        buf = bytearray()
                        while len(buf) < len(part):
                            if not buf:
                                peer.sendall(part)
                            rx = event("rx")
                            assert rx["offset"] == offset and rx["ms"] > 0
                            data = bytes.fromhex(rx["hex"])
                            offset += len(data)
                            buf.extend(data)
                        assert buf == part
                    term.expect("中")
                    raw = bytes(range(256))
                    for i, value in enumerate(["01 1", "x1", "0 0", "00\nFF"], 1):
                        send(op="send", id=i, format="hex", data=value, count=1, delay=0)
                        assert event("error")["code"] == "invalid"
                    send(op="send", id=5, format="hex", data=raw.hex(), count=1, delay=0)
                    received(peer, raw)
                    assert event("done")["sent"] == 256
                    term.key(b"\x1c")
                    term.expect("调试>")
                    send(op="send", id=6, format="txt", data="bad", count=1, delay=0)
                    assert event("error")["code"] == "busy"
                    term.key(b"\x1c")
                    term.expect("返回终端")
                    send(op="send", id=7, format="crlf", data="ping", count=10, delay=5000)
                    received(peer, b"ping\r\n")
                    term.key(b"X")
                    term.expect("按键未发送")
                    send(op="cancel", id=5)
                    send(op="cancel", id=7)
                    assert event("cancelled")["id"] == 7
                    term.expect("发送停止")
                    term.key(b"Z")
                    received(peer, b"Z")
                    send(op="send", id=8, format="cr", data="end", count=100, delay=1000)
                    received(peer, b"end\r")
                    # A malformed frame drops the subscription and cancels its transfer.
                    client.write(b"{}\n")
                    term.expect("发送停止")
                term.key(b"\x1d")
                disconnected(listener, term, peer)
            term.key(b"\r")
            with connected(listener, term) as peer, attach(name) as client:
                assert next_line(client)["event"] == "ready"
                term.key(b"\x1d")
                disconnected(listener, term, peer)
            term.key(b"\x1b")
            term.exited()
    print("PASS: local GUI PID, raw stream, atomic sends, exclusive input, cancel and reconnect")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Keep Python assertions enabled")
    if sys.argv[1] == "--intruder":
        intruder(sys.argv[2])
    else:
        verify(Path(sys.argv[1]).resolve(strict=True))
