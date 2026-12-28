"""Read live Mint RX from an explicit local block. No retries or automatic logs.

Pass the full path to the trusted matching tern.exe. The process inherits
the profile of the calling shell (including TERN_DAEMON_SOCKET). Keep this
iterator in a with block so a short-lived consumer releases its subscription.
"""
from __future__ import annotations

from base64 import b64decode
from collections.abc import Iterator
from contextlib import contextmanager
from dataclasses import dataclass, field
import json
from pathlib import Path
import subprocess


@dataclass(frozen=True)
class Event:
    event: str
    pane: int
    pid: int
    generation: str
    seq: int
    start: int
    end: int
    us: int
    lane: str | None
    data: bytes = field(repr=False)
    next_seq: int


def _events(proc: subprocess.Popen, pane: int) -> Iterator[Event]:
    identity = None
    offset = seq = None
    for line in proc.stdout:
        item = json.loads(line)
        kind = item["event"]
        source = (item["pane"], item["pid"], item["generation"])
        if identity is None and kind == "start":
            identity = source
            seq, offset = item["seq"], item["from"]
        elif kind not in ("data", "gap", "end"):
            raise RuntimeError("Unexpected raw stream event")
        if source != identity or source[0] != pane or seq != item["seq"] or offset != item["from"]:
            raise RuntimeError("Raw stream identity or cursor changed unexpectedly")
        data = b64decode(item.get("base64", ""), validate=True)
        end = item["to"]
        next_seq = item["next_seq"] if kind == "gap" else seq + int(kind == "data")
        if kind == "gap":
            if next_seq <= seq or end <= offset:
                raise RuntimeError("Invalid raw stream gap")
        elif end - offset != len(data):
            raise RuntimeError("Invalid raw stream size")
        yield Event(kind, *source, seq, offset, end, item["us"], item.get("lane"), data, next_seq)
        seq, offset = next_seq, end
        if kind == "end":
            if proc.wait(timeout=3):
                raise RuntimeError("Raw reader failed on exit")
            return
    raise RuntimeError("RX unavailable or interrupted. The final offset is unknown.")


@contextmanager
def subscribe(executable: str | Path, pane: int) -> Iterator[Iterator[Event]]:
    """Yield start, data, gap and end events for exactly one online instance."""
    exe = Path(executable)
    if not exe.is_absolute() or type(pane) is not int or pane <= 0:
        raise ValueError("An absolute executable path and a positive block ID are required")
    with subprocess.Popen([str(exe), "observe", str(pane), "--raw", "--json"],
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE) as proc:
        try:
            yield _events(proc, pane)
        finally:
            if proc.poll() is None:
                proc.terminate()
