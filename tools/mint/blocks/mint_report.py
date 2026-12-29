# mint-tool: rpc-v1
"""One-shot Windows test counts and an optional device check. Importing the client never changes stdio."""

import hashlib
import json
import os
import re
import secrets
import sys
import threading
import time
from contextlib import contextmanager, ExitStack

if os.name == "nt":
    import _winapi as win
    import ctypes as c
    from ctypes import wintypes as w

    class _Security(c.Structure):
        _fields_ = [("size", w.DWORD), ("descriptor", w.LPVOID), ("inherit", w.BOOL)]

    kernel = c.WinDLL("kernel32", use_last_error=True)
    adv = c.WinDLL("advapi32", use_last_error=True)
    kernel.GetNamedPipeClientProcessId.argtypes = [w.HANDLE, w.LPDWORD]
    kernel.GetNamedPipeServerProcessId.argtypes = [w.HANDLE, w.LPDWORD]
    kernel.GetProcessTimes.argtypes = [w.HANDLE] + [c.POINTER(w.FILETIME)] * 4
    kernel.LocalFree.argtypes = [w.LPVOID]
    kernel.LocalFree.restype = w.LPVOID
    adv.OpenProcessToken.argtypes = [w.HANDLE, w.DWORD, c.POINTER(w.HANDLE)]
    adv.GetTokenInformation.argtypes = [w.HANDLE, w.DWORD, w.LPVOID, w.DWORD, w.LPDWORD]
    adv.ConvertSidToStringSidW.argtypes = [w.LPVOID, c.POINTER(w.LPWSTR)]
    adv.ConvertStringSecurityDescriptorToSecurityDescriptorW.argtypes = [
        w.LPCWSTR, w.DWORD, c.POINTER(w.LPVOID), w.LPDWORD]

_ALPHABET = "23456789ABCDEFGHJKLMNPQRSTUVWXYZ"
_LIMIT = 256
_UPDATES = 32
_SECONDS = 60
_QUERY_SYNC = 0x1000 | 0x100000  # PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE
_REJECT_REMOTE = 0x8
_ANONYMOUS = 0x100000  # SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS (level 0)


class ReportError(Exception):
    """The one-shot report was refused, interrupted or invalid."""


class ReportDeclined(ReportError):
    """The operator explicitly declined pairing or the observation."""


_STEPS = ("indicator_on", "display_ok", "serial_ready")
_ANSWERS = ("skip", "fail", "pass")


def _require(ok):
    if not ok:
        raise ReportError("Report unavailable or invalid.")


def _own(stack, handle):
    stack.callback(win.CloseHandle, handle)
    return handle


def _account(process):
    token = w.HANDLE()
    _require(adv.OpenProcessToken(process, 8, c.byref(token)))  # TOKEN_QUERY
    try:
        def info(kind):
            data = (c.c_uint64 * 128)()
            n = w.DWORD()
            size = 4 if kind in (12, 20) else c.sizeof(data)
            _require(adv.GetTokenInformation(token, kind, data, size, c.byref(n)))
            return data

        user = info(1)  # TOKEN_USER starts with a SID pointer
        sid = w.LPWSTR()
        _require(adv.ConvertSidToStringSidW(c.c_void_p.from_buffer(user), c.byref(sid)))
        try:
            # TOKEN_STATISTICS starts with TokenId and AuthenticationId (two LUIDs).
            return sid.value, info(10)[1], info(12)[0], info(20)[0]  # SessionId, Elevation
        finally:
            kernel.LocalFree(sid)
    finally:
        win.CloseHandle(token.value)


def _birth(process):
    created, exited, system, user = (w.FILETIME() for _ in range(4))
    _require(kernel.GetProcessTimes(process, created, exited, system, user))
    return (created.dwHighDateTime << 32) | created.dwLowDateTime


def _code():
    groups = ("".join(secrets.choice(_ALPHABET) for _ in range(4)) for _ in range(3))
    return f"{os.getpid()}-" + "-".join(groups)


