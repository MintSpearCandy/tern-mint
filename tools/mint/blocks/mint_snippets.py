"""Review and send to a deliberate selection of terminals in one session."""
from __future__ import annotations

import os
from pathlib import Path
import sys
from threading import Event

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "automation"))
from mint_automation import Mint, LUAU, _invoke, require


class Snippets:
    def __init__(self, panel, spec, definition):
        from mint_runtime import label, local_bytes

        self.panel = panel
        self.entries = []
        self.index = None
        self.cancel = Event()
        self.generation = 0
        self.refreshed()
        if "snippets" not in spec:
            return
        path, rows = definition(spec["snippets"])
        require(isinstance(rows, list) and 1 <= len(rows) <= 32, "需要 1–32 个片段。")
        names = set()
        for data in rows:
            require(isinstance(data, dict) and set(data) <= {"name", "session", "steps", "snippets", "luau"},
                    "请检查片段字段。")
            name = label(data["name"])
            session = label(data["session"]) if "session" in data else None
            if session:
                require(session in [p[0] for p in panel.sections["projects"]], "项目会话不存在。")
            require((session, name) not in names, "同一范围内不能重名。")
            names.add((session, name))
            script = None
            if "luau" in data:
                require("steps" not in data, "请在 steps 与 luau 之间选择一项。")
                item = label(data["luau"])
                relative = Path(item)
                require(not relative.anchor and ".." not in relative.parts and ":" not in item,
                        "请选择本地相对路径。")
                script = path.parent / relative
                self.panel.definitions[script] = local_bytes(script, ".luau")
            else:
                require(isinstance(data.get("steps"), list), "请指定 steps。")
            self.entries.append((session, name, data, script))

    def refreshed(self):
        self.selected = []
        self.review = None
        self.generation += 1

    def targets(self):
        scope = self.entries[self.index][0]
        own = os.environ.get("TERN_PANE")
        rows = self.panel.sections["terminals"]
        if not own or sum(str(t["BlockId"]) == own for t in rows) != 1:
            return []
        return [t for t in rows
                if (not scope or scope == t["Session"]) and str(t["BlockId"]) != own
                and not t["Retained"] and t["Session"].casefold() != "mint-retained"]

    def preview(self):
        self.panel.check_files()
        _, _, data, script = self.entries[self.index]
        first = self.selected[0]
        options = self.panel.options
        client = Mint(options["Profile"], Path(options["Executable"]))
        plan = dict(version=1, profile=client.profile,
                    session={"id": first["SessionId"], "name": first["Session"]},
                    blocks=[t["BlockId"] for t in self.selected], snippets=data.get("snippets", {}),
                    steps=_invoke(LUAU, script) if script else data["steps"])
        preview = client.run(plan)
        # Keep the exact expanded steps. Never re-evaluate Luau on confirmation.
        return client, plan, preview

    def apply(self, review):
        self.panel.check_files()
        client, plan, preview = review
        result = client.run(plan, apply=preview["approval"], cancel=self.cancel)
        sent = sum(row["status"] == "sent" for row in result["results"])
        captured = sum(row["status"] == "captured" for row in result["results"])
        detail = f"已确认发送 {sent} 次 · 已采集 {captured} 次"
        uncertain = [r for r in result["results"] if r["status"] == "unknown"]
        if uncertain:
            row = uncertain[0]
            return (f"{detail} · {len(uncertain)} 次未收到回执。"
                    f"第 {row['step'] + 1} 步 · #{row['block']} 可能已经执行，请先核对终端，勿直接重试。")
        if result["ok"]:
            return detail
        return detail + " · 已中止，请先检查各终端。已发送的输入无法撤销。"

    def dispatch(self, event):
        if event == "snippet-refresh":
            self.refreshed()
            self.panel.refresh()
            return
        for i in range(len(self.entries)):
            if event == f"snippet-item-{i}":
                self.index = i
                self.refreshed()
                return
        if self.index is None:
            return
        for t in self.targets():
            if event == f"snippet-target-{t['BlockId']}":
                self.review = None
                if t in self.selected:
                    self.selected.remove(t)
                else:
                    require(len(self.selected) < 16, "最多选择 16 个终端。")
                    require(not self.selected or t["SessionId"] == self.selected[0]["SessionId"],
                            "请选择同一个会话下的终端。")
                    self.selected.append(t)
                return
        if event == "snippet-preview" and self.selected:
            self.review = None
            self.generation += 1
            self.panel.submit(self.preview)
            self.panel.job = "snippet-preview"
        elif self.review and event == f"snippet-apply-{self.generation}":
            self.cancel.clear()
            review, self.review = self.review, None
            self.panel.submit(self.apply, review)
            self.panel.job = "snippet-send"

    def view(self, main, controls, button, line, choices):
        from mint_block import ui

        if not self.entries:
            main.append(line("在清单中指定 snippets 文件，即可选择片段或 Luau 脚本。", "empty"))
            return
        main.append(choices([button(f"{session or '全局'} · {name}", f"snippet-item-{i}", on=self.index == i)
                             for i, (session, name, _, _) in enumerate(self.entries)], "snippets"))
        if self.index is None:
            return
        main.append(line("选择同一会话内的终端。请先确认提示符和待输入内容。", "notice"))
        if not self.targets():
            main.append(line("没有符合条件的终端，请检查会话后刷新。", "no-targets"))
            controls.append(button("刷新列表", "snippet-refresh"))
            return
        main.append(choices([button(f"{t['Session']} · #{t['BlockId']} · {Path(t['Program']).name}",
                                    f"snippet-target-{t['BlockId']}", on=t in self.selected)
                             for t in self.targets()], "targets"))
        controls.append(button("刷新列表", "snippet-refresh"))
        if self.review:
            _, _, info = self.review
            for block, p in info["processes"].items():
                main.append(line(f"#{block} · {p['foreground_name']} · PID {p['foreground']}", f"proc-{block}"))
            for i, action in enumerate(info["actions"]):
                op = "采集屏幕" if action["op"] == "capture" else ("输入并回车" if action["enter"] else "仅输入")
                main.append(line(f"{i+1} · {op}", f"step-{i}", "strong"))
                if "text" in action:
                    main.append(ui.code(action["text"], key=f"text-{i}", wrap=True))
            controls.append(button("确认执行", f"snippet-apply-{self.generation}", variant="primary"))
        elif self.selected:
            controls.append(button("预览步骤", "snippet-preview", variant="primary"))
