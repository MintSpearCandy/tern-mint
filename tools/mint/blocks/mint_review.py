"""Review a single tool without importing any legacy list or launch code."""

from __future__ import annotations

import hashlib
import json
import stat
from pathlib import Path

from mint_block import Panel, entries, keys, text, unique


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
        # A daemon-created tab may resolve PATH differently from the panel.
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

    def verify(self, expected):
        if self.digest != expected:
            raise ValueError("工具定义、脚本或程序已变化，请重新打开工具并核对预览。")

    def recheck(self):
        ReviewedPanel(self.path, self.scope).verify(self.digest)

    def _start(self):
        try:
            self.recheck()
        except (OSError, ValueError, RecursionError) as error:
            self.output = ""
            self.status = str(error)
            return
        super()._start()
