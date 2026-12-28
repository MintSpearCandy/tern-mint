"""Run mint-device on Windows ConPTY against a private loopback listener."""

import argparse
from contextlib import ExitStack, contextmanager
import ctypes as c
import msvcrt
import os
from pathlib import Path
import queue
import re
import select
import socket
import subprocess
import sys
import threading
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "ssh"))
from conpty_fixture import Dword, ProcessInfo, Ptr, StartupInfo, check, kernel

TIMEOUT = 8
LOOPBACK = "127.0.0.1"
RECONNECT = "按 Enter 重新连接，Esc 退出"
# Strip ConPTY cursor and rendition controls before matching terminal text.
CSI = re.compile(rb"\x1b\[[0-?]*[ -/]*[@-~]")


class Console:
    def __init__(self, proc, send, recv):
        self.proc = proc
        self.send = send
        self.pending = b""
        self.chunks = queue.Queue()

        # Drain concurrently even during ClosePseudoConsole, which can block
        # on a final frame when a child exits or an assertion fails.
        def drain():
            try:
                while chunk := recv.read(4096):
                    self.chunks.put(chunk)
            finally:
                self.chunks.put(None)

        self.reader = threading.Thread(target=drain, daemon=True)
        self.reader.start()

    def expect(self, text):
        """Consume through the next marker so a reconnect needs fresh output."""
        marker = text.encode()
        end = time.monotonic() + TIMEOUT
        while marker not in self.pending:
            remaining = end - time.monotonic()
            try:
                chunk = self.chunks.get(timeout=max(0, remaining))
            except queue.Empty:
                chunk = None
            if not chunk or remaining <= 0:
                tail = self.pending[-500:].decode(errors="replace")
                raise AssertionError(f"missing {text!r}, console tail {tail!r}")
            self.pending = CSI.sub(b"", self.pending + chunk)
        before, _, self.pending = self.pending.partition(marker)
        return before

    def key(self, data):
        if self.send.write(data) != len(data):
            raise OSError("short ConPTY write")

    def exited(self):
        assert kernel.WaitForSingleObject(self.proc, TIMEOUT * 1000) == 0, "client did not exit"
        status = Dword()
        check(kernel.GetExitCodeProcess(self.proc, c.byref(status)))
        assert status.value == 0, f"unexpected client exit {status.value}"


@contextmanager
def console(binary, *args):
    """Use the same private console and invalid inherited stdio as the SSH fixture."""
    with ExitStack() as stack:
        def pipe():
            r, w = os.pipe()
            return (stack.enter_context(os.fdopen(r, "rb", buffering=0)),
                    stack.enter_context(os.fdopen(w, "wb", buffering=0)))

        stdin, send = pipe()
        recv, stdout = pipe()
        pc = Ptr()
        check(kernel.CreatePseudoConsole(120 | (30 << 16), Ptr(msvcrt.get_osfhandle(stdin.fileno())),
              Ptr(msvcrt.get_osfhandle(stdout.fileno())), 0, c.byref(pc)) == 0)
        stdin.close()
        stdout.close()
        term = None

        @stack.callback
        def close_console():
            kernel.ClosePseudoConsole(pc)
            if term is not None:
                term.reader.join(timeout=2)
                assert not term.reader.is_alive(), "ConPTY output never closed"

        size = c.c_size_t()
        kernel.InitializeProcThreadAttributeList(None, 1, 0, c.byref(size))
        attrs = c.create_string_buffer(size.value)
        check(kernel.InitializeProcThreadAttributeList(attrs, 1, 0, c.byref(size)))
        stack.callback(kernel.DeleteProcThreadAttributeList, attrs)
        check(kernel.UpdateProcThreadAttribute(attrs, 0, 0x20016, pc, c.sizeof(pc), None, None))
        startup = StartupInfo(cb=c.sizeof(StartupInfo), attrs=c.addressof(attrs),
                              flags=subprocess.STARTF_USESTDHANDLES, stdin=-1, stdout=-1, stderr=-1)
        info = ProcessInfo()
        cmd = c.create_unicode_buffer(subprocess.list2cmdline([str(binary), *args]))
        check(kernel.CreateProcessW(None, cmd, None, None, False, 0x80000, None, None,
                                    c.byref(startup), c.byref(info)))
        kernel.CloseHandle(Ptr(info.thread))
        proc = Ptr(info.process)
        stack.callback(kernel.CloseHandle, proc)
        try:
            term = Console(proc, send, recv)
            yield term
        finally:
            if kernel.WaitForSingleObject(proc, 0) != 0:
                kernel.TerminateProcess(proc, 1)
                kernel.WaitForSingleObject(proc, 2000)


def received(peer, expected):
    buf = b""
    try:
        while len(buf) < len(expected):
            part = peer.recv(len(expected) - len(buf))
            if not part:
                break
            buf += part
    except TimeoutError as exc:
        raise AssertionError(f"timed out awaiting {expected!r}, received {buf!r}") from exc
    assert buf == expected, f"expected {expected!r}, received {buf!r}"


