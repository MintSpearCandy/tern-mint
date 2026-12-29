"""Review a single tool without importing any legacy list or launch code."""

from __future__ import annotations

import hashlib
import json
import secrets
import stat
from pathlib import Path

from mint_block import Panel, entries, keys, text, ui, unique


def local_file(path, limit):
    for item in (*reversed(path.parents), path):
        meta = item.lstat()
        if stat.S_ISLNK(meta.st_mode) or getattr(meta, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError("工具目录、定义和脚本不能使用链接。")
    if not stat.S_ISREG(meta.st_mode) or meta.st_size > limit:
        raise ValueError(f"需要不超过 {limit // 1024} KiB 的本地文件 · {path}")


def program_stamp(program):
    meta = Path(program).stat()
    return program, meta.st_ino, meta.st_size, meta.st_mtime_ns


class ReviewedPanel(Panel):
    """Reuse the shipped renderer and action runner, including its Run gate."""

    def __init__(self, path, scope, allow_run=False):
        # Check relative scripts before Panel resolves paths and hashes their contents.
        local_file(path, 65536)
        raw = path.read_bytes()
        spec = json.loads(raw.decode("utf-8-sig"), object_pairs_hook=unique)
        keys(spec, ("version", "title", "fields", "actions"))
        for action in entries(spec["actions"], 6):
            if not isinstance(action, dict):
                raise ValueError("工具动作需要 JSON 对象。")
            if "python" in action:
                name = Path(text(action["python"]))
                if name.anchor or ".." in name.parts or ":" in str(name) or name.suffix != ".py":
                    raise ValueError("Python 脚本需要在工具定义目录内。")
                local_file(path.parent / name, 1024 * 1024)
        super().__init__(path, scope, allow_run)
        if path.read_bytes() != raw:
            raise ValueError("读取时工具定义发生变化。")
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
        self.sequence = 0
        self.review_token = secrets.token_hex(6)
        self.run_id = None
        self.receipt = None
        self.result_label = None

    def action(self, event):
        if event == "run":
            return f"run-{self.review_token}"
        if event == "cancel":
            return f"cancel-{self.run_id}"
        return event

    def on_action(self, event):
        # Compare the identity shown in the frame that supplied the click.
        # A delayed cancel must not stop the next invocation.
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
            self.result_label = None

    def _report(self, state, code=0):
        kind = "p" if self.index in self.scripts else "c"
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
            tree["main"].insert(-2 if self.output else -1,
                                ui.text(self.result_label, key="correlation"))
        return tree

    def verify(self, expected):
        if self.digest != expected:
            raise ValueError("工具定义、脚本或程序已变化，请重新打开工具并核对预览。")

    def recheck(self):
        ReviewedPanel(self.path, self.scope).verify(self.digest)

    def _start(self):
        self.sequence += 1
        self.run_id = secrets.token_hex(6)
        try:
            self.recheck()
        except (OSError, ValueError, RecursionError) as error:
            self.output = ""
            self.status = str(error)
            self._report("denied")
            return
        super()._start()
        self._report("running" if self.process else "denied")

    def finish(self, stop=None):
        result = super().finish(stop)
        if result is not None:
            code, stopped = result
            if stopped:
                self._report("timeout" if stopped == "Timed out" else "cancel")
            else:
                self._report("exit", code)
        return result
