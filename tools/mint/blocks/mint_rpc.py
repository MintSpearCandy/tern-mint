"""Private, per-invocation JSON-RPC server for reviewed Mint tools."""

from __future__ import annotations

import hashlib
import json
import re
import secrets
import sys
import threading
import time
import unicodedata
from dataclasses import dataclass
from enum import Enum
from pathlib import Path

import mint_display
from mint_job import Job
from mint_text import language, tr

METHODS = ["run.progress", "run.ask", "run.result"]
FRAME = 4096
MESSAGES = 128
QUESTIONS = 4
QUESTION_METHODS = ("run.ask", "run.choose", "run.form", "run.view")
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


def _label(label, seen):
    name = _text(label, 16)
    canonical = " ".join(unicodedata.normalize("NFKC", name).casefold().split())
    if (name != name.strip() or not any(c.isalnum() for c in name)
            or canonical in seen):
        raise ValueError
    seen.add(canonical)
    return name


def _choice(question, labels):
    if not isinstance(labels, list) or not 2 <= len(labels) <= 6:
        raise ValueError
    seen = set()
    for label in labels:
        _label(label, seen)
    return Choice(_text(question, 160), tuple(labels))


@dataclass(frozen=True)
class Field:
    key: str
    label: str
    choices: tuple[str, ...]
    initial: int


@dataclass(frozen=True)
class Form:
    title: str
    fields: tuple[Field, ...]
    picks: tuple[int, ...]

    @property
    def dirty(self):
        return any(pick != field.initial for field, pick in zip(self.fields, self.picks))

    def values(self):
        return {field.key: field.choices[pick] for field, pick in zip(self.fields, self.picks)}


class Submit(Enum):
    APPLY = "apply"
    FINISH = "finish"


@dataclass(frozen=True)
class Node:
    kind: str
    key: str
    text: str = ""
    children: tuple["Node", ...] = ()


@dataclass(frozen=True)
class View:
    nodes: tuple[Node, ...]
    buttons: tuple[str, ...]

    def bind(self, identities):
        # Reordering or temporarily hiding a node is fine. Reassigning a
        # key to another parent or widget during a run is not.
        for row in self.nodes:
            for node in (row, *row.children):
                identity = (node.kind, None if node is row else row.key)
                if identities.setdefault(node.key, identity) != identity:
                    raise ValueError


def _view(nodes):
    keys, buttons = set(), []

    def parse(item, top=False):
        if not isinstance(item, dict) or len(keys) >= 20:
            raise ValueError
        key = _text(item.get("key"), 24)
        if not re.fullmatch("[a-z][a-z0-9_]*", key) or key in keys:
            raise ValueError
        keys.add(key)
        kind = item.get("kind")
        if top and kind == "row" and set(item) == {"kind", "key", "children"}:
            children = item["children"]
            if not isinstance(children, list) or not 1 <= len(children) <= 3:
                raise ValueError
            return Node(kind, key, children=tuple(parse(child) for child in children))
        if set(item) != {"kind", "key", "text"}:
            raise ValueError
        if kind == "text":
            return Node(kind, key, _text(item["text"], 96))
        if kind == "button" and len(buttons) < 6:
            buttons.append(key)
            return Node(kind, key, _label(item["text"], set()))
        raise ValueError

    if not isinstance(nodes, list) or not 1 <= len(nodes) <= 8:
        raise ValueError
    rows = tuple(parse(item, True) for item in nodes)
    return View(rows, tuple(buttons))


