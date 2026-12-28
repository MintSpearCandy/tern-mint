"""Open a single scoped view from an existing Mint manifest."""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from mint_catalog import Catalog
from mint_snippets import Snippets
from mint_toolbox import Toolbox
from mint_transfer import Transfer
from mint_block import console_utf8, tern_sdk, ui, unique  # uses the shipped SDK

from mint_runtime import invoke, label, local_bytes

VIEWS = {"projects": "项目任务", "services": "服务", "endpoints": "端点",
         "connections": "连接清单", "tools": "工具", "snippets": "片段", "terminals": "终端管理"}


class Panel:
    def __init__(self, options, config, pool, view):
        if view not in VIEWS:
            raise ValueError("Unknown panel")
        self.section = view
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
        if view in ("terminals", "snippets"):
            self.refresh()

    def cancel(self):
        if self.section == "snippets":
            self.pages["snippets"].cancel.set()

    def read(self, path):
        data = local_bytes(path)
        if self.definitions.setdefault(path, data) != data:
            raise ValueError("配置在加载时发生变化，请重新打开此视图。")
        return json.loads(data.decode("utf-8-sig"), object_pairs_hook=unique)

    def digest(self, path):
        return hashlib.sha256(self.definitions[path]).hexdigest()

    def load(self):
        spec = self.read(self.config) if self.config else {}
        if not isinstance(spec, dict) or set(spec) - {"projects", "services", "endpoints", "connections", "tools", "snippets"}:
            raise ValueError("请检查清单字段。")
        # Only read references needed by this view. An unrelated missing
        # definition must not prevent access to a healthy service or tool.
        projects = spec.get("projects", [])
        spec = {self.section: spec[self.section]} if self.section in spec else {}

        def definition(value):
            relative = Path(label(value))
            if relative.anchor or ".." in relative.parts or ":" in value:
                raise ValueError("仅可引用清单目录内的相对路径。")
            path = self.config.parent / relative
            return path, self.read(path)

        # Only project-scoped actions need to resolve and pin project
        # definitions. Scope selection must never open a project or run a task.
        if self.section in ("tools", "snippets") and self.section in spec:
            rows = spec[self.section]
            if self.section == "snippets":
                _, rows = definition(rows)
            if isinstance(rows, list) and any(isinstance(row, dict) and "session" in row for row in rows):
                spec["projects"] = projects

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

        page = {"connections": Catalog, "tools": Toolbox, "snippets": Snippets,
                "terminals": Transfer}.get(self.section)
        if page:
            self.pages[self.section] = page(self, spec, definition)

    def check_files(self):
        if any(local_bytes(p, p.suffix.lower()) != data for p, data in self.definitions.items()):
            raise ValueError("配置已变更。请重新打开此视图，核对预览后再操作。")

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
        if event in VIEWS:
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
            self.pages[self.section].refreshed()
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

        items = self.sections.get(self.section, [])
        main = [line(VIEWS[self.section], "title", "title")]
        controls = []
        if self.section in self.pages:
            self.pages[self.section].view(main, controls, button, line, choices)
        elif not items:
            main.append(ui.text(f"尚未配置{VIEWS[self.section]}。", key="empty"))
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
        if self.pending:
            progress = "正在读取终端…" if self.job == "terminals" else "正在处理…"
            main.append(ui.text(progress, key="progress", role="desk.progress"))
        elif self.message:
            main.append(ui.code(self.message, key="result", wrap=True, role="desk.result"))
        if self.pending and self.job == "snippet-send":
            controls.append(ui.button("停止后续步骤", key="stop-send", role="desk.stop-send",
                                      actions={"click": "stop-send"}))
        else:
            controls.append(button("关闭", "close"))
        return {"main": main, "dock": [choices(controls, "controls")]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--profile", required=True)
    parser.add_argument("--executable", required=True)
    parser.add_argument("--config", type=Path)
    parser.add_argument("--view", choices=VIEWS, required=True)
    args = parser.parse_args()
    options = {"Profile": args.profile, "Executable": args.executable}
    with console_utf8(), ThreadPoolExecutor(1) as pool:
        session = tern_sdk.connect(app="mint-panel")
        if session is None:
            print("需要支持 Surface 的 Mint 终端。请检查 ConPTY 组件。")
            return
        with session, session.open("mint-" + args.view, mode="screen", title=VIEWS[args.view], font="sans", keep=False) as surface:
            try:
                panel = Panel(options, args.config, pool, args.view)
            except (ValueError, TypeError, OSError, KeyError, RecursionError, subprocess.SubprocessError) as error:
                panel = Panel(options, None, pool, args.view)
                panel.message = f"无法载入配置 · {error}"
            try:
                surface.render(panel.view())
                while not surface.closed:
                    event = session.poll(0.12 if panel.pending else None)
                    if (surface.closed or session.closed or getattr(session, "_eof", False)
                            or (event is None and not panel.pending)
                            or (isinstance(event, tern_sdk.Key) and event.name in ("escape", "q"))):
                        panel.cancel()
                        break
                    try:
                        busy = panel.pending is not None
                        changed = panel.poll()
                        if isinstance(event, tern_sdk.ActionEvent) and event.sf == surface.id:
                            if event.act in ("close", f"{panel.revision}:close"):
                                panel.cancel()
                                break
                            if event.act == "stop-send":
                                panel.cancel()
                            if not busy:
                                panel.click(event.act)
                            changed = True
                    except (OSError, ValueError, TypeError, KeyError, RecursionError, subprocess.SubprocessError) as error:
                        panel.message = str(error)[:1000]
                        changed = True
                    if changed:
                        surface.render(panel.view())
            finally:
                panel.cancel()


if __name__ == "__main__":
    main()