def _pid(code):
    _require(type(code) is str and len(code) <= 25)
    _require(re.fullmatch(rf"[1-9][0-9]{{0,9}}(?:-[{_ALPHABET}]{{4}}){{3}}", code))
    pid = int(code.partition("-")[0])
    _require(pid < 2**32)
    return pid


def _name(code, process):
    tag = hashlib.sha256(f"{code}.{_birth(process)}".encode("ascii")).hexdigest()
    return "\\\\.\\pipe\\TernMint.Report.v1." + tag


def _listen(stack, code):
    me = win.GetCurrentProcess()
    sid = _account(me)[0]
    sd = w.LPVOID()
    _require(adv.ConvertStringSecurityDescriptorToSecurityDescriptorW(
        f"D:P(A;;GA;;;{sid})", 1, c.byref(sd), None))
    try:
        sa = _Security(c.sizeof(_Security), sd, False)
        return _own(stack, win.CreateNamedPipe(
            _name(code, me),
            win.PIPE_ACCESS_DUPLEX | win.FILE_FLAG_FIRST_PIPE_INSTANCE | win.FILE_FLAG_OVERLAPPED,
            win.PIPE_TYPE_MESSAGE | win.PIPE_READMODE_MESSAGE | _REJECT_REMOTE,
            1, _LIMIT, _LIMIT, 0, c.addressof(sa)))
    finally:
        kernel.LocalFree(sd)


def _peer(stack, pid):
    _require(pid and pid != os.getpid())
    process = _own(stack, win.OpenProcess(_QUERY_SYNC, False, pid))
    _require(_account(process) == _account(win.GetCurrentProcess()))
    _alive(process)
    return process


def _alive(process):
    _require(win.WaitForSingleObject(process, 0) == win.WAIT_TIMEOUT)


def _pipe_pid(handle, *, client):
    read = kernel.GetNamedPipeClientProcessId if client else kernel.GetNamedPipeServerProcessId
    pid = w.DWORD()
    _require(read(handle, c.byref(pid)))
    return pid.value


def _wait(op, end, peer=None):
    # The OVERLAPPED and buffer must outlive any pending operation.
    try:
        timeout = int((end - time.monotonic()) * 1000)
        _require(timeout > 0)
        handles = [op.event] if peer is None else [op.event, peer]
        _require(win.WaitForMultipleObjects(handles, False, timeout) == win.WAIT_OBJECT_0)
        size, error = op.GetOverlappedResult(True)
        _require(error == 0)
        return size
    except BaseException:
        op.cancel()
        op.GetOverlappedResult(True)
        raise


def _unique(items):
    result = dict(items)
    _require(len(result) == len(items))
    return result


def _unsupported(_):
    raise ReportError("Only integer counts are supported.")


def _decode(raw):
    _require(0 < len(raw) <= _LIMIT)
    try:
        obj = json.loads(raw.decode("ascii"), object_pairs_hook=_unique,
                         parse_float=_unsupported, parse_constant=_unsupported)
    except (UnicodeError, ValueError, RecursionError):
        raise ReportError("Malformed report.") from None
    _require(type(obj) is dict)
    return obj


class _Wire:
    def __init__(self, pipe, peer, end):
        self.pipe, self.peer, self.end = pipe, peer, end

    def send(self, obj):
        _require(time.monotonic() < self.end)
        _alive(self.peer)
        raw = json.dumps(obj, separators=(",", ":"), allow_nan=False).encode("ascii")
        _require(len(raw) <= _LIMIT)
        op, _ = win.WriteFile(self.pipe, raw, True)
        _require(_wait(op, self.end, self.peer) == len(raw))

    def read(self):
        _require(time.monotonic() < self.end)
        op, _ = win.ReadFile(self.pipe, _LIMIT, True)
        _wait(op, self.end, self.peer)
        return _decode(op.getbuffer())