def _form(title, fields):
    if not isinstance(fields, list) or not 1 <= len(fields) <= 3:
        raise ValueError
    parsed, ids, labels = [], set(), set()
    for entry in fields:
        if not isinstance(entry, dict) or set(entry) != {"id", "label", "choices", "value"}:
            raise ValueError
        key = _text(entry["id"], 24)
        if not re.fullmatch("[a-z][a-z0-9_]*", key) or key in ids:
            raise ValueError
        ids.add(key)
        label = _label(entry["label"], labels)
        options = _choice(label, entry["choices"]).labels
        if len(options) > 4:
            raise ValueError
        parsed.append(Field(key, label, options, options.index(entry["value"])))
    return Form(_text(title, 80), tuple(parsed), tuple(f.initial for f in parsed))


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
    elif method == "run.form" and set(params) == {"title", "fields"}:
        return method, _form(params["title"], params["fields"])
    elif method == "run.view" and set(params) == {"nodes"}:
        return method, _view(params["nodes"])
    elif method == "run.result" and set(params) == {"text"}:
        return method, _text(params["text"], 512)
    raise ValueError


@dataclass(frozen=True)
class State:
    progress: int | None
    prompt: tuple[str, str | Choice | Form | View] | None
    result: str | None
    stopped: str | None
    code: int | None
    display: mint_display.Output = mint_display.Output()
    view: View | None = None


class Invocation:
    """One reader, one outstanding question, one coalesced progress slot.

    The watchdog is independent of Surface refresh and blocking pipe IO. The
    UI never waits on a child, nor does the reader perform any rendering.
    """

    def __init__(self, argv, directory, run_id, digest, *, bootstrap=None):
        self._bootstrap = bootstrap
        self._grant = {
            "display_version": 1, "choose_version": 1, "form_version": 1, "view_version": 1,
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
        self._questions_closed = False
        self._identities = {}
        self._view = None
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
            # A question pauses the writer. Show the data behind that
            # decision in the same frame, even within the sampling interval.
            data = self._display.read(now, final=self._code == 0 or self._prompt is not None)
            return State(self._progress, self._prompt, self._result, self._stopped, self._code,
                         data, self._view)

    def progress_report(self):
        """Terminal snapshot only. A stop can precede the direct child's wait."""
        with self._changed:
            delay = "-" if self._peak_wait is None else int(self._peak_wait * 1000)
            pending = int(self._pending_since is not None)
            return f"{self._writes}.{self._overwritten}.{pending}.{delay}.{int(self._done.is_set())}"

    def _current(self, key):
        # The caller holds the condition. Editing cannot extend a deadline
        # or re-open a question after a submission, cancellation or exit.
        if (self._prompt and self._prompt[0] == key and not self._stopped
                and self._code is None and time.monotonic() < self._deadline):
            return self._prompt[1]
        return None

    def pick(self, key, row, index):
        with self._changed:
            form = self._current(key)
            if (not isinstance(form, Form) or type(row) is not int or type(index) is not int
                    or not 0 <= row < len(form.fields)
                    or not 0 <= index < len(form.fields[row].choices)):
                return
            picks = form.picks[:row] + (index,) + form.picks[row + 1:]
            self._prompt = key, Form(form.title, form.fields, picks)

    def answer(self, key, value):
        with self._changed:
            prompt = self._current(key)
            if prompt is None:
                return
            if isinstance(prompt, View):
                if value is Submit.FINISH:
                    self._questions_closed = True
                    value = {"event": "finish"}
                elif type(value) is int and 0 <= value < len(prompt.buttons):
                    value = {"event": "click", "key": prompt.buttons[value]}
                else:
                    return
            elif isinstance(prompt, Form):
                if value is Submit.APPLY:
                    value = {"event": "apply", "values": prompt.values()}
                elif value is Submit.FINISH:
                    self._questions_closed = True
                    value = {"event": "finish"}
                else:
                    return
            elif isinstance(prompt, Choice):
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
            self._view = None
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
            elif method in QUESTION_METHODS:
                if self._questions_closed:
                    raise ValueError
                # Keep the previous tree (but no valid click) across the
                # interval between answering and receiving the next view.
                if isinstance(value, View):
                    value.bind(self._identities)
                self._view = value if isinstance(value, View) else None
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
                if method in QUESTION_METHODS:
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
