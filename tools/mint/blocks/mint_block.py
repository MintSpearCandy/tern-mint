"""Open one explicitly selected local tool in a Tern program pane."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import secrets
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from contextlib import contextmanager
from itertools import groupby
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mint_text import LANGUAGES, failure, language, tr

# Use the same SDK revision as this checkout without installing an environment.
sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "sdk/python/src"))
import tern_sdk
from tern_sdk import ui

LIMIT = 8192


@contextmanager
def console_utf8():
    """ConPTY receives UTF-8 bytes from the SDK. Restore the original output code page."""
    if sys.platform != "win32" or not (os.isatty(0) and os.isatty(1)):
        yield
        return
    import ctypes

    win = ctypes.WinDLL("kernel32", use_last_error=True)
    original = win.GetConsoleOutputCP()
    if not original or not win.SetConsoleOutputCP(65001):
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
    finally:
        win.SetConsoleOutputCP(original)


def unique(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(tr("Duplicate field {key}", key=key))
        result[key] = value
    return result


def text(value):
    if not isinstance(value, str) or not value.strip() or len(value) > 256 or not value.isprintable():
        raise ValueError(tr("Expected 1 to 256 printable characters"))
    return value


def entries(value, limit, minimum=1):
    if not isinstance(value, list) or not minimum <= len(value) <= limit:
        raise ValueError(tr("Expected a list of {minimum} to {limit} entries", minimum=minimum, limit=limit))
    return value


def keys(obj, expected, optional=()):
    if not isinstance(obj, dict) or set(obj).difference(optional) != set(expected):
        raise ValueError(tr("Expected fields {fields}", fields=", ".join(expected)))


def definition_keys(spec):
    keys(spec, ("version", "title", "fields", "actions"), ("layout", "density"))
    if spec.get("layout", "stack") not in ("stack", "pairs") or (
            spec.get("density", "regular") not in ("regular", "compact")):
        raise ValueError(tr("Choose stack or pairs and regular or compact spacing."))


def program(action, directory):
    if "python" in action:
        keys(action, ("label", "python", "args"))
        name = Path(text(action["python"]))
        path = (directory / name).resolve(strict=True)
        if name.anchor or not path.is_relative_to(directory) or not path.is_file() or path.suffix != ".py":
            raise ValueError(tr("Choose a local Python file under the definition directory"))
        return [sys.executable, "-I", "-B", "-X", "utf8", str(path)]
    keys(action, ("label", "command", "args"))
    name = text(action["command"])
    if not re.fullmatch(r"[\w.-]+", name):
        raise ValueError(tr("Choose a fixed program name on PATH"))
    # Pin the resolved executable shown in the preview. Never launch .cmd or .bat.
    found = shutil.which(name)
    if not found or (os.name == "nt" and Path(found).suffix.lower() != ".exe"):
        raise ValueError(tr("Executable unavailable · {name}", name=name))
    return [str(Path(found).resolve(strict=True))]


def script_digest(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").digest()


class Panel:
    resolve = staticmethod(program)

    def __init__(self, path: Path, scope: str, allow_run: bool):
        self.path = path.resolve(strict=True)
        self.scope = scope
        self.allow_run = allow_run
        with self.path.open("rb") as source:
            data = source.read(65537)
        if len(data) > 65536:
            raise ValueError(tr("Definition exceeds 64 KiB"))
        spec = json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique)
        definition_keys(spec)
        if type(spec["version"]) is not int or spec["version"] != 1:
            raise ValueError(tr("Unsupported tool version"))
        self.title = text(spec["title"])
        self.pairs = spec.get("layout") == "pairs"
        self.compact = spec.get("density") == "compact"
        self.review_token = secrets.token_hex(6)
        self.fields = entries(spec["fields"], 6, 0)
        self.values = {}
        for field in self.fields:
            keys(field, ("id", "label", "choices"), ("group",))
            if field.get("group", "") != "" and len(text(field["group"])) > 48:
                raise ValueError(tr("Group names can have up to 48 characters."))
            name = text(field["id"])
            text(field["label"])
            if not re.fullmatch("[a-z][a-z0-9_]*", name) or name in self.values:
                raise ValueError(tr("Invalid or duplicate identifier {name}", name=name))
            choices = [text(v) for v in entries(field["choices"], 12)]
            if len(set(choices)) != len(choices):
                raise ValueError(tr("Duplicate choices for {name}", name=name))
            self.values[name] = choices[0]
        self.actions = []
        self.scripts = {}
        for action in entries(spec["actions"], 6):
            prefix = self.resolve(action, self.path.parent)
            if "python" in action or "luau" in action:
                self.scripts[len(self.actions)] = script_digest(prefix[-1])
            args = [text(v) for v in entries(action["args"], 32, 0)]
            for arg in args:
                if arg.startswith("$form.") and arg[6:] not in self.values:
                    raise ValueError(tr("Unknown parameter {arg}", arg=arg))
            self.actions.append((text(action["label"]), prefix, args))
        self.index = 0
        self.controls = {f"pick-{i}-{j}" for i, field in enumerate(self.fields)
                         for j in range(len(field["choices"]))}
        self.controls.update(f"action-{i}" for i in range(len(self.actions)))
        self.status = ""
        self.output = ""
        self.process = None

    def argv(self):
        _, prefix, args = self.actions[self.index]
        return prefix + [self.values[a[6:]] if a.startswith("$form.") else a for a in args]

    @staticmethod
    def command_line(args):
        return subprocess.list2cmdline(args) if os.name == "nt" else shlex.join(args)

    def preview(self):
        return self.command_line(self.argv())

    def dispatch(self, event):
        if self.process:
            if event == "cancel":
                self.finish("Cancelled")
            return
        if event == "run":
            if self.allow_run:
                self._start()
            return
        for i, field in enumerate(self.fields):
            for j, value in enumerate(field["choices"]):
                if event == f"pick-{i}-{j}":
                    self.values[field["id"]] = value
                    self.status = self.output = ""
                    return
        for i in range(len(self.actions)):
            if event == f"action-{i}":
                self.index = i
                self.status = self.output = ""
                return

    def _start(self):
        # Separate child output from the PTY. Only the SDK may write Surface frames.
        self.output = ""
        self.sink = None
        try:
            if self.index in self.scripts:
                path = self.actions[self.index][1][-1]
                with Path(path).open("rb") as source:
                    if source.readline(64).removeprefix(b"\xef\xbb\xbf").startswith(b"# mint-tool:"):
                        self.status = tr("Open interactive scripts through the Mint tool chooser.")
                        return
                if script_digest(path) != self.scripts[self.index]:
                    self.status = tr("Script changed. Review the file and reopen the tool.")
                    return
            self.sink = tempfile.TemporaryFile()
            self.process = subprocess.Popen(
                self.argv(), cwd=self.path.parent, stdin=subprocess.DEVNULL,
                stdout=self.sink, stderr=subprocess.STDOUT, shell=False,
                creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0,
            )
        except OSError as error:
            if self.sink:
                self.sink.close()
            self.status = tr("Could not start · {reason}", reason=failure(error))
            return
        self.status = tr("Running")
        self.deadline = time.monotonic() + 15

    def poll(self):
        if not self.process:
            return False
        if self.process.poll() is not None:
            self.finish()
        elif time.monotonic() >= self.deadline:
            self.finish("Timed out")
        else:
            return False
        return True

    def finish(self, stop=None):
        if not self.process:
            return
        if self.process.poll() is not None:
            stop = None
        if stop:
            self.process.kill()
        code = self.process.wait()
        self.process = None
        self.status = tr(stop) if stop else (tr("Completed") if code == 0 else tr("Exited with code {code}", code=code))
        with self.sink as sink:
            sink.seek(0)
            data = sink.read(LIMIT + 1)
        result = data[:LIMIT].decode("utf-8", "replace")
        self.output = "".join(c for c in result if c.isprintable() or c in "\n\t").strip()
        if len(data) > LIMIT:
            self.output += "\n" + tr("[Output clipped]")
        return code, stop

    def action(self, event):
        if event == "close":
            return event
        if self.process and event != "cancel":
            return "disabled"
        return f"{event}-{self.review_token}"

    def on_action(self, event):
        if self.process:
            if event == self.action("cancel"):
                self.dispatch("cancel")
            return
        if event == self.action("run"):
            self.review_token = secrets.token_hex(6)
            self.dispatch("run")
            return
        # Only a control from the last idle form of this instance may edit.
        control, _, stamp = event.rpartition("-")
        if stamp != self.review_token or control not in self.controls:
            return
        self.review_token = secrets.token_hex(6)
        self.dispatch(control)
        return control

    def on_key(self, key):
        """Optionally handle a key and return a surface node to reveal."""
        return None

    def form(self, button, busy):
        gap = "xs" if self.compact else "sm"
        fields = groupby(enumerate(self.fields), lambda item: item[1].get("group", ""))
        for index, (group, members) in enumerate(fields):
            if group:
                title = ui.span(group, "muted" if self.compact else "title")
                yield ui.text([title], key=f"group-{index}", role="mint.group")
            rows = []
            for i, field in members:
                options = [
                    button(v, f"pick-{i}-{j}", on=v == self.values[field["id"]], disabled=busy)
                    for j, v in enumerate(field["choices"])
                ]
                size = dict(grow=1, basis=0.46, min={"w": "24ch"}) if self.pairs else {}
                rows.append(ui.field(ui.row(*options, wrap=True, gap=gap, key="values"),
                                     label=field["label"], key=f"field-{i}", **size))
            if self.pairs:
                yield ui.row(*rows, key=f"pair-{index}", gap="sm" if self.compact else "md",
                             align="start", wrap=True, role="mint.pairs")
            else:
                yield from rows

    def activity(self):
        if self.status:
            yield ui.text(self.status, key="status", role="mint.status")
        if self.output:
            yield ui.code(self.output, wrap=True, key="output")

    def review(self):
        yield ui.text([ui.span(str(self.path.parent), "muted")], key="source")
        yield ui.code(self.preview(), wrap=True, key="preview")

    def view(self):
        busy = self.process is not None
        main = [
            ui.text([ui.span(f"{tr(self.scope)} · {self.path.name}", "title")], key="title"),
            *self.activity(),
        ]

        def button(label, event, **props):
            return ui.button(label, key=event, role="mint." + event, actions={"click": self.action(event)}, **props)

        main.extend(self.form(button, busy))
        options = [
            button(label, f"action-{i}", on=i == self.index, disabled=busy)
            for i, (label, _, _) in enumerate(self.actions)
        ]
        main.append(ui.field(ui.row(*options, wrap=True, gap="xs" if self.compact else "sm",
                                    key="choices"), label=tr("Action"), key="actions"))
        main.extend(self.review())
        if not self.allow_run:
            main.insert(1, ui.text(tr("Read-only. Review the files and enable Run in a new tool block to continue."), key="notice"))
        primary = button(tr("Cancel"), "cancel", title=tr("Stop this process. Earlier changes may remain.")) if busy else button(
            tr("Run"), "run", variant="primary", disabled=not self.allow_run
        )
        return {"main": main, "dock": [ui.row(primary, button(tr("Close"), "close"), gap="sm", key="controls")]}


def show(panel):
    session = tern_sdk.connect(app="mint-tools")
    if session is None:
        print(f"{tr(panel.scope)} · {panel.path}\n{tr('Preview only')}\n{panel.preview()}")
        return
    with session, session.open("tool", mode="screen", title=panel.title, font="sans", keep=False) as surface:
        surface.render(panel.view())
        try:
            while not surface.closed:
                item = session.poll(0.1 if panel.process else None)
                if surface.closed or (item is None and not panel.process):
                    break
                if isinstance(item, tern_sdk.Key) and item.name in ("q", "escape"):
                    break
                changed = False
                reveal = None
                if isinstance(item, tern_sdk.Key) and not surface.blocked:
                    reveal = panel.on_key(item)
                    changed = reveal is not None
                if isinstance(item, tern_sdk.ActionEvent) and item.sf == surface.id:
                    if item.act == "close":
                        break
                    panel.on_action(item.act)
                    changed = True
                if panel.poll() or changed:
                    surface.render(panel.view())
                    if reveal:
                        surface.reveal(reveal)
        finally:
            panel.finish("Cancelled")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--global", dest="personal", type=Path)
    source.add_argument("--project", type=Path)
    parser.add_argument("--allow-run", action="store_true", help="enable Run for trusted local files")
    parser.add_argument("--ui-language", choices=LANGUAGES, default="en")
    options = parser.parse_args()
    language.set(options.ui_language)
    try:
        panel = Panel(options.project or options.personal, "Project" if options.project else "Global", options.allow_run)
    except (OSError, ValueError, RecursionError) as error:
        message = "".join(c if c.isprintable() else " " for c in failure(error))[:512]
        parser.exit(2, message + "\n")
    with console_utf8():
        show(panel)


if __name__ == "__main__":
    main()