def _counts(obj):
    _require(set(obj) == {"passed", "failed", "skipped"})
    _require(all(type(v) is int and 0 <= v <= 999999 for v in obj.values()))


def _percent(value):
    _require(type(value) is int and 0 <= value <= 100)


def _ready(obj, version=1):
    _require(set(obj) == {"version", "ready"}
             and type(obj["version"]) is int and obj["version"] == version)
    _require(type(obj["ready"]) is str and re.fullmatch("[a-f0-9]{24}", obj["ready"]))
    return obj["ready"]


def _observation(wire, step):
    """Version 2 binds one fixed observation to this client before counts."""
    wire.send({"hello": 2, "check": step})
    reply = wire.read()
    if reply == {"version": 2, "declined": True} and reply["declined"] is True:
        raise ReportDeclined("Pairing declined.")
    _require(reply.pop("check", None) == step)
    ticket = _ready(reply, 2)
    wire.send({"ticket": ticket, "check": step})
    reply = wire.read()
    _require(reply.pop("for", None) == ticket)
    if reply == {"version": 2, "declined": True} and reply["declined"] is True:
        raise ReportDeclined("Operator declined to answer.")
    decision = reply.pop("decision", None)
    _require(decision in _ANSWERS)
    next_ticket = _ready(reply, 2)
    _require(next_ticket != ticket)
    return decision, next_ticket


class _Client:
    def __init__(self, wire, step=None):
        self._wire = wire
        self._owner = threading.current_thread()
        self._remaining = _UPDATES
        if step is None:
            self._version = 1
            wire.send({"hello": 1})
            self._ticket = _ready(wire.read())
        else:
            self._version = 2
            self.decision, self._ticket = _observation(wire, step)

    def _exchange(self, data, final):
        _require(self._ticket and threading.current_thread() is self._owner)
        ticket, self._ticket = self._ticket, None
        try:
            self._wire.send({"ticket": ticket, **data})
            reply = self._wire.read()
        except OSError:
            raise ReportError("Report disconnected.") from None
        if final:
            _require(set(reply) == {"done"} and reply["done"] is True)
        else:
            self._ticket = _ready(reply, self._version)

    def progress(self, percent):
        """Report at most 32 integer percentages, 0 through 100."""
        _percent(percent)
        _require(self._remaining > 0)
        self._exchange({"progress": percent}, False)
        self._remaining -= 1

    def summary(self, *, passed, failed, skipped=0):
        """Submit the three final counters once. No strings or test paths."""
        counts = dict(passed=passed, failed=failed, skipped=skipped)
        _counts(counts)
        self._exchange(counts, True)


def attach(code):
    """Connect once and wait for approval. Keep all calls on this thread."""
    return _attach(code, None)


def attach_check(code, *, step="indicator_on"):
    """Request one fixed check. Read decision (pass, fail or skip) on entry."""
    _require(type(step) is str and step in _STEPS)
    return _attach(code, step)


@contextmanager
def _attach(code, step):
    if os.name != "nt":
        raise ReportError("Windows required.")
    pid = _pid(code)
    end = time.monotonic() + _SECONDS
    with ExitStack() as stack:
        try:
            server = _peer(stack, pid)
            pipe = _own(stack, win.CreateFile(
                _name(code, server), win.GENERIC_READ | win.GENERIC_WRITE, 0, 0,
                win.OPEN_EXISTING, win.FILE_FLAG_OVERLAPPED | _ANONYMOUS, 0))
            _require(_pipe_pid(pipe, client=False) == pid)
            _alive(server)
            win.SetNamedPipeHandleState(pipe, win.PIPE_READMODE_MESSAGE, None, None)
            client = _Client(_Wire(pipe, server, end), step)
        except OSError:
            raise ReportError("No matching receiver or approval.") from None
        try:
            yield client
        finally:
            client._ticket = None


