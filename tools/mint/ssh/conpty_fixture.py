"""Exercise the interactive client inside a private Windows pseudoconsole."""
import asyncio
import ctypes as c
import hashlib
import msvcrt
import os
import subprocess
import time
from contextlib import ExitStack

kernel = c.WinDLL("kernel32", use_last_error=True)
Ptr = c.c_void_p
Dword = c.c_uint32


class StartupInfo(c.Structure):
    # STARTUPINFOEXW, including the three standard handles used by Mint's PTY.
    _fields_ = [
        ("cb", Dword), ("reserved", Ptr), ("desktop", Ptr), ("title", Ptr),
        ("position", Dword * 2), ("dimensions", Dword * 2), ("characters", Dword * 2),
        ("fill", Dword), ("flags", Dword), ("show", c.c_ushort), ("length", c.c_ushort),
        ("reserved2", Ptr), ("stdin", Ptr), ("stdout", Ptr), ("stderr", Ptr), ("attrs", Ptr),
    ]


class ProcessInfo(c.Structure):
    _fields_ = [("process", Ptr), ("thread", Ptr), ("pid", Dword), ("tid", Dword)]


def check(value):
    if not value:
        raise c.WinError(c.get_last_error())


async def console(binary, catalog, attempts, success, *, quick=None, visible=(), absent=(),
                  action="shell", steps=None, cwd=None, checked=False, files_channel=None,
                  started=None, timeout=10, first_route=False, prompted=None, expected_code=None,
                  host_id="one", rejoin=None, gui_login=False):
    with ExitStack() as stack:
        def pipe():
            reader, writer = os.pipe()
            return stack.enter_context(os.fdopen(reader, "rb", buffering=0)), stack.enter_context(
                os.fdopen(writer, "wb", buffering=0))

        stdin, send = pipe()
        recv, stdout = pipe()
        pc = Ptr()
        read = Ptr(msvcrt.get_osfhandle(recv.fileno()))
        check(kernel.CreatePseudoConsole(120 | (30 << 16), Ptr(msvcrt.get_osfhandle(stdin.fileno())),
              Ptr(msvcrt.get_osfhandle(stdout.fileno())), 0, c.byref(pc)) == 0)
        stack.callback(kernel.ClosePseudoConsole, pc)
        stdin.close()
        stdout.close()
        size = c.c_size_t()
        kernel.InitializeProcThreadAttributeList(None, 1, 0, c.byref(size))
        attrs = c.create_string_buffer(size.value)
        check(kernel.InitializeProcThreadAttributeList(attrs, 1, 0, c.byref(size)))
        stack.callback(kernel.DeleteProcThreadAttributeList, attrs)
        check(kernel.UpdateProcThreadAttribute(attrs, 0, 0x20016, pc, c.sizeof(pc), None, None))
        # Prevent inherited streams from bypassing the new console.
        startup = StartupInfo(cb=c.sizeof(StartupInfo), attrs=c.addressof(attrs),
                              flags=subprocess.STARTF_USESTDHANDLES, stdin=-1, stdout=-1, stderr=-1)
        info = ProcessInfo()
        action_args = action if isinstance(action, list) else [action]
        args = [catalog, host_id, *action_args] if quick is None else ["--quick-shell", *quick]
        if checked:
            args = ["--expected-sha256", hashlib.sha256(catalog.read_bytes()).hexdigest(), *args]
        if rejoin is not None:
            args = [rejoin, *args]
        if first_route:
            args = ["--first-route", *args]
        if gui_login:
            args = ["--gui-login", *args]
        if files_channel is not None:
            args = ["--files-channel", f"{files_channel}:{os.getpid()}", *args]
        cmd = c.create_unicode_buffer(subprocess.list2cmdline([binary, *args]))
        check(kernel.CreateProcessW(None, cmd, None, None, False, 0x80000, None, c.c_wchar_p(str(cwd)) if cwd else None,
                                    c.byref(startup), c.byref(info)))
        proc = Ptr(info.process)
        stack.callback(kernel.CloseHandle, proc)
        kernel.CloseHandle(Ptr(info.thread))
        if started:
            started(info.pid)
        output = bytearray()
        deadline = time.monotonic() + timeout
        prompt_count = 0
        sent = False
        pending = list(steps or [])
        offset = 0
        while True:
            if time.monotonic() > deadline:
                kernel.TerminateProcess(proc, 1)
                raise TimeoutError(f"console stalled after {prompt_count} prompts")
            available = Dword()
            if kernel.PeekNamedPipe(read, None, 0, None, c.byref(available), None) and available.value:
                output.extend(recv.read(available.value))

                if output.count("留空取消".encode()) > prompt_count:
                    assert prompt_count < len(attempts), "unexpected password prompt"
                    if prompted:
                        prompted.set()
                    if attempts[prompt_count] is not None:
                        send.write(attempts[prompt_count].encode() + b"\r")
                    prompt_count += 1
                if pending and (index := output.find(pending[0][0], offset)) >= 0:
                    marker, data = pending.pop(0)
                    offset = index + len(marker)
                    send.write(data)
                if steps is None and b"READY" in output and not sent:
                    sent = True
                    send.write(b"hello\r")
            elif kernel.WaitForSingleObject(proc, 0) == 0:
                break
            await asyncio.sleep(0.02)
        status = Dword()
        check(kernel.GetExitCodeProcess(proc, c.byref(status)))
        assert all(word.encode() not in output for word in attempts if word), "password echoed"
        assert all(word.encode() in output for word in visible), "missing authentication context"
        assert not any(word.encode() in output for word in absent), "unsafe prompt displayed"
        assert prompt_count == len(attempts)
        assert status.value == (expected_code if expected_code is not None else (0 if success else 1)), status.value
        assert not pending
        if steps is None:
            assert (b"pty hello" in output) == success