@contextmanager
def connected(listener, term):
    term.expect("已连接")
    term.expect(f"{LOOPBACK}:{listener.getsockname()[1]}")
    term.expect("Ctrl+]")
    peer, _ = listener.accept()
    with peer:
        peer.settimeout(TIMEOUT)
        peer.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        yield peer


def disconnected(listener, term, peer):
    term.expect(RECONNECT)
    assert peer.recv(32) == b"", "disconnect must close the socket without sending extra bytes"
    assert not select.select([listener], [], [], 0.2)[0], "unexpected automatic reconnection"


def stream(binary, listener, port):
    with console(binary, "tcp", LOOPBACK, port) as term:
        with connected(listener, term) as peer:
            # Require each byte to arrive before entering the next one.
            for code in b"nOeChO" * 32:
                term.key(bytes([code]))
                received(peer, bytes([code]))
            # The remote side emits an unsolicited update while input is idle.
            # Wait for its prefix before completing a split UTF-8 code point.
            text = "在线".encode()
            peer.sendall(b"PUSH=" + text[:1])
            assert b"nOeChO" not in term.expect("PUSH="), "local echo is on by default"
            peer.sendall(text[1:] + b"\r\n")
            term.expect("在线")
            term.key("你好𠀀".encode())
            received(peer, "你好𠀀".encode())
            for key, wire in [(b"\r", b"\r"), (b"\x7f", b"\x7f"), (b"\x08", b"\x7f"),
                              (b"\x1b[3~", b"\x1b[3~"), (b"\x1b[A", b"\x1b[A"),
                              (b"\x1b[D", b"\x1b[D"), (b"\x03", b"\x03")]:
                term.key(key)
                received(peer, wire)
            # Flush the last typed bytes even when Ctrl+] arrives with them.
            # The disconnect itself must stay local, unlike Ctrl+C above.
            term.key(b"final\x1d")
            received(peer, b"final")
            disconnected(listener, term, peer)
        term.key(b"\r")
        with connected(listener, term) as peer:
            # Let the peer consume only the first key of a burst. The other
            # direction must keep working while the application delays reads.
            burst = b"0123456789abcdef" * 128
            term.key(burst)
            received(peer, burst[:1])
            peer.sendall(b"while-busy\r\n")
            term.expect("while-busy")
            received(peer, burst[1:])
            peer.sendall(b"last-frame\r\n")
            peer.shutdown(socket.SHUT_WR)
            term.expect("last-frame")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    print("PASS: immediate input, default echo off, remote UTF-8, keys, reconnect and half-close")


def interactive(binary, listener, port):
    with console(binary, "tcp") as term:
        term.expect("TCP 地址")
        term.key(LOOPBACK.encode() + b"\r")
        term.expect("TCP 端口")
        term.key(port.encode() + b"\r")
        term.expect("按 Enter 连接")
        assert not select.select([listener], [], [], 0.2)[0], "connected before confirmation"
        term.key(b"\r")
        with connected(listener, term) as peer:
            term.key(b"A")
            received(peer, b"A")
            term.key(b"\x1d")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    print("PASS: entered endpoint and explicit confirmation")


def mappings(binary, listener, port):
    with console(binary, "tcp", LOOPBACK, port, "--enter", "crlf",
                 "--backspace", "bs", "--echo") as term:
        with connected(listener, term) as peer:
            term.key(b"EchoCheck")
            received(peer, b"EchoCheck")
            term.expect("EchoCheck")
            term.key(b"\x7f\r")
            received(peer, b"\x08\r\n")
            term.key(b"\x1d")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    with console(binary, "tcp", LOOPBACK, port, "--enter", "lf") as term:
        with connected(listener, term) as peer:
            term.key(b"\r")
            received(peer, b"\n")
            term.key(b"\x1d")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    print("PASS: local echo, BS and CRLF/LF")


def cancel(binary):
    # Never supply a COM device name. Test the serial prompt without opening hardware.
    for mode, prompt in [("serial", "串口"), ("tcp", "TCP 地址")]:
        with console(binary, mode) as term:
            term.expect(prompt)
            term.key(b"\r")
            term.exited()
    with console(binary, "serial") as term:
        term.expect("串口")
        term.key(b"not-a-device\r")
        term.expect("波特率")
        term.key(b"\r")
        term.exited()
    print("PASS: blank serial, baud and TCP prompts cancel")


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run the checks without Python optimization")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    binary = parser.parse_args().binary.resolve(strict=True)
    with socket.socket() as listener:
        listener.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
        listener.bind((LOOPBACK, 0))
        listener.listen()
        listener.settimeout(TIMEOUT)
        port = str(listener.getsockname()[1])
        stream(binary, listener, port)
        interactive(binary, listener, port)
        mappings(binary, listener, port)
        cancel(binary)