def _accept(stack, pipe, end):
    op = win.ConnectNamedPipe(pipe, overlapped=True)
    _wait(op, end)
    pid = _pipe_pid(pipe, client=True)
    process = _peer(stack, pid)
    _require(_pipe_pid(pipe, client=True) == pid)
    return pid, _Wire(pipe, process, end)


def _collect(wire, run, observation=None):
    version = 2 if observation else 1
    for step in range(_UPDATES + 1):
        # Admission and each acknowledgement enable exactly one request.
        ticket = secrets.token_hex(12)
        ready = {"version": version, "ready": ticket}
        if step == 0 and observation:
            ready.update(observation)
        wire.send(ready)
        obj = wire.read()
        _require(obj.pop("ticket", None) == ticket)
        _alive(wire.peer)
        if set(obj) == {"progress"}:
            _require(step < _UPDATES)
            _percent(obj["progress"])
            run.progress(obj["progress"])
        else:
            _counts(obj)
            return obj


def _observe(wire, run, text, pid, code, step):
    # Only receiver-owned questions and labels can reach the operator.
    _require(callable(getattr(run, "choose", None)))
    choices = getattr(run, "_choose_version", None)
    _require(type(choices) is int and choices == 1)
    question = text(step)
    prompt = text("allow_check").format(pid=pid, end=code[-4:], question=question)
    if run.choose(prompt, [text("deny"), text("once")]) != text("once"):
        wire.send({"version": 2, "declined": True})
        return None
    ticket = secrets.token_hex(12)
    wire.send({"version": 2, "check": step, "ready": ticket})
    _require(wire.read() == {"ticket": ticket, "check": step})
    _alive(wire.peer)
    # Keep Pass away from the previous Allow button.
    labels = [text(k) for k in _ANSWERS]
    reply = run.choose(text("confirm").format(pid=pid, question=question), [text("deny"), *labels])
    if reply == text("deny"):
        wire.send({"version": 2, "for": ticket, "declined": True})
        return None
    _require(reply in labels)
    _alive(wire.peer)
    return {"for": ticket, "decision": _ANSWERS[labels.index(reply)]}


_TEXT = {
    "indicator_on": ("Is the device indicator lit?", "设备指示灯亮起了吗？", "裝置指示燈亮起了嗎？"),
    "display_ok": ("Does the display match the test?", "屏幕显示符合预期吗？", "螢幕顯示符合預期嗎？"),
    "serial_ready": ("Did the expected serial startup message appear?",
                     "串口出现预期的启动提示了吗？", "序列埠出現預期的啟動提示了嗎？"),
    "allow_check": ("Allow PID {pid} (code ending {end}) one answer and one test report? {question}",
                    "允许 PID {pid}（配对码末尾 {end}）获取一次答复并提交一份测试报告吗？{question}",
                    "允許 PID {pid}（配對碼末尾 {end}）取得一次答覆並提交一份測試回報嗎？{question}"),
    "deny": ("Decline", "拒绝", "拒絕"),
    "once": ("Allow once", "仅允许这次", "僅允許這次"),
    "pass": ("Pass", "通过", "通過"),
    "fail": ("Fail", "未通过", "未通過"),
    "skip": ("Skip", "跳过", "跳過"),
    "check_declined": ("Operator check declined.", "已拒绝本次核对。", "已拒絕本次核對。"),
    "recorded": ("Operator", "人工核对", "人工核對"),
    "indicator_on_label": ("Indicator", "指示灯", "指示燈"),
    "display_ok_label": ("Display", "屏幕", "螢幕"),
    "serial_ready_label": ("Serial startup", "串口启动", "序列埠啟動"),
    "confirm": ("Answer PID {pid} · {question}", "向 PID {pid} 发送答复 · {question}",
                "向 PID {pid} 傳送答覆 · {question}"),
    "pair": ("Pairing code", "配对码", "配對碼"),
    "client": ("Local test process", "本机测试进程", "本機測試程序"),
    "ask": ("Allow PID {pid} (code ending {end}) to report progress and test counts once?",
            "允许进程 PID {pid}（配对码末尾 {end}）仅此次报告进度和测试计数？",
            "允許程序 PID {pid}（配對碼末尾 {end}）僅此一次回報進度與測試計數？"),
    "active": ("Receiving counts", "等待测试计数", "等待測試計數"),
    "declined": ("Report declined.", "已拒绝报告。", "已拒絕回報。"),
    "closed": ("No report received. Start a new run to pair again.",
               "未收到报告。请重新运行以再次配对。", "未收到回報。請重新執行以再次配對。"),
    "status": ("Report", "报告", "回報"),
    "passed": ("Passed", "通过", "通過"),
    "failed": ("Failed", "失败", "失敗"),
    "skipped": ("Skipped", "跳过", "跳過"),
}


