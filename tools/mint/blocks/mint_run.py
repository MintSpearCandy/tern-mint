"""Small synchronous Python API for a reviewed Mint interactive tool.

Only the child bootstrap owns stdin/stdout. Tool code imports mint_run after
the host accepts the handshake. No terminal or connection API is exposed.
"""

import hashlib
import json
import os
import sys
from pathlib import Path

_reader = _writer = None
_serial = 0
run_id = None
_display_version = None


def _call(method, **params):
    global _serial
    if not _reader:
        raise RuntimeError("Open this definition through the Mint tool chooser.")
    _serial += 1
    message = {"jsonrpc": "2.0", "id": _serial, "method": method, "params": params}
    line = json.dumps(message, ensure_ascii=False, allow_nan=False).encode() + b"\n"
    if len(line) > 4096:
        raise ValueError("Message exceeds 4096 bytes.")
    _writer.write(line)
    _writer.flush()
    line = _reader.readline(4097)
    if len(line) > 4096 or not line.endswith(b"\n"):
        raise EOFError("Mint run closed.")
    reply = json.loads(line.decode("utf-8"))
    if reply.get("jsonrpc") != "2.0" or reply.get("id") != _serial:
        raise ValueError("Unexpected reply.")
    return reply["result"]


def progress(percent: int) -> None:
    """Publish the latest percentage (integer 0 to 100)."""
    _call("run.progress", percent=percent)


def ask(question: str) -> bool:
    """Ask for a decision within this tool. This never changes permissions."""
    return _call("run.ask", question=question)


def _display(**data):
    if _display_version != 1:
        raise RuntimeError("This Mint host does not support tool displays.")
    _call("run.display", **data)


def table(columns: list[str], rows: list[list[str]]) -> None:
    """Replace the read-only table (1–4 columns, 1–10 rows)."""
    _display(columns=columns, rows=rows)


def trend(label: str, points: list[float]) -> None:
    """Replace one trend with 2–64 equally spaced numeric samples."""
    _display(label=label, points=points)


def log(line: str) -> None:
    """Append one printable line. The host keeps the last eight."""
    _display(line=line)


def result(text: str) -> None:
    """Submit one short, public, single-line result before exiting."""
    _call("run.result", text=text)


def _main():
    global _reader, _writer, run_id, _display_version
    # Hold the private reply pipe on a non-inheritable descriptor. Programs
    # started by the tool should see EOF instead of consuming an SDK reply.
    _reader = os.fdopen(os.dup(0), "rb")
    with open(os.devnull, "rb") as empty:
        os.dup2(empty.fileno(), 0)
    if os.name == "nt":
        import ctypes
        import msvcrt

        handle = ctypes.c_void_p(msvcrt.get_osfhandle(0))
        if not ctypes.windll.kernel32.SetStdHandle(-10, handle):  # STD_INPUT_HANDLE
            raise ctypes.WinError()
    _writer = sys.stdout.buffer
    sys.stdout = sys.stderr
    sys.stdin = None
    methods = ["run.progress", "run.ask", "run.result"]
    grant = _call("run.hello", version=1, capabilities=methods)
    if grant["version"] != 1 or grant["capabilities"] != methods:
        raise ValueError("Unsupported host.")
    _display_version = grant.get("display_version")
    run_id = grant["run_id"]
    sys.argv = sys.argv[1:]
    path = Path(sys.argv[0])
    with path.open("rb") as stream:
        source = stream.read(1024 * 1024 + 1)
    if len(source) > 1024 * 1024 or hashlib.sha256(source).hexdigest() != grant["sha256"]:
        raise ValueError("Script changed.")
    # Compile the exact bytes verified above. Never add the project to sys.path.
    sys.modules["mint_run"] = sys.modules[__name__]
    exec(compile(source, str(path), "exec", dont_inherit=True),
         {"__name__": "__main__", "__file__": str(path), "__package__": None})


if __name__ == "__main__":
    _main()
