"""Preview live terminal transfers in the Mint terminal management view."""
from __future__ import annotations

import os
from collections import Counter
from pathlib import PureWindowsPath
from typing import NamedTuple

HOLDING = "Mint-Retained"


class Destination(NamedTuple):
    name: str
    session: int | None
    retain: bool = False


def sources(rows, profile, pane):
    # TERN_PANE identifies the Surface host. Fail closed if its identity is
    # unavailable or the list is not from the requested profile.
    counts = Counter(row["BlockId"] for row in rows)
    if not pane or counts[pane] != 1 or any(row["Profile"] != profile for row in rows):
        return []
    return [row for row in rows if row["BlockId"] != pane and counts[row["BlockId"]] == 1]


def destinations(rows, source):
    sessions = dict.fromkeys((row["Session"], row["SessionId"]) for row in rows if row["Session"])
    names = Counter(name.casefold() for name, _ in sessions)
    holding = HOLDING.casefold()
    if not source["Retained"] and not names[holding]:
        # The holding session may not exist yet, or contain only its marker.
        yield Destination(HOLDING, None, True)
    for name, session in sessions:
        if session == source["SessionId"] or names[name.casefold()] != 1:
            continue
        if name.casefold() == holding:
            if not source["Retained"] and any(row["Retained"] and row["SessionId"] == session for row in rows):
                yield Destination(name, session, True)
        elif name.strip() and name.isprintable():
            yield Destination(name, session)


def transfer(options, pane, source, target):
    from mint_runtime import invoke

    rows = invoke(options, "terminals", Action="List")
    if (source not in sources(rows, options["Profile"], pane)
            or target not in destinations(rows, source)):
        raise ValueError("终端或目标会话已变更。请刷新列表后重新选择。")

    action = {"Action": "Retain"} if target.retain else {"Action": "Move", "Session": target.name}
    block = source["BlockId"]
    result = invoke(options, "terminals", BlockId=block, **action)
    after = result[0] if len(result) == 1 else {}
    if (after.get("Profile") != options["Profile"] or after.get("BlockId") != block
            or after.get("Session") != target.name or after.get("Retained") != target.retain
            or after.get("SessionId") in (None, source["SessionId"])
            or (target.session is not None and after["SessionId"] != target.session)):
        raise ValueError("无法确认迁移结果。请刷新列表，核对终端位置后再操作。")
    verb = "保留" if target.retain else "迁移"
    return f"终端 #{block} 已{verb}至 {target.name}。"


def title(row):
    program = PureWindowsPath(row["Program"]).name or "Shell"
    retained = " · 已保留" if row["Retained"] else ""
    name = row["Session"] or "未命名会话"
    if not name.isprintable():
        name = repr(name)
    return f"{name} · {program} #{row['BlockId']}{retained}"


class Transfer:
    def __init__(self, panel, spec, definition):
        self.panel = panel
        pane = os.environ.get("TERN_PANE", "")
        self.pane = int(pane) if pane.isdecimal() and len(pane) <= 20 else None
        self.generation = 0
        self.refreshed()

    def refreshed(self):
        self.source = self.target = None
        self.events = {}
        self.generation += 1

    def dispatch(self, event):
        if event == "refresh":
            self.refreshed()
            self.panel.refresh()
            return
        if event not in self.events:
            return
        # Consume the entire rendered set, including any queued double-clicks.
        kind, value = self.events[event]
        source, target = self.source, self.target
        self.refreshed()
        if kind == "source":
            self.source = value
        elif kind == "target":
            self.source, self.target = source, value
        elif kind == "confirm":
            self.panel.submit(transfer, self.panel.options.copy(), self.pane, source, target)

    def view(self, main, controls, button, line, choices):
        self.events = {}

        def choice(text, key, kind, value=None, **kwargs):
            event = f"transfer-{self.generation}-{key}"
            self.events[event] = kind, value
            return button(text, event, **kwargs)

        rows = self.panel.sections["terminals"]
        items = sources(rows, self.panel.options["Profile"], self.pane)
        controls.append(button("刷新列表", "refresh"))
        if not items:
            if rows and not any(row["BlockId"] == self.pane for row in rows):
                main.append(line("无法识别当前视图，终端列表只读。", "readonly"))
                for i, row in enumerate(rows):
                    main.append(line(title(row), f"readonly-{i}"))
            else:
                main.append(line("当前没有其他可迁移的终端。", "empty"))
            return

        main.append(line(f"选择终端 · {len(items)}", "count", "strong"))
        main.append(choices([
            choice(title(row), f"source-{i}", "source", row.copy(), on=row == self.source)
            for i, row in enumerate(items)
        ], "sources"))
        if self.source is None:
            return
        source = self.source
        main.append(line(source["Cwd"], "cwd"))
        controls.append(choice("取消", "cancel", "cancel"))
        buttons = []
        for i, target in enumerate(destinations(rows, source)):
            text = "保留终端" if target.retain else f"移至 {target.name}"
            key = "retain" if target.retain else f"move-{i}"
            buttons.append(choice(text, key, "target", target, on=target == self.target))
        if not buttons:
            main.append(line("请先打开另一个有普通终端标签的会话。", "no-target"))
            return
        main.append(choices(buttons, "destinations"))
        if self.target is None:
            return
        main.append(line(f"{title(source)} → {self.target.name}", "preview", "strong"))
        if self.target.retain:
            main.append(line("终端将继续运行。请保持保留会话和标记标签打开。", "notice"))
            confirm = "确认保留"
        else:
            main.append(line("将原终端移到目标会话的新标签并切换焦点。", "notice"))
            confirm = "确认迁移"
        controls.append(choice(confirm, "confirm", "confirm", variant="primary"))
