"""Run mint-device on Windows ConPTY against a private loopback listener."""

import argparse
import hashlib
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
import tempfile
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


def debug(binary, listener, port):
    # The control channel is keyboard-only. Include the hotkeys in actual
    # payloads and in the remote stream, which must not act as local input.
    toggle = b"\x1c"
    raw = bytes(range(256))
    with tempfile.TemporaryDirectory() as root, console(binary, "tcp", LOOPBACK, port) as term:
        src = Path(root) / "数据 tx.bin"
        dest = Path(root) / "rx.bin"
        src.write_bytes(raw * 129 + b"\x00")

        def command(line, marker):
            term.key((line + "\r").encode())
            term.expect(marker)

        def preview(line):
            command(line, "输入 go 确认")
            assert not select.select([peer], [], [], 0.05)[0], "bytes escaped before confirmation"

        with connected(listener, term) as peer:
            term.key(toggle)
            term.expect("调试>")
            command("hex", "显示 HEX")
            command("time abs", "接收时间 UTC")
            command(f"record {src}", "无法新建录制文件")
            assert src.read_bytes() == raw * 129 + b"\x00"
            command(f"record {dest}", "开始录制 RX")
            peer.sendall(raw[:1])
            term.expect("Z] RX")
            term.expect("00000000  00")
            command("time rel", "接收批次间隔")
            peer.sendall(raw[1:])
            term.expect("ms] RX")
            term.expect("FF")
            command("stop", "录制写入完成")
            assert dest.read_bytes() == raw
            preview("send 12 34")
            command("send 01 2", "整条未发送")
            command("send 00 zz", "整条未发送")
            command("go", "请先预览")
            preview("send " + raw.hex())
            command("go", "发送完成")
            received(peer, raw)
            preview(f"file {src}")
            command("go", "发送完成")
            buf = bytearray()
            while len(buf) < src.stat().st_size:
                chunk = peer.recv(src.stat().st_size - len(buf))
                assert chunk
                buf.extend(chunk)
            assert hashlib.sha256(buf).digest() == hashlib.sha256(src.read_bytes()).digest()

            command("save ping crlf PING", "已保存 ping")
            command("save raw send 1C 1D", "已保存 raw")
            preview("run ping 3 50")
            command("go", "开始发送")
            received(peer, b"PING\r\n" * 3)
            term.expect("发送完成")
            preview("run raw 1000 60000")
            command("go", "开始发送")
            received(peer, toggle + b"\x1d")
            term.key(toggle)
            term.expect("发送期间保持本地")
            term.key(b"\x03")
            term.expect("发送停止")
            command("text", "显示文本")
            term.key(toggle)
            term.expect("返回终端")
            peer.sendall(b"BACK")
            term.expect("BACK")
            term.key(b"\x03")
            received(peer, b"\x03")
            term.key(toggle)
            term.expect("调试>")
            preview("run raw 1000 60000")
            command("go", "开始发送")
            received(peer, toggle + b"\x1d")
            peer.shutdown(socket.SHUT_WR)
            term.expect("发送停止")
            disconnected(listener, term, peer)
        term.key(b"\r")
        with connected(listener, term) as peer:
            term.key(toggle)
            term.expect("调试>")
            command("run raw", "找不到快捷项")
            command("go", "请先预览")
            term.key(b"\x1d")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    with console(binary, "tcp", LOOPBACK, port, "--no-debug") as term:
        with connected(listener, term) as peer:
            term.key(toggle)
            received(peer, toggle)
            term.key(b"\x1d")
            disconnected(listener, term, peer)
        term.key(b"\x1b")
        term.exited()
    print("PASS: raw RX/TX, local commands, timestamps, file digest, repeat/cancel and no replay")


def slow_reader(binary, listener, port):
    """Cancel an in-flight file with a stalled peer and finish RX on EOF."""
    with tempfile.TemporaryDirectory() as root, console(binary, "tcp", LOOPBACK, port) as term:
        src = Path(root) / "large.bin"
        dest = Path(root) / "captured.bin"
        with src.open("wb") as output:
            output.truncate(64 << 20)
        with connected(listener, term) as peer:
            term.key(b"\x1c")
            term.expect("调试>")
            term.key(f"record {dest}\r".encode())
            term.expect("开始录制 RX")
            term.key(f"file {src}\r".encode())
            term.expect("输入 go 确认")
            term.key(b"go\r")
            term.expect("开始发送")
            received(peer, b"\x00")
            peer.sendall(b"STILL-RECEIVING")
            term.expect("STILL-RECEIVING")
            term.key(b"cancel\r")
            term.expect("发送停止")
            term.expect("无法撤回")
            term.key(b"\x1c")
            term.expect("返回终端")
            term.key(b"X")
            size = 1
            end = time.monotonic() + TIMEOUT
            while True:
                assert time.monotonic() < end
                part = peer.recv(65536)
                assert part
                if part.endswith(b"X"):
                    assert not part[:-1].strip(b"\0")
                    size += len(part) - 1
                    break
                assert not part.strip(b"\0")
                size += len(part)
            assert 0 < size < src.stat().st_size
            peer.shutdown(socket.SHUT_WR)
            term.expect("录制写入完成")
            disconnected(listener, term, peer)
            assert dest.read_bytes() == b"STILL-RECEIVING"
        term.key(b"\x1b")
        term.exited()
    print("PASS: blocked file cancellation, concurrent RX and recording flush on EOF")


def redirected(binary, listener, port):
    """A non-interactive pipe must preserve raw output, even under pressure."""
    data = bytes(range(256)) * 4096
    with subprocess.Popen([binary, "tcp", LOOPBACK, port], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            peer, _ = listener.accept()
            with peer:
                peer.settimeout(TIMEOUT)
                proc.stdin.write(b"\x1c")
                proc.stdin.flush()
                received(peer, b"\x1c")
                result = []
                reader = threading.Thread(target=lambda: result.append(proc.stdout.read(len(data))), daemon=True)
                reader.start()
                peer.sendall(data)
                peer.shutdown(socket.SHUT_WR)
                reader.join(timeout=TIMEOUT)
                assert result == [data]
                assert peer.recv(1) == b""
                proc.stdin.write(b"\x1b")
                proc.stdin.flush()
                assert proc.wait(timeout=TIMEOUT) == 0
        finally:
            if proc.poll() is None:
                proc.kill()
    print("PASS: redirected byte stream and transparent Ctrl+backslash")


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
        debug(binary, listener, port)
        slow_reader(binary, listener, port)
        redirected(binary, listener, port)
        cancel(binary)
