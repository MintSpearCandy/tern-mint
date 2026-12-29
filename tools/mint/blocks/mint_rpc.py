"""Private, per-invocation JSON-RPC server for reviewed Mint tools."""

from __future__ import annotations

import hashlib
import json
import secrets
import sys
import threading
import time
import unicodedata
from dataclasses import dataclass
from pathlib import Path

import mint_display
from mint_job import Job
from mint_text import language, tr

METHODS = ["run.progress", "run.ask", "run.result"]
FRAME = 4096
MESSAGES = 128
QUESTIONS = 4
HELLO_TIMEOUT = 5
TIMEOUT = 60


def interactive(path, expected):
    with Path(path).open("rb") as stream:
        data = stream.read(1024 * 1024 + 1)
    if len(data) > 1024 * 1024 or hashlib.sha256(data).digest() != expected:
        raise ValueError(tr("Changed tool source."))
    marker = data.removeprefix(b"\xef\xbb\xbf").partition(b"\n")[0].rstrip(b"\r")
    if marker.startswith(b"# mint-tool:") and marker != b"# mint-tool: rpc-v1":
        raise ValueError(tr("Unsupported Mint tool protocol."))
    return marker == b"# mint-tool: rpc-v1"


def command(script, args):
    return [sys.executable, "-I", "-S", "-B", "-X", "utf8",
            str(Path(__file__).with_name("mint_run.py")), script, *args]


def _unique(items):
    record = dict(items)
    if len(record) != len(items):
        raise ValueError
    return record


def _text(value, size):
    if not isinstance(value, str) or not value.strip() or not value.isprintable() or len(value) > size:
        raise ValueError
    return value


@dataclass(frozen=True)
class Choice:
    question: str
    labels: tuple[str, ...]


def _choice(question, labels):
    if not isinstance(labels, list) or not 2 <= len(labels) <= 6:
        raise ValueError
    seen = set()
    for label in labels:
        name = _text(label, 16)
        canonical = " ".join(unicodedata.normalize("NFKC", name).casefold().split())
        if (name != name.strip() or not any(c.isalnum() for c in name)
                or canonical in seen):
            raise ValueError
        seen.add(canonical)
    return Choice(_text(question, 160), tuple(labels))


def request(line, serial):
    if not line.endswith(b"\n") or len(line) > FRAME or serial > MESSAGES:
        raise ValueError
    message = json.loads(line.decode("utf-8"), object_pairs_hook=_unique)
    if (not isinstance(message, dict) or set(message) != {"jsonrpc", "method", "id", "params"}
            or message["jsonrpc"] != "2.0" or type(message["id"]) is not int
            or message["id"] != serial or not isinstance(message["params"], dict)):
        raise ValueError
    method, params = message["method"], message["params"]
    if serial == 1:
        if (method != "run.hello" or type(params.get("version")) is not int
                or params != {"version": 1, "capabilities": METHODS}):
            raise ValueError
        return method, None
    if method == "run.display":
        return method, mint_display.parse(params)
    if method == "run.progress" and set(params) == {"percent"}:
        n = params["percent"]
        if type(n) is int and 0 <= n <= 100:
            return method, n
    elif method == "run.ask" and set(params) == {"question"}:
        return method, _text(params["question"], 160)
    elif method == "run.choose" and set(params) == {"question", "labels"}:
        return method, _choice(params["question"], params["labels"])
    elif method == "run.result" and set(params) == {"text"}:
        return method, _text(params["text"], 512)
    raise ValueError


@dataclass(frozen=True)
class State:
    progress: int | None
    prompt: tuple[str, str | Choice] | None
    result: str | None
    stopped: str | None
    code: int | None
    display: mint_display.Output = mint_display.Output()


