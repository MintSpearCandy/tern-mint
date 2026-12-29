"""Lifetime of the reviewed tool child and its descendants."""

import os
import signal
import subprocess
import threading


def _windows_job(child):
    import ctypes as c
    from ctypes import wintypes as w

    class Basic(c.Structure):
        _fields_ = [
            ("process_time", c.c_int64), ("job_time", c.c_int64), ("flags", w.DWORD),
            ("min_ws", c.c_size_t), ("max_ws", c.c_size_t), ("active", w.DWORD),
            ("affinity", c.c_size_t), ("priority", w.DWORD), ("scheduling", w.DWORD),
        ]

    class Extended(c.Structure):
        _fields_ = [
            ("basic", Basic), ("io", c.c_uint64 * 6), ("process_memory", c.c_size_t),
            ("job_memory", c.c_size_t), ("peak_process", c.c_size_t), ("peak_job", c.c_size_t),
        ]

    kernel = c.WinDLL("kernel32", use_last_error=True)
    kernel.CreateJobObjectW.argtypes = [c.c_void_p, w.LPCWSTR]
    kernel.CreateJobObjectW.restype = w.HANDLE
    kernel.SetInformationJobObject.argtypes = [w.HANDLE, c.c_int, c.c_void_p, w.DWORD]
    kernel.AssignProcessToJobObject.argtypes = [w.HANDLE, w.HANDLE]
    kernel.CloseHandle.argtypes = [w.HANDLE]
    job = kernel.CreateJobObjectW(None, None)
    if not job:
        raise c.WinError(c.get_last_error())
    try:
        limits = Extended()
        limits.basic.flags = 0x2000 | 0x200 | 0x8  # KILL_ON_JOB_CLOSE, JOB_MEMORY, ACTIVE_PROCESS
        limits.basic.active = 8
        limits.job_memory = 256 * 1024 * 1024
        if not kernel.SetInformationJobObject(job, 9, c.byref(limits), c.sizeof(limits)):
            raise c.WinError(c.get_last_error())
        # Use the original CPython Popen process handle, never look up a PID.
        if not kernel.AssignProcessToJobObject(job, int(child._handle)):
            raise c.WinError(c.get_last_error())
        return lambda: kernel.CloseHandle(job)
    except BaseException:
        kernel.CloseHandle(job)
        raise


class Job:
    def __init__(self, argv, directory):
        self.lock = threading.Lock()
        windows = os.name == "nt"
        env = {key: os.environ[key] for key in ("SystemRoot", "WINDIR") if key in os.environ}
        self.child = subprocess.Popen(
            argv, cwd=directory, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, close_fds=True, start_new_session=not windows,
            creationflags=subprocess.CREATE_NO_WINDOW if windows else 0,
        )
        try:
            # The trusted bootstrap cannot enter user code before hello is acknowledged.
            if windows:
                self._stop = _windows_job(self.child)
            else:
                self._stop = lambda: os.killpg(self.child.pid, signal.SIGKILL)
        except BaseException:
            self.child.kill()
            self.child.wait()
            self.child.stdin.close()
            self.child.stdout.close()
            raise

    def close(self):
        with self.lock:
            if self._stop is not None:
                try:
                    self._stop()
                except ProcessLookupError:
                    pass
                self._stop = None
