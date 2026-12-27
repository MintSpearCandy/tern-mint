"""A small desktop workbench hosted in a Tern Surface."""
from __future__ import annotations

import argparse
import ctypes
import json
import os
import stat
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parent
sys.path.insert(0, str(HERE))
from mint_block import console_utf8, tern_sdk, ui, unique  # uses the shipped SDK

# Only these shipped scripts can be selected. Neither paths nor project
# arguments are spliced into a PowerShell command line.
SCRIPTS = {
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


def local_bytes(path):
    if not path.is_absolute() or len(path.drive) != 2 or path.suffix.lower() != ".json":
        raise ValueError("请选择本机 JSON 文件。")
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
        self.load()
        self.section = next((k for k, v in self.sections.items() if v), "terminals")
        self.refresh()

    def read(self, path):
        data = local_bytes(path)
        self.definitions[path] = data
        return json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique)

    def load(self):
        if not self.config:
            return
        spec = self.read(self.config)
        if not isinstance(spec, dict) or set(spec) - {"projects", "services", "endpoints"}:
            raise ValueError("工作台配置仅支持 projects、services 和 endpoints。")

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
                        if not isinstance(task.get("args", []), list):
                            raise ValueError("任务参数需要列表。")
                else:
                    label(data["cwd"])
                    label(data["program"])
                    if not isinstance(data["args"], list):
                        raise ValueError("服务参数需要列表。")
                self.sections[key].append((name, path, data))
        if "endpoints" in spec:
            path, entries = definition(spec["endpoints"])
            if not isinstance(entries, list) or len(entries) > 64:
                raise ValueError("端点目录需要列表，最多 64 项。")
            # Validate the catalog through the same non-opening list operation
            # as the standalone launcher. No URL is visited during discovery.
            for entry in invoke(self.options, "endpoints", Catalog=str(path)):
                self.sections["endpoints"].append((label(entry["Id"]), path, entry))

    def refresh(self):
        self.job = "terminals"
        self.pending = self.pool.submit(invoke, self.options, "terminals", Action="List")

    def dispatch(self, event):
        if self.pending:
            return
        if event == "refresh":
            self.refresh()
            return
        self.message = ""
        if event in self.sections:
            self.section, self.index, self.task = event, 0, None
            return
        if self.section == "terminals" or not self.sections[self.section]:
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
        if any(local_bytes(p) != self.definitions[p] for p in (self.config, path)):
            raise ValueError("配置已变更。请重新打开工作台，核对预览后再操作。")
        self.job = event
        self.pending = self.pool.submit(invoke, self.options, self.section, **params)

    def poll(self):
        if not self.pending or not self.pending.done():
            return False
        future, self.pending = self.pending, None
        rows = future.result()
        if self.job == "terminals":
            self.sections["terminals"] = rows
        elif self.job == "logs":
            self.message = "\n".join(rows[0]["Stdout"] + rows[0]["Stderr"])[-4000:] or "暂无日志"
        elif self.section == "services":
            row = rows[0]
            self.message = f"{row['Name']} · {row['State']} · {row['PortState']}"
        else:
            self.message = f"已打开 Block {rows[0]['BlockId']}，请在对应标签中查看。"
        return True

    def view(self):
        def button(name, event, **more):
            return ui.button(name, key=event, role="desk." + event, actions={"click": event},
                             disabled=bool(self.pending), **more)

        def line(value, key, style="muted"):
            return ui.text([ui.span(str(value), style)], key=key)

        def choices(items, key):
            return ui.row(*items, key=key, gap="sm", wrap=True)

        sections = {"projects": "项目", "services": "服务", "endpoints": "端点", "terminals": "终端"}
        items = self.sections[self.section]
        main = [
            line("Mint 工作台", "title", "title"),
            line(f"配置 · {self.options['Profile']}", "profile"),
            choices([button(v, k, on=k == self.section) for k, v in sections.items()], "navigation"),
            ui.rule(key="separator"),
        ]
        controls = []
        if self.section == "terminals":
            main.append(line(f"当前终端 · {len(items)}", "count", "strong"))
            for i, terminal in enumerate(items):
                title = f"{terminal['Session']}  ·  #{terminal['BlockId']}  ·  {Path(terminal['Program']).name}"
                main.append(ui.col(line(title, "label", "strong"), line(terminal["Cwd"], "cwd"),
                                   key=f"term-{i}", gap="xs"))
            controls.append(button("刷新列表", "refresh"))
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
                    main.append(ui.code(json.dumps([self.task["program"], *self.task.get("args", [])],
                                                  ensure_ascii=False), key="preview", wrap=True))
                    controls.append(button("运行任务", "run", variant="primary"))
                else:
                    main.append(line("打开或切换到项目会话，不运行任务。", "notice"))
                    controls.append(button("打开项目", "open", variant="primary"))
            elif self.section == "services":
                main.append(ui.text(f"目录  {path.parent / data['cwd']}     TCP  {data.get('port', '未指定')}", key="cwd"))
                main.append(ui.code(json.dumps([data["program"], *data["args"]], ensure_ascii=False),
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
            main.extend([ui.rule(key="help-rule"), line("接入项目、服务和端点", "help", "strong"),
                         ui.text("指定你信任的本地 JSON 文件。选择项目或服务并核对参数后，再执行操作。", key="hint"),
                         ui.code(r".\tools\mint\Start-MintWorkbench.ps1 -Config .\workbench.json",
                                 key="usage", wrap=True)])
        if self.pending:
            main.append(line("正在读取终端…" if self.job == "terminals" else "正在处理…", "progress"))
        elif self.message:
            main.append(ui.code(self.message, key="result", wrap=True, role="desk.result"))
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
            except (ValueError, TypeError, OSError, KeyError, subprocess.SubprocessError) as error:
                panel = Workbench(options, None, pool)
                panel.message = f"无法载入配置 · {error}"
            surface.render(panel.view())
            while not surface.closed:
                event = session.poll(0.12 if panel.pending else None)
                if surface.closed or (event is None and not panel.pending):
                    break
                if isinstance(event, tern_sdk.Key) and event.name in ("escape", "q"):
                    break
                try:
                    changed = panel.poll()
                    if isinstance(event, tern_sdk.ActionEvent) and event.sf == surface.id:
                        if event.act == "close":
                            break
                        panel.dispatch(event.act)
                        changed = True
                except (OSError, ValueError, subprocess.SubprocessError) as error:
                    panel.message = str(error)[:1000]
                    changed = True
                if changed:
                    surface.render(panel.view())


if __name__ == "__main__":
    main()