class Invocation:
    """One reader, one outstanding question, one coalesced progress slot.

    The watchdog is independent of Surface refresh and blocking pipe IO. The
    UI never waits on a child, nor does the reader perform any rendering.
    """

    def __init__(self, argv, directory, run_id, digest, *, bootstrap=None):
        self._bootstrap = bootstrap
        self._grant = {
            "display_version": 1, "choose_version": 1,
            "version": 1, "run_id": run_id, "sha256": digest.hex(),
            "capabilities": METHODS, "max_frame": FRAME, "max_messages": MESSAGES,
            "max_questions": QUESTIONS, "timeout_seconds": TIMEOUT, "concurrency": 1,
        }
        if bootstrap is None:  # UI language is for the Python SDK only.
            self._grant["ui_language"] = language.get()
        self._display = mint_display.Stream()
        self._changed = threading.Condition()
        self._done = threading.Event()
        started = time.monotonic()
        self._handshake = started + HELLO_TIMEOUT
        self._deadline = started + TIMEOUT
        self._progress = self._prompt = self._answer = self._result = None
        self._stopped = self._code = None
        self._connected = False
        # Only run.progress uses this single slot. Keep counts, not samples.
        self._writes = self._overwritten = 0
        self._pending_since = self._peak_wait = None
        self._job = Job(argv, directory)
        try:
            threading.Thread(target=self._watch, daemon=True).start()
            threading.Thread(target=self._serve, daemon=True).start()
        except RuntimeError:
            self._done.set()
            self._job.close()
            with self._job.child:
                pass
            raise

    def snapshot(self):
        with self._changed:
            now = time.monotonic()
            if self._pending_since is not None and self._code is None and not self._stopped:
                self._peak_wait = max(self._peak_wait or 0, now - self._pending_since)
                self._pending_since = None
            data = self._display.read(now, final=self._code == 0)
            return State(self._progress, self._prompt, self._result, self._stopped, self._code, data)

    def progress_report(self):
        """Terminal snapshot only. A stop can precede the direct child's wait."""
        with self._changed:
            delay = "-" if self._peak_wait is None else int(self._peak_wait * 1000)
            pending = int(self._pending_since is not None)
            return f"{self._writes}.{self._overwritten}.{pending}.{delay}.{int(self._done.is_set())}"

    def answer(self, key, value):
        with self._changed:
            if (not self._prompt or self._prompt[0] != key or self._stopped
                    or time.monotonic() >= self._deadline):
                return
            prompt = self._prompt[1]
            if isinstance(prompt, Choice):
                # Never accept an event-supplied label or treat a bool as an index.
                if type(value) is not int or not 0 <= value < len(prompt.labels):
                    return
                value = prompt.labels[value]
            elif type(value) is not bool:
                return
            self._answer = value
            self._prompt = None
            self._changed.notify_all()

    def revoke(self, reason="Cancelled"):
        with self._changed:
            if self._code is not None or self._stopped:
                return
            self._display = mint_display.Stream()
            self._stopped = reason
            self._prompt = self._answer = self._result = None
            self._changed.notify_all()
        self._job.close()

    def _watch(self):
        while not self._done.wait(0.05):
            now = time.monotonic()
            if now >= self._deadline or (not self._connected and now >= self._handshake):
                self.revoke("Timed out")
                return
            if self._job.child.poll() is not None:
                # Descendants may still hold the pipe open after the script exits.
                self._job.close()
                with self._changed:
                    self._changed.notify_all()
                return

    def _handle(self, method, value):
        with self._changed:
            now = time.monotonic()
            if now >= self._deadline or (not self._connected and now >= self._handshake):
                raise TimeoutError
            if self._stopped or self._result is not None:
                raise ValueError
            if method == "run.hello":
                self._connected = True
                return self._grant
            if method == "run.display":
                self._display.latest = self._display.latest.update(*value)
            elif method == "run.progress":
                self._writes += 1
                if self._pending_since is not None:
                    self._overwritten += 1
                self._pending_since = now
                self._progress = value
            elif method in ("run.ask", "run.choose"):
                self._prompt = secrets.token_hex(12), value
                while self._answer is None:
                    if self._stopped or self._job.child.poll() is not None:
                        raise ValueError
                    self._changed.wait()
                if time.monotonic() >= self._deadline:
                    raise TimeoutError
                answer, self._answer = self._answer, None
                return answer
            else:
                self._result = value
            return True

    def _serve(self):
        child = self._job.child
        serial = questions = 0
        try:
            # Only the bundled Luau VM accepts a reviewed source frame.
            # Keep bootstrap IO off the UI and inside the same watchdog.
            if self._bootstrap is not None:
                child.stdin.write(self._bootstrap)
                child.stdin.flush()
                self._bootstrap = None
            while line := child.stdout.readline(FRAME + 1):
                serial += 1
                method, value = request(line, serial)
                if method in ("run.ask", "run.choose"):
                    questions += 1
                    if questions > QUESTIONS:
                        raise ValueError
                result = self._handle(method, value)
                reply = {"jsonrpc": "2.0", "id": serial, "result": result}
                child.stdin.write(json.dumps(reply).encode() + b"\n")
                child.stdin.flush()
            code = child.wait()
            if time.monotonic() >= self._deadline:
                raise TimeoutError
            if not self._connected or (code == 0 and self._result is None):
                raise ValueError
        except TimeoutError:
            self.revoke("Timed out")
        except (OSError, ValueError, RecursionError):
            self.revoke("Protocol error")
        finally:
            self._job.close()
            child.stdout.close()
            try:
                child.stdin.close()
            except OSError:
                pass
            code = child.wait()
            with self._changed:
                self._code = code
                self._done.set()
