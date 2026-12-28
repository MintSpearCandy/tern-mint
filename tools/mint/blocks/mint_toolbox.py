"""Browse trusted v1 tools and open a reviewed copy in its own Mint Surface."""

from __future__ import annotations

import argparse
import hashlib
import json
import stat
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))  # The new tab runs Python in isolated mode.
from mint_block import Panel, console_utf8, entries, keys, show, text, ui, unique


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


def valid_id(value):
    return type(value) is int and 0 < value < 2**64


def launch(panel, tool, project, index, allow_run):
    from mint_runtime import invoke

    def check():
        panel.check_files()
        tool.recheck()

    check()
    target = ["new", "tab"]
    session_id = None
    if project:
        session, path = project
        result, = invoke(panel.options, "projects", Project=str(path), ExpectedSha256=panel.digest(path))
        session_id = result["SessionId"]
        if result["Session"] != session or Path(result["Project"]) != path or not valid_id(session_id):
            raise ValueError("无法确认项目会话。")
        target.append(str(session_id))
        check()
    command = [sys.executable, "-I", "-B", "-X", "utf8", str(HERE / "mint_toolbox.py"),
               "--" + tool.scope, str(tool.path), "--expected", tool.digest, "--action", str(index)]
    if allow_run:
        command.append("--allow-run")
    args = target + ["--cwd", str(HERE.parent), "--json", "--direct", "--", *command]
    raw, = invoke(panel.options, "cli", TernArgs=args, Capture=True)
    opened = json.loads(raw)
    block = opened["block"]
    if not valid_id(block) or not valid_id(opened["session"]) or (project and opened["session"] != session_id):
        raise ValueError("未能确认新工具标签的目标，请检查已打开的标签。")
    try:
        invoke(panel.options, "cli", TernArgs=["focus", str(block), "--json"], Capture=True)
    except (OSError, ValueError, subprocess.SubprocessError):
        return f"已创建标签，但未能切换到 Block {block}。"
    return f"已创建工具标签 · {tool.title} · Block {block}"


class Toolbox:
    def __init__(self, panel, spec, definition):
        self.panel = panel
        self.projects = {name: path for name, path, _ in panel.sections["projects"]}
        self.catalog = {"global": {}, "project": {}}
        for item in entries(spec.get("tools", []), 32, 0):
            if not isinstance(item, dict) or item.get("scope") not in ("global", "project"):
                raise ValueError("工具需要指定 global 或 project。")
            scope = item["scope"]
            if scope == "project":
                keys(item, ("scope", "session", "group", "file"))
                session = text(item["session"])
                if session not in self.projects:
                    raise ValueError(f"未配置工具所需的项目 · {session}")
            else:
                keys(item, ("scope", "group", "file"))
                session = None
            group = text(item["group"])
            path, _ = definition(item["file"])
            tool = ReviewedPanel(path, scope)
            tools = self.catalog[scope].setdefault(session, {}).setdefault(group, [])
            if any(t.title.casefold() == tool.title.casefold() for t in tools):
                raise ValueError(f"组内工具重名 · {tool.title}")
            tools.append(tool)
        self.select("global" if self.catalog["global"] else "project")

    def select(self, scope, session=None, group=None):
        self.scope = scope
        self.sessions = self.catalog[scope]
        self.session = session or next(iter(self.sessions), None)
        self.groups = self.sessions.get(self.session, {})
        self.group = group or next(iter(self.groups), None)
        self.tools = self.groups.get(self.group, [])
        self.tool = None

    def dispatch(self, event):
        for scope in self.catalog:
            if event == "toolbox-scope-" + scope:
                self.select(scope)
                return
        for i, session in enumerate(self.sessions):
            if event == f"toolbox-session-{i}":
                self.select(self.scope, session)
                return
        for i, group in enumerate(self.groups):
            if event == f"toolbox-group-{i}":
                self.select(self.scope, self.session, group)
                return
        for i, tool in enumerate(self.tools):
            if event == f"toolbox-item-{i}":
                self.tool = tool
                self.tool.index = 0
                return
        if self.tool:
            for i in range(len(self.tool.actions)):
                if event == f"toolbox-action-{i}":
                    self.tool.index = i
                    return
            if event in ("toolbox-open", "toolbox-enable"):
                project = (self.session, self.projects[self.session]) if self.session else None
                self.panel.submit(launch, self.panel, self.tool, project, self.tool.index, event == "toolbox-enable")

    def view(self, main, controls, button, line, choices):
        if not any(self.catalog.values()):
            main.append(line("尚未配置工具。请在清单中添加 tools。", "tool-empty"))
            return
        main.append(choices([button("全局", "toolbox-scope-global", on=self.scope == "global"),
                             button("项目", "toolbox-scope-project", on=self.scope == "project")], "tool-scopes"))
        if not self.tools:
            main.append(line("此范围内尚未配置工具。", "tool-empty"))
            return
        if self.session:
            main.append(choices([button(s, f"toolbox-session-{i}", on=s == self.session)
                                 for i, s in enumerate(self.sessions)], "tool-sessions"))
        main.append(choices([button(g, f"toolbox-group-{i}", on=g == self.group)
                             for i, g in enumerate(self.groups)], "tool-groups"))
        main.append(choices([button(t.title, f"toolbox-item-{i}", on=t is self.tool)
                             for i, t in enumerate(self.tools)], "tool-items"))
        tool = self.tool
        if not tool:
            main.append(line("选择工具以预览动作和默认参数。", "tool-select"))
            return
        main.append(line(tool.path, "tool-source"))
        main.append(choices([button(name, f"toolbox-action-{i}", on=i == tool.index)
                             for i, (name, _, _) in enumerate(tool.actions)], "tool-actions"))
        kind = "Python" if tool.index in tool.scripts else "命令"
        main.append(line(f"{kind} · 默认参数预览", "tool-kind", "strong"))
        main.append(ui.code(tool.preview(), key="tool-preview", wrap=True))
        if self.session:
            main.append(line(f"打开时将创建或切换到项目会话 {self.session}。", "tool-project"))
        main.append(line("启用运行会允许此工具的全部动作。仍需在新标签中点击 Run。", "tool-notice"))
        controls.extend([button("只读打开", "toolbox-open", variant="primary"),
                         button("打开并启用运行", "toolbox-enable")])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument("--global", dest="personal", type=Path)
    source.add_argument("--project", type=Path)
    parser.add_argument("--expected", required=True)
    parser.add_argument("--action", type=int, required=True)
    parser.add_argument("--allow-run", action="store_true")
    options = parser.parse_args()
    try:
        tool = ReviewedPanel(options.project or options.personal,
                             "Project" if options.project else "Global", options.allow_run)
        tool.verify(options.expected)
        if not 0 <= options.action < len(tool.actions):
            raise ValueError("未知工具动作。")
        tool.index = options.action
    except (OSError, ValueError, RecursionError) as error:
        parser.error(str(error))
    with console_utf8():
        show(tool)


if __name__ == "__main__":
    main()
