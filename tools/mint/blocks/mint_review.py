"""Review a single tool without importing any legacy list or launch code."""

from __future__ import annotations

import hashlib
import json
import os
import secrets
import stat
from pathlib import Path

import mint_rpc
from mint_text import failure, tr
from mint_block import Panel, definition_keys, entries, keys, text, ui, unique


def local_file(path, limit):
    for item in (*reversed(path.parents), path):
        meta = item.lstat()
        if stat.S_ISLNK(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(tr("Links are not allowed for tool folders, definitions or scripts."))
    if not stat.S_ISREG(meta.st_mode) or meta.st_size > limit:
        raise ValueError(tr("Expected a local file of at most {size} KiB · {path}", size=limit // 1024, path=path))


def program_stamp(program):
    meta = Path(program).stat()
    return program, meta.st_ino, meta.st_size, meta.st_mtime_ns


class ReviewedPanel(Panel):
    """Reuse the shipped renderer and action runner, including its Run gate."""

    def resolve(self, action, directory):
        if "luau" not in action:
            return super().resolve(action, directory)
        keys(action, ("label", "luau", "args"))
        name = Path(text(action["luau"]))
        if name.anchor or ".." in name.parts or ":" in str(name) or name.suffix != ".luau":
            raise ValueError(tr("Choose a relative .luau script within the tool directory."))
        path = directory / name
        local_file(path, 65536)
        with path.open("rb") as stream:
            data = stream.read(65537)
        if len(data) > 65536:
            raise ValueError(tr("Luau script exceeds 64 KiB."))
        # Resolve only within the host kit. No project, PATH or cwd fallback.
        target = Path(__file__).resolve().parents[1] / "luau" / "target"
        exe = "mint-luau.exe" if os.name == "nt" else "mint-luau"
        helper = target / "release" / exe
        if not helper.exists():
            helper = target / "debug" / exe
        local_file(helper, 256 * 1024 * 1024)
        self.luau[len(self.actions)] = data
        return [str(helper), "--tool", str(path)]

    def __init__(self, path, scope, allow_run=False):
        self.luau = {}
        # Check relative scripts before Panel resolves paths and hashes their contents.
        local_file(path, 65536)
        raw = path.read_bytes()
        spec = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=unique)
        definition_keys(spec)
        for action in entries(spec["actions"], 6):
            if not isinstance(action, dict):
                raise ValueError(tr("Each action must be a JSON object."))
            if "python" in action:
                name = Path(text(action["python"]))
                if name.anchor or ".." in name.parts or ":" in str(name) or name.suffix != ".py":
                    raise ValueError(tr("Python scripts must be in the tool directory."))
                local_file(path.parent / name, 1024 * 1024)
        super().__init__(path, scope, allow_run)
        if any(hashlib.sha256(data).digest() != self.scripts[i] for i, data in self.luau.items()):
            raise ValueError(tr("Changed tool source."))
        if path.read_bytes() != raw:
            raise ValueError(tr("Tool definition changed while reading."))
        # The native chooser reads only local data, never resolves programs.
        # Bind this instance to the same definition and ordered script bytes.
        sources = hashlib.sha256(hashlib.sha256(raw).digest())
        for digest in self.scripts.values():
            sources.update(digest)
        self.source_stamp = sources.hexdigest()
        stamps = [program_stamp(prefix[0]) for _, prefix, _ in self.actions]
        snapshot = [str(self.path), hashlib.sha256(raw).hexdigest(), stamps,
                    [digest.hex() for digest in self.scripts.values()]]
        self.digest = hashlib.sha256(json.dumps(snapshot).encode()).hexdigest()
        self.interactive = {
            i for i, digest in self.scripts.items()
            if i in self.luau or mint_rpc.interactive(self.actions[i][1][-1], digest)
        }
        self.frame = None
        self.sequence = 0
        self.completed_display = None
        self.run_id = None
        self.receipt = self.progress_role = None
        self.view_focus = None
        self.result_label = None

    def preview(self):
        if self.index in self.luau:
            return "Luau · " + json.dumps(super().argv()[2:], ensure_ascii=False)
        return super().preview()

    def argv(self):
        argv = super().argv()
        if self.index in self.luau:
            return [*argv[:2], "rpc-v1"]
        if self.index in self.interactive:
            prefix = self.actions[self.index][1]
            return mint_rpc.command(prefix[-1], argv[len(prefix):])
        return argv

    def action(self, event):
        if event == "cancel":
            return f"cancel-{self.run_id}"
        return super().action(event)

    def on_action(self, event):
        # Compare the identity shown in the frame that supplied the click.
        # A delayed cancel must not stop the next invocation.
        if isinstance(self.process, mint_rpc.Invocation) and self.frame and self.frame.prompt:
            token, prompt = self.frame.prompt
            if isinstance(prompt, mint_rpc.View):
                for i in range(len(prompt.buttons)):
                    if event == f"view-{i}-{token}":
                        self.process.answer(token, i)
                        break
                if event == f"finish-{token}":
                    self.process.answer(token, mint_rpc.Submit.FINISH)
            elif isinstance(prompt, mint_rpc.Form):
                self.form_event(token, prompt, event)
            elif isinstance(prompt, mint_rpc.Choice):
                for i in range(len(prompt.labels)):
                    if event == f"choose-{i}-{token}":
                        self.process.answer(token, i)
                        break
            elif event in (f"yes-{token}", f"no-{token}"):
                self.process.answer(token, event == f"yes-{token}")
            # An answer can race the watchdog. Only poll may adopt a terminal
            # snapshot, or the next refresh will skip the final receipt.
            if event.startswith(("choose-", "yes-", "no-", "form-pick-", "apply-", "finish-", "view-")):
                self.poll()
                return
        if super().on_action(event):
            self.completed_display = None
            self.frame = None
            self.result_label = None

    def _report(self, state, code=0):
        kind = "l" if self.index in self.luau else "p" if self.index in self.scripts else "c"
        slot = self.index + 1
        # No labels, arguments, paths, errors or process output cross this boundary.
        self.receipt = (f"mint.r1.{self.source_stamp}.{self.sequence}.{self.run_id}."
                        f"{slot}.{kind}.{state}.{code}")
        self.result_label = f"A{slot}/{self.source_stamp[:8]} · #{self.run_id}"

    def permissions(self):
        if self.index in self.luau:
            return tr("Interactive Luau · {seconds} s · Sandbox blocks files, network, commands "
                      "and terminal access.", seconds=mint_rpc.TIMEOUT)
        if self.index in self.interactive:
            return tr("Interactive Python · {seconds} s · Runs as you without a sandbox. "
                      "Mint grants no terminal access. Trust the script before running.",
                      seconds=mint_rpc.TIMEOUT)
        return tr("Runs as you without a sandbox. Only run trusted programs.")

    def review(self):
        # The launch command and source must be visible again before any
        # rerun, regardless of how the last disclosure was left.
        if not self.process:
            yield from self.launch_details()

    def launch_details(self):
        yield ui.text([ui.span(tr("Source") + " · ", "muted"), ui.span(str(self.path))],
                      key="source", role="mint.source")
        yield ui.code(self.command_line(self.argv()), wrap=True, key="preview", role="mint.command")
        if self.index in self.luau:
            # The helper receives script bytes and arguments over a private
            # pipe. Its process command alone is not the complete review.
            yield ui.text(tr("Luau script and arguments"), key="script-title")
            yield ui.code(self.command_line(super().argv()[2:]), wrap=True,
                          key="script", role="mint.script")

    def activity(self):
        interactive = self.index in self.interactive
        permissions = ui.text(self.permissions(), key="scope",
                              role="mint.rpc" if interactive else "mint.permissions")
        if not self.process:
            yield permissions
        if not interactive:
            yield from super().activity()
        else:
            yield from self.interaction()
        if self.result_label:
            receipt = ui.text(self.result_label, key="reference", role="mint.reference")
            if self.process:
                yield ui.section(permissions, *self.launch_details(), receipt, head=tr("Run details"),
                                 key="running", collapsible=True, collapsed=True, role="mint.details")
            else:
                yield ui.section(receipt, head=tr("Run details"), key="receipt",
                                 collapsible=True, collapsed=True, role="mint.details")

    def on_key(self, key):
        if key.ctrl or key.meta or key.alt or not self.frame or not self.frame.prompt:
            return None
        token, prompt = self.frame.prompt
        if not isinstance(prompt, mint_rpc.View):
            return None
        index = self.focused_button(token)
        if key.name == "tab":
            count = len(prompt.buttons)
            if index is None:
                index = count if key.shift else 0
            else:
                index = (index + (-1 if key.shift else 1)) % (count + 1)
            self.view_focus = token, index
            if index == count:
                return "main.view-finish"
            item = prompt.buttons[index]
            parent = next((row.key + "." for row in prompt.nodes
                           if any(child.key == item for child in row.children)), "")
            return f"main.view-{self.run_id}.{parent}{item}"
        if key.name == "enter" and not key.shift and index is not None:
            # Enter alone (including a repeat from the previous prompt) has
            # no default action. A fresh Tab is required for each reply.
            self.view_focus = None
            self.on_action(f"finish-{token}" if index == len(prompt.buttons)
                           else f"view-{index}-{token}")
            return ""

    def focused_button(self, token):
        if self.view_focus and self.view_focus[0] == token:
            return self.view_focus[1]

    def inline_view(self, view):
        token = self.frame.prompt[0] if self.frame.prompt else None
        selected = self.focused_button(token)

        def render(node, context=""):
            if node.kind == "row":
                context = " ".join(c.text for c in node.children if c.kind == "text")
                return ui.row(*(render(child, context) for child in node.children), key=node.key,
                              align="center", justify="between", wrap=True, gap="xs")
            if node.kind == "text":
                return ui.text(node.text, key=node.key, wrap="char", role="mint.view-text")
            index = view.buttons.index(node.key)
            return ui.button(node.text, key=node.key, size="sm", on=index == selected,
                             aria=f"{node.text} · {context}" if context else None,
                             disabled=not token, role=f"mint.view-{index}",
                             actions={"click": f"view-{index}-{token}"} if token else None)

        yield ui.text([ui.span(tr("Tool view · Click to reply or use Tab and Enter."), "muted")],
                      wrap="word", key="view-label", role="mint.origin")
        yield ui.col(*(render(node) for node in view.nodes), key=f"view-{self.run_id}",
                     role="mint.view", gap="sm")
        yield ui.button(tr("Finish"), key="view-finish", role="mint.finish",
                        disabled=not token, on=selected == len(view.buttons),
                        actions={"click": f"finish-{token}"} if token else None)

    def form_event(self, token, prompt, event):
        # Only match events built for this exact question. Never parse
        # option labels, field IDs, or values out of an event.
        if event == f"apply-{token}":
            self.process.answer(token, mint_rpc.Submit.APPLY)
        elif event == f"finish-{token}":
            self.process.answer(token, mint_rpc.Submit.FINISH)
        else:
            for i, field in enumerate(prompt.fields):
                for j in range(len(field.choices)):
                    if event == f"form-pick-{i}-{j}-{token}":
                        self.process.pick(token, i, j)
                        return

    def form_view(self, token, prompt):
        yield ui.text([ui.span(prompt.title, "title")], key="question", role="mint.question")
        for i, field in enumerate(prompt.fields):
            buttons = [ui.button(label, on=j == prompt.picks[i], key=f"form-pick-{i}-{j}",
                                 role=f"mint.form-pick-{i}-{j}", actions={"click": f"form-pick-{i}-{j}-{token}"})
                       for j, label in enumerate(field.choices)]
            yield ui.field(ui.row(*buttons, key=f"values-{i}", wrap=True, gap="xs"),
                           label=field.label, role=f"mint.param-{i}", key=f"param-{token}-{i}")
        note = (tr("Unapplied changes. Finish discards them.") if prompt.dirty
                else tr("Apply sends these choices to the script."))
        yield ui.text([ui.span(note, "muted")], key="origin", role="mint.origin")
        yield ui.row(
            ui.button(tr("Apply"), variant="primary", key="apply", role="mint.apply",
                      actions={"click": f"apply-{token}"}),
            ui.button(tr("Finish"), key="finish", role="mint.finish",
                      actions={"click": f"finish-{token}"}),
            key=f"reply-{token}", gap="sm", wrap=True)

    def question_view(self, token, prompt):
        if isinstance(prompt, mint_rpc.Choice):
            note = tr("Choose once to reply to the script. This grants no Mint permissions.")
            question = prompt.question
            buttons = [ui.button(label, key=f"option-{i}", role=f"mint.option-{i}",
                                 actions={"click": f"choose-{i}-{token}"})
                       for i, label in enumerate(prompt.labels)]
        else:
            note = tr("Only this script sees your answer. It grants no Mint permissions.")
            question = prompt
            buttons = [
                ui.button(tr("No"), key="no", role="mint.no", actions={"click": f"no-{token}"}),
                ui.button(tr("Yes"), key="yes", role="mint.yes", actions={"click": f"yes-{token}"}),
            ]
        yield ui.text(note, key="origin", role="mint.origin")
        yield ui.code(question, wrap=True, key="question", role="mint.question")
        yield ui.row(*buttons, key=f"reply-{token}", gap="sm", wrap=True)

    def interaction(self):
        if self.status:
            yield ui.text(self.status, key="status", role="mint.status")
        if self.process:
            scope = (tr("Interactive Luau · Sandbox") if self.index in self.luau
                     else tr("Interactive Python · No sandbox"))
            yield ui.text(scope, key="scope", role="mint.rpc")
        if self.frame and self.frame.progress is not None:
            yield ui.progress(self.frame.progress / 100, key="progress", role="mint.progress")
        if self.frame and self.frame.view:
            yield from self.inline_view(self.frame.view)
        elif self.frame and self.frame.prompt:
            token, prompt = self.frame.prompt
            if isinstance(prompt, mint_rpc.Form):
                yield from self.form_view(token, prompt)
            else:
                yield from self.question_view(token, prompt)
        if self.output and self.output.startswith("mint-action:"):
            yield ui.text(tr("Review in Snippets. Nothing was sent to a terminal."),
                          key="result-origin")
            yield ui.section(
                ui.code(self.output.removeprefix("mint-action:"), wrap=True,
                        key="envelope", role="mint.envelope"),
                head=tr("Snippet suggestion"), collapsible=True, collapsed=True,
                key="output", role="mint.proposal")
        elif self.output:
            yield ui.text(tr("Tool result"), key="result-origin")
            yield ui.code(self.output, wrap=True, key="output", role="mint.result")
        display = self.frame.display if self.frame else self.completed_display
        if display:
            yield from display.nodes(ui)

    def view(self):
        tree = super().view()
        if self.receipt:
            # Keep the last typed receipt even while editing the next invocation.
            controls = tree["dock"][0]
            controls.props["role"] = self.receipt
            if self.progress_role:
                # An optional companion on the close-button group. Old observers
                # still read the unchanged receipt from the controls row.
                controls.children[1] = ui.row(controls.children[1], key="end", role=self.progress_role)
        return tree

    def verify(self, expected):
        if self.digest != expected:
            raise ValueError(tr("The definition, script or program changed. Reopen the tool and check the preview."))

    def recheck(self):
        ReviewedPanel(self.path, self.scope).verify(self.digest)

    def _start(self):
        self.completed_display = None
        self.frame = None
        self.progress_role = None
        self.sequence += 1
        self.run_id = secrets.token_hex(6)
        try:
            self.recheck()
        except (OSError, ValueError, RecursionError) as error:
            self.output = ""
            self.status = failure(error)
            self._report("denied")
            return
        if self.index in self.interactive:
            self.output = ""
            try:
                digest = self.scripts[self.index]
                options = {}
                if self.index in self.luau:
                    # Send the exact reviewed bytes, never a script path to reopen.
                    source = self.luau[self.index].decode("utf-8-sig")
                    message = dict(source=source, args=super().argv()[3:], sha256=digest.hex())
                    options["bootstrap"] = json.dumps(message, ensure_ascii=False).encode() + b"\n"
                argv = self.argv()
                directory = Path(argv[0]).parent if self.index in self.luau else self.path.parent
                self.process = mint_rpc.Invocation(argv, directory, self.run_id, digest, **options)
                self.status = (tr("Running · Interactive Luau") if self.index in self.luau
                               else tr("Running · Interactive Python"))
            except (OSError, UnicodeError) as error:
                self.status = tr("Could not start · {reason}", reason=failure(error))
            except (RuntimeError, ValueError):
                self.status = tr("Could not start the managed tool process.")
        else:
            super()._start()
        self._report("running" if self.process else "denied")

    def poll(self):
        if not isinstance(self.process, mint_rpc.Invocation):
            return super().poll()
        frame = self.process.snapshot()
        if frame == self.frame:
            return False
        self.frame = frame
        if frame.code is not None or frame.stopped:
            self.finish()
        elif frame.progress is not None:
            self.status = tr("Tool progress · {percent}%", percent=frame.progress)
        return True

    def finish(self, stop=None):
        if isinstance(self.process, mint_rpc.Invocation):
            if stop:
                self.process.revoke(stop)
            frame = self.process.snapshot()
            if frame.code is None and not frame.stopped:
                return
            progress = self.process.progress_report()
            self.completed_display = frame.display if frame.code == 0 and not frame.stopped else None
            self.frame = self.process = None
            self.view_focus = None
            if frame.stopped:
                self.status = tr(frame.stopped)
                # A broken RPC stream is neither a user stop nor a clean exit.
                # Do not include the exception or any protocol content.
                self._report({"Timed out": "timeout", "Cancelled": "cancel"}.get(frame.stopped, "protocol"))
            else:
                self.status = tr("Completed") if frame.code == 0 else tr("Exited with code {code}", code=frame.code)
                self.output = frame.result if frame.code == 0 else ""
                self._report("exit", frame.code)
            # Correlate with the complete terminal receipt. The digest only
            # prevents mismatches. It is not proof that the report is true.
            tag = hashlib.sha256(self.receipt.encode("ascii")).hexdigest()
            self.progress_role = f"mint.q1.{tag}.{progress}"
            return frame.code, frame.stopped
        result = super().finish(stop)
        if result is not None:
            code, stopped = result
            if stopped:
                self._report("timeout" if stopped == "Timed out" else "cancel")
            else:
                self._report("exit", code)
        return result