def _receive(run):
    language = {"zh-Hans": 1, "zh-Hant": 2}.get(getattr(run, "ui_language", None), 0)

    def text(key):
        return _TEXT[key][language]

    def stop(key):
        run.table([text("status")], [[text(key)]])
        run.result(text(key))

    end = time.monotonic() + _SECONDS
    with ExitStack() as stack:
        try:
            code = _code()
            pipe = _listen(stack, code)
            run.table([text("pair")], [[code]])
            pid, wire = _accept(stack, pipe, end)
            hello = wire.read()
            version = hello.get("hello")
            _require(type(version) is int)
            if version == 1:
                _require(set(hello) == {"hello"})
            else:
                _require(version == 2 and set(hello) == {"hello", "check"}
                         and hello["check"] in _STEPS)
            _alive(wire.peer)
            run.table([text("client")], [[f"PID {pid}"]])
            observation = None
            if version == 2:
                observation = _observe(wire, run, text, pid, code, hello["check"])
                if not observation:
                    stop("check_declined")
                    return
            elif not run.ask(text("ask").format(pid=pid, end=code[-4:])):
                stop("declined")
                return
            _alive(wire.peer)
            run.table([text("status")], [[text("active")]])
            counts = _collect(wire, run, observation)
        except (OSError, ReportError):
            stop("closed")
            return

        keys = ("passed", "failed", "skipped")
        headers = [text(k) for k in keys]
        values = [str(counts[k]) for k in keys]
        if observation:
            headers.insert(0, text("recorded"))
            values.insert(0, text(observation["decision"]))
        run.table(headers, [values])
        result = " · ".join(f"{k} {v}" for k, v in zip(headers, values))
        if observation:
            result = text(hello["check"] + "_label") + " · " + result
        run.result(result)
        # Confirm only after the tool host accepts the result. The client
        # may have gone away in the meantime. Never overwrite the result.
        try:
            wire.send({"done": True})
        except (OSError, ReportError):
            pass


def _demo(check=False):
    print(f"PID {os.getpid()}", flush=True)
    try:
        if sys.stdin.isatty():
            from getpass import getpass
            code = getpass("Pairing code: ")
        else:
            code = sys.stdin.readline(27).rstrip("\r\n")
        connect = attach_check if check else attach
        with connect(code.strip().upper()) as report:
            report.progress(50)
            if check:
                print(f"Operator: {report.decision}", flush=True)
                report.summary(passed=int(report.decision == "pass"),
                               failed=int(report.decision == "fail"),
                               skipped=int(report.decision == "skip"))
            else:
                report.summary(passed=7, failed=1, skipped=2)
    except ReportDeclined:
        raise SystemExit("Operator check declined.") from None
    except (EOFError, OSError, ReportError):
        raise SystemExit("No report sent or confirmation unavailable.") from None
    print("Report submitted.")


if __name__ == "__main__":
    _host = sys.modules.get("mint_run")
    if os.name == "nt" and getattr(_host, "run_id", None):
        _receive(_host)
    elif sys.argv[1:] in (["--demo"], ["--demo-check"]):
        _demo(sys.argv[1] == "--demo-check")
    else:
        raise SystemExit("Open report.json in Mint, then run mint_report.py --demo or --demo-check.")
