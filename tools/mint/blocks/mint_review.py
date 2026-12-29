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
from mint_block import Panel, entries, keys, text, ui, unique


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
        keys(spec, ("version", "title", "fields", "actions"))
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
        self.review_token = secrets.token_hex(6)
        self.run_id = None
        self.receipt = None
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
        if event == "run":
            return f"run-{self.review_token}"
        if event == "cancel":
            return f"cancel-{self.run_id}"
        return event

    def on_action(self, event):
        # Compare the identity shown in the frame that supplied the click.
        # A delayed cancel must not stop the next invocation.
        if isinstance(self.process, mint_rpc.Invocation) and self.frame and self.frame.prompt:
            token, _ = self.frame.prompt
            if event in (f"yes-{token}", f"no-{token}"):
                self.process.answer(token, event == f"yes-{token}")
                self.frame = self.process.snapshot()
                return
        if event in ("run", "cancel"):
            return
        if event == self.action("run"):
            self.review_token = secrets.token_hex(6)
            self.dispatch("run")
        elif event == self.action("cancel") and self.process:
            self.dispatch("cancel")
        elif event.startswith(("pick-", "action-")) and not self.process:
            self.review_token = secrets.token_hex(6)
            self.dispatch(event)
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

    def view(self):
        tree = super().view()
        if self.receipt:
            # Keep the last typed receipt even while editing the next invocation.
            tree["dock"][0].props["role"] = self.receipt
        if self.result_label:
            # Keep the run ID with its status. Both wrap as a single line of text.
            for i, node in enumerate(tree["main"]):
                if node.props.get("key") == "status":
                    tree["main"][i] = ui.text(
                        [ui.span(self.status), ui.span(" · " + self.result_label, "muted")],
                        key="status", role="mint.status")
                    break
        if self.index in self.interactive:
            main = tree["main"]
            if self.index in self.luau:
                scope = tr("Interactive Luau · {seconds} s · Sandbox blocks files, network, commands "
                           "and terminal access.", seconds=mint_rpc.TIMEOUT)
            else:
                scope = tr("Interactive Python · {seconds} s · Runs as you without a sandbox. "
                           "Mint grants no terminal access. Trust the script before running.",
                           seconds=mint_rpc.TIMEOUT)
            main.insert(2, ui.text(scope, key="scope", role="mint.rpc"))
            # Keep decisions visible even above a long program and argument preview.
            live = [node for node in main if node.props.get("key") == "status"]
            main[:] = [node for node in main if node.props.get("key") not in
                       {"status", "output"}]
            if self.frame and self.frame.prompt:
                token, question = self.frame.prompt
                live.append(ui.text(tr("Only this script sees your answer. It grants no Mint permissions."),
                                    key="origin", role="mint.origin"))
                live.append(ui.code(question, wrap=True, key="question", role="mint.question"))
                live.append(ui.row(
                    ui.button(tr("No"), key="no", role="mint.no", actions={"click": f"no-{token}"}),
                    ui.button(tr("Yes"), key="yes", role="mint.yes", actions={"click": f"yes-{token}"}),
                    key=f"reply-{token}", gap="sm", wrap=True))
            if self.output and self.output.startswith("mint-action:"):
                live.append(ui.text(tr("Review in Snippets. Nothing was sent to a terminal."),
                                    key="result-origin"))
                live.append(ui.section(
                    ui.code(self.output.removeprefix("mint-action:"), wrap=True,
                            key="envelope", role="mint.envelope"),
                    head=tr("Snippet suggestion"), collapsible=True, collapsed=True,
                    key="output", role="mint.proposal"))
            elif self.output:
                live.append(ui.text(tr("Tool result"), key="result-origin"))
                live.append(ui.code(self.output, wrap=True, key="output", role="mint.result"))
            display = self.frame.display if self.frame else self.completed_display
            if display:
                live.extend(display.nodes(ui))
            main[3:3] = live
        return tree

    def verify(self, expected):
        if self.digest != expected:
            raise ValueError(tr("The definition, script or program changed. Reopen the tool and check the preview."))

    def recheck(self):
        ReviewedPanel(self.path, self.scope).verify(self.digest)

    def _start(self):
        self.completed_display = None
        self.frame = None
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
            self.completed_display = frame.display if frame.code == 0 and not frame.stopped else None
            self.frame = self.process = None
            if frame.stopped:
                self.status = tr(frame.stopped)
                # A broken RPC stream is neither a user stop nor a clean exit.
                # Do not include the exception or any protocol content.
                self._report({"Timed out": "timeout", "Cancelled": "cancel"}.get(frame.stopped, "protocol"))
            else:
                self.status = tr("Completed") if frame.code == 0 else tr("Exited with code {code}", code=frame.code)
                self.output = frame.result if frame.code == 0 else ""
                self._report("exit", frame.code)
            return frame.code, frame.stopped
        result = super().finish(stop)
        if result is not None:
            code, stopped = result
            if stopped:
                self._report("timeout" if stopped == "Timed out" else "cancel")
            else:
                self._report("exit", code)
        return result
