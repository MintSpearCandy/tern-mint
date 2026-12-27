"""A small desktop workbench hosted in a Tern Surface."""
from __future__ import annotations

import argparse
import ctypes
import hashlib
import json
import os
import re
import stat
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parent
sys.path.insert(0, str(HERE))
if __name__ == "__main__":
    sys.modules["workbench"] = sys.modules[__name__]

from mint_catalog import Catalog
from mint_snippets import Snippets
from mint_toolbox import Toolbox
from mint_transfer import Transfer
from mint_block import console_utf8, tern_sdk, ui, unique  # uses the shipped SDK

# Only these shipped scripts can be selected. Neither paths nor project
# arguments are spliced into a PowerShell command line.
SCRIPTS = {
    "cli": "Start-Mint.ps1",
    "terminals": "Manage-MintTerminal.ps1",
    "projects": "Open-MintProject.ps1",
    "services": "Manage-MintService.ps1",
    "endpoints": "Open-MintEndpoint.ps1",
}
BRIDGE = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $r = $env:MINT_WORKBENCH_REQUEST | ConvertFrom-Json
    Remove-Item Env:MINT_WORKBENCH_REQUEST
    $params = @{}
    foreach ($p in $r.options.PSObject.Properties) { $params[$p.Name] = $p.Value }
    $rows = @(& $r.script @params)
    ConvertTo-Json -InputObject $rows -Compress -Depth 6
} catch {
    [Console]::Error.WriteLine($_.Exception.Message)
    exit 1
}
"""


def invoke(options, section, **params):
    opts = {**options, **params}
    if section == "services":
        opts.pop("Executable")
    req = {"script": str(TOOLS / SCRIPTS[section]), "options": opts}
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    # A service worker can inherit its launcher's output handles. Wait for
    # the launcher itself, never for EOF from a still-running service.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        completed = subprocess.run(
            [str(shell), "-NoProfile", "-NonInteractive", "-Command", BRIDGE],
            cwd=TOOLS, env={**os.environ, "MINT_WORKBENCH_REQUEST": json.dumps(req, ensure_ascii=False)},
            stdin=subprocess.DEVNULL, stdout=out, stderr=err, creationflags=subprocess.CREATE_NO_WINDOW,
            timeout=55,
        )
        if completed.returncode:
            err.seek(0)
            raise ValueError(err.read(2000).decode("utf-8", "replace").strip() or "操作未完成，请检查当前窗口与配置。")
        out.seek(0)
        return json.load(out)


def local_bytes(path, extension=".json"):
    if not path.is_absolute() or len(path.drive) != 2 or path.suffix.lower() != extension:
        raise ValueError("请选择本机支持的文件。")
    if ctypes.windll.kernel32.GetDriveTypeW(str(path.anchor)) == 4:
        raise ValueError("不支持网络驱动器。")
    for item in (*reversed(path.parents), path):
        if item.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError("配置目录和文件不能使用链接。")
    with path.open("rb") as source:
        content = source.read(131073)
    if len(content) > 131072:
        raise ValueError("单个配置文件不能超过 128 KiB。")
    return content


def label(value):
    if not isinstance(value, str) or not value.strip() or not value.isprintable() or len(value) > 128:
        raise ValueError("请检查名称和配置文件路径。")
    return value


class Workbench:
    def __init__(self, options, config, pool):
        self.options = options
        self.config = config
        self.pool = pool
        self.definitions = {}
        self.sections = {"projects": [], "services": [], "endpoints": [], "terminals": []}
        self.message = ""
        self.pending = None
        self.index = 0
        self.task = None
        self.revision = 0
        self.pages = {}
        self.load()
        self.section = next((k for k, v in self.sections.items() if v), self.first_page)
        self.refresh()

    def read(self, path):
        data = local_bytes(path)
        if self.definitions.setdefault(path, data) != data:
            raise ValueError("配置在加载时发生变化，请重新打开工作台。")
        return json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique)

    def digest(self, path):
        return hashlib.sha256(self.definitions[path]).hexdigest()

    def load(self):
        spec = self.read(self.config) if self.config else {}
        if not isinstance(spec, dict) or set(spec) - {"projects", "services", "endpoints", "connections", "tools", "snippets"}:
            raise ValueError("请检查工作台配置字段。")
        self.first_page = next((key for key in ("connections", "tools", "snippets") if spec.get(key)), "terminals")

        def definition(value):
            relative = Path(label(value))
            if relative.anchor or ".." in relative.parts or ":" in value:
                raise ValueError("仅可引用工作台配置目录内的相对路径。")
            path = self.config.parent / relative
            return path, self.read(path)

        for key, field in (("projects", "session"), ("services", "name")):
            files = spec.get(key, [])
            if not isinstance(files, list) or len(files) > 32:
                raise ValueError(f"{key} 需要文件名列表，最多 32 项。")
            seen = set()
            for value in files:
                path, data = definition(value)
                if not isinstance(data, dict):
                    raise ValueError("请检查项目或服务的 JSON 格式。")
                name = label(data[field])
                if name.casefold() in seen:
                    raise ValueError("名称重复，请检查配置。")
                seen.add(name.casefold())
                if key == "projects":
                    label(data["root"])
                    tasks = data.get("tasks", [])
                    if not isinstance(tasks, list) or len(tasks) > 32:
                        raise ValueError("项目任务需要列表，最多 32 项。")
                    for task in tasks:
                        label(task["name"])
                        label(task["program"])
                        if (not isinstance(task.get("args", []), list)
                                or not all(isinstance(arg, str) for arg in task.get("args", []))):
                            raise ValueError("任务参数需要列表。")
                else:
                    label(data["cwd"])
                    label(data["program"])
                    if not isinstance(data["args"], list) or not all(isinstance(arg, str) for arg in data["args"]):
                        raise ValueError("服务参数需要列表。")
                self.sections[key].append((name, path, data))
        if "endpoints" in spec:
            path, entries = definition(spec["endpoints"])
            if not isinstance(entries, list) or len(entries) > 128:
                raise ValueError("端点目录需要列表，最多 128 项。")
            # Validate the catalog through the same non-opening list operation
            # as the standalone launcher. No URL is visited during discovery.
            for entry in invoke(self.options, "endpoints", Catalog=str(path), ExpectedSha256=self.digest(path)):
                self.sections["endpoints"].append((label(entry["Id"]), path, entry))

        self.pages = {
            "connections": Catalog(self, spec, definition),
            "tools": Toolbox(self, spec, definition),
            "snippets": Snippets(self, spec, definition),
            "terminals": Transfer(self, spec, definition),
        }

    def check_files(self):
        if any(local_bytes(p, p.suffix.lower()) != data for p, data in self.definitions.items()):
            raise ValueError("配置已变更。请重新打开工作台，核对预览后再操作。")

    def submit(self, operation, *args, **kwargs):
        if self.pending:
            raise ValueError("请等待当前操作完成。")
        self.job = "page"
        self.pending = self.pool.submit(operation, *args, **kwargs)

    def refresh(self):
        self.job = "terminals"
        self.pending = self.pool.submit(invoke, self.options, "terminals", Action="List")

    def dispatch(self, event):
        if self.pending:
            return
        self.message = ""
        if event in self.sections or event in self.pages:
            if self.section in ("terminals", "snippets"):
                self.pages[self.section].refreshed()
            self.section, self.index, self.task = event, 0, None
            if event in ("terminals", "snippets"):
                self.refresh()
            return
        if self.section in self.pages:
            self.pages[self.section].dispatch(event)
            return
        if not self.sections[self.section]:
            return
        for i in range(len(self.sections[self.section])):
            if event == f"item-{i}":
                self.index, self.task = i, None
                return
        name, path, data = self.sections[self.section][self.index]
        if self.section == "projects":
            if event == "project":
                self.task = None
                return
            for i, task in enumerate(data.get("tasks", [])):
                if event == f"task-{i}":
                    self.task = task
                    return
            if event != ("run" if self.task else "open"):
                return
            params = {"Project": str(path)}
            if self.task:
                params["Task"] = self.task["name"]
        elif self.section == "services" and event in ("start", "stop", "status", "logs"):
            params = {"Service": str(path), "Action": event.title()}
        elif self.section == "endpoints" and event == "connect":
            params = {"Catalog": str(path), "Id": name}
        else:
            return
        self.check_files()
        params["ExpectedSha256"] = self.digest(path)
        self.job = event
        self.pending = self.pool.submit(invoke, self.options, self.section, **params)

    def poll(self):
        if not self.pending or not self.pending.done():
            return False
        future, self.pending = self.pending, None
        rows = future.result()
        if self.job == "terminals":
            self.sections["terminals"] = rows
            self.pages["terminals"].refreshed()
            self.pages["snippets"].refreshed()
        elif self.job == "snippet-preview":
            self.pages["snippets"].review = rows
        elif self.job in ("page", "snippet-send"):
            self.message = rows or ""
            if self.section == "terminals":
                self.refresh()
        elif self.job == "logs":
            self.message = "\n".join(rows[0]["Stdout"] + rows[0]["Stderr"])[-4000:] or "暂无日志"
        elif self.section == "services":
            row = rows[0]
            self.message = f"{row['Name']} · {row['State']} · {row['PortState']}"
        else:
            self.message = f"已打开 Block {rows[0]['BlockId']}，请在对应标签中查看。"
        return True

    def click(self, action):
        # Selection, refresh and completion all render a new set of actions.
        # Never replay a queued click against a different selection.
        revision, _, event = action.partition(":")
        if revision != str(self.revision) or self.pending:
            return
        self.revision += 1
        self.dispatch(event)

    def view(self):
        self.revision += 1

        def button(name, event, **more):
            role = re.sub(r"^transfer-\d+-", "transfer-", event)
            role = re.sub(r"^snippet-apply-\d+$", "snippet-apply", role)
            disabled = more.pop("disabled", False) or bool(self.pending)
            return ui.button(name, key=event, role="desk." + role, actions={"click": f"{self.revision}:{event}"},
                             disabled=disabled, **more)

        def line(value, key, style="muted"):
            return ui.text([ui.span(str(value), style)], key=key)

        def choices(items, key):
            return ui.row(*items, key=key, gap="sm", wrap=True)

        sections = {"projects": "项目", "services": "服务", "endpoints": "端点",
                    "connections": "连接", "tools": "工具", "snippets": "片段", "terminals": "终端"}
        if not self.sections["endpoints"]:
            sections.pop("endpoints")
        items = self.sections.get(self.section, [])
        main = [
            line("Mint 工作台", "title", "title"),
            line(f"配置 · {self.options['Profile']}", "profile"),
            choices([button(v, k, on=k == self.section) for k, v in sections.items()], "navigation"),
            ui.rule(key="separator"),
        ]
        controls = []
        if self.section in self.pages:
            self.pages[self.section].view(main, controls, button, line, choices)
        elif not items:
            main.append(ui.text(f"尚未配置{sections[self.section]}。", key="empty"))
        else:
            main.append(choices([button(v[0], f"item-{i}", on=i == self.index)
                                 for i, v in enumerate(items)], "definitions"))
            name, path, data = items[self.index]
            main.append(line(path, "source"))
            if self.section == "projects":
                main.append(ui.text(f"项目目录  {path.parent / data['root']}", key="root"))
                tasks = [button("仅打开会话", "project", on=self.task is None)]
                tasks.extend(button(task["name"], f"task-{i}", on=task is self.task)
                             for i, task in enumerate(data.get("tasks", [])))
                main.append(choices(tasks, "tasks"))
                if self.task:
                    command = subprocess.list2cmdline([self.task["program"], *self.task.get("args", [])])
                    main.append(ui.code(command, key="preview", wrap=True))
                    controls.append(button("运行任务", "run", variant="primary"))
                else:
                    main.append(line("打开或切换到项目会话，不运行任务。", "notice"))
                    controls.append(button("打开项目", "open", variant="primary"))
            elif self.section == "services":
                main.append(ui.text(f"目录  {path.parent / data['cwd']}     TCP  {data.get('port', '未指定')}", key="cwd"))
                main.append(ui.code(subprocess.list2cmdline([data["program"], *data["args"]]),
                                    key="preview", wrap=True))
                main.append(line("停止会立即结束此服务及其子进程。", "notice"))
                controls.extend([button("状态", "status"), button("查看日志", "logs"),
                                 button("启动服务", "start"), button("停止服务", "stop")])
            else:
                main.append(ui.text(f"{data['Group']}  ·  {data['Type']}", key="group"))
                main.append(ui.code(data["Target"], key="preview", wrap=True))
                controls.append(button("只读打开" if data["Type"] == "sqlite" else "打开网页",
                                       "connect", variant="primary"))
        if not self.config:
            main.extend([ui.rule(key="help-rule"), line("连接项目与工具", "help", "strong"),
                         ui.text("指定你信任的本地 JSON 文件。选择项目或服务并核对参数后，再执行操作。", key="hint"),
                         ui.code(r".\tools\mint\Start-MintWorkbench.ps1 -Config .\workbench.json",
                                 key="usage", wrap=True)])
        if self.pending:
            progress = "正在读取终端…" if self.job == "terminals" else "正在处理…"
            main.append(ui.text(progress, key="progress", role="desk.progress"))
        elif self.message:
            main.append(ui.code(self.message, key="result", wrap=True, role="desk.result"))
        if self.pending and self.job == "snippet-send":
            controls.append(ui.button("停止后续步骤", key="stop-send", role="desk.stop-send",
                                      actions={"click": "stop-send"}))
        else:
            controls.append(button("关闭工作台", "close"))
        return {"main": main, "dock": [choices(controls, "controls")]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", required=True)
    parser.add_argument("--executable", required=True)
    parser.add_argument("--config", type=Path)
    args = parser.parse_args()
    options = {"Profile": args.profile, "Executable": args.executable}
    with console_utf8(), ThreadPoolExecutor(1) as pool:
        session = tern_sdk.connect(app="mint-workbench")
        if session is None:
            print("需要支持 Surface 的 Mint 终端。请检查 ConPTY 组件。")
            return
        with session, session.open("workbench", mode="screen", title="Mint 工作台", font="sans", keep=False) as surface:
            try:
                panel = Workbench(options, args.config, pool)
            except (ValueError, TypeError, OSError, KeyError, RecursionError, subprocess.SubprocessError) as error:
                panel = Workbench(options, None, pool)
                panel.message = f"无法载入配置 · {error}"
            try:
                surface.render(panel.view())
                while not surface.closed:
                    event = session.poll(0.12 if panel.pending else None)
                    if (surface.closed or session.closed or getattr(session, "_eof", False)
                            or (event is None and not panel.pending)
                            or (isinstance(event, tern_sdk.Key) and event.name in ("escape", "q"))):
                        panel.pages["snippets"].cancel.set()
                        break
                    try:
                        busy = panel.pending is not None
                        changed = panel.poll()
                        if isinstance(event, tern_sdk.ActionEvent) and event.sf == surface.id:
                            if event.act == "close":
                                panel.pages["snippets"].cancel.set()
                                break
                            if event.act == "stop-send":
                                panel.pages["snippets"].cancel.set()
                            if not busy:
                                panel.click(event.act)
                            changed = True
                    except (OSError, ValueError, TypeError, KeyError, RecursionError, subprocess.SubprocessError) as error:
                        panel.message = str(error)[:1000]
                        changed = True
                    if changed:
                        surface.render(panel.view())
            finally:
                panel.pages["snippets"].cancel.set()


if __name__ == "__main__":
    main()
