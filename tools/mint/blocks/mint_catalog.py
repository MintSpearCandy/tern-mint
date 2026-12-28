"""Grouped, opt-in SSH, RDP, device and native endpoint launchers."""
from __future__ import annotations

import ctypes
import ipaddress
import json
import os
import re
import stat
from dataclasses import dataclass, replace
from pathlib import Path
from urllib.parse import urlsplit

from mint_block import ui
from mint_sftp import Browser, safe_name

TOOLS = Path(__file__).resolve().parents[1]
PAGE = 10
LABELS = {
    "ssh": ("SSH", "新建 SSH 终端"),
    "rdp": ("远程桌面", "打开远程桌面窗口"),
    "tcp": ("TCP", "连接并接收"),
    "serial": ("串口", "打开串口并接收"),
    "web": ("网页", "打开网页"),
    "sqlite": ("SQLite", "只读打开数据库"),
}


def text(value):
    if not isinstance(value, str) or not value.strip() or not value.isprintable() or len(value) > 1024:
        raise ValueError("连接字段需要非空、可显示的文字。")
    return value


def number(value, low=1, high=65535):
    if type(value) is not int or not low <= value <= high:
        raise ValueError(f"连接参数应为 {low} 到 {high} 的整数。")
    return value


def numeric_host(value):
    return all(re.fullmatch(r"(?:0[xX][0-9a-fA-F]+|[0-9]+)", s) for s in value.rstrip(".").split("."))


def host(value, *, rdp=False):
    value = text(value)
    if len(value) <= 253 and not numeric_host(value) and all(
        re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?", s) for s in value.split(".")
    ):
        return value
    if "%" in value or (rdp and ":" in value):
        raise ValueError("主机地址无效。")
    return str(ipaddress.ip_address(value))


def local_path(value):
    path = Path(text(value))
    if not re.match(r"^[A-Za-z]:[\\/]", value) or ":" in value[2:] or ".." in path.parts:
        raise ValueError("请使用本机绝对路径。")
    return path


def address(name, port):
    return f"[{name}]:{port}" if ":" in name else f"{name}:{port}"


@dataclass(frozen=True)
class Entry:
    group: str
    name: str
    kind: str
    source: Path
    target: str
    detail: str
    args: tuple[str, ...] = ()
    identity: Path | None = None
    prompt: bool = False


def parse_entry(source, row, section):
    if not isinstance(row, dict):
        raise ValueError("请检查连接记录。")
    name, group = text(row["id"]), text(row["group"])
    if len(group) > 128 or group.count("/") > 7 or not re.fullmatch(r"[A-Za-z0-9_.-]{1,63}", name) or any(
        not s.strip() or s in (".", "..") or "\\" in s or s != s.strip() for s in group.split("/")
    ):
        raise ValueError("连接 ID 或分组路径无效。")
    kind = "ssh" if section == "ssh" else text(row["type"]).lower()
    allowed = {
        "ssh": {"host", "port", "user", "identity", "fingerprint", "tasks", "prompt"},
        "rdp": {"type", "host", "port"},
        "serial": {"type", "port", "baud", "receiveMs"},
        "tcp": {"type", "host", "port", "receiveMs"},
        "web": {"type", "url"},
        "sqlite": {"type", "path"},
    }
    if (section == "endpoints" and kind not in ("web", "sqlite")) or (
        section == "items" and kind not in ("rdp", "serial", "tcp")
    ):
        raise ValueError("请检查连接类型和所属目录。")
    if row.keys() - {"id", "group"} - allowed[kind]:
        raise ValueError("连接包含不支持的字段。请勿保存密码或发送指令。")
    common = group, name, kind, source
    if kind == "ssh":
        tasks = row.get("tasks", {})
        if not re.fullmatch(r"[A-Za-z0-9_.-]+(?:/[A-Za-z0-9_.-]+)*", group) or not isinstance(tasks, dict) or any(
            not re.fullmatch(r"[A-Za-z0-9_.-]+", k) or not isinstance(v, str) for k, v in tasks.items()
        ):
            raise ValueError("请检查 SSH 清单中的分组和任务格式。")
        pin = text(row["fingerprint"])
        if not re.fullmatch(r"SHA256:[A-Za-z0-9+/]{43}", pin) or type(row.get("prompt", False)) is not bool:
            raise ValueError("请核对 SSH 主机指纹和密钥提示设置。")
        who = text(row["user"])
        endpoint = address(host(row["host"]), number(row["port"]))
        key = local_path(row["identity"])
        return Entry(*common, f"主机 {endpoint} · 用户 {who}", f"新建独立连接 · 主机指纹 {pin}",
                     (str(source), name), key, row.get("prompt", False))
    if kind == "rdp":
        server, port = host(row["host"], rdp=True), number(row.get("port", 3389))
        return Entry(*common, address(server, port), "在独立窗口中核对地址并点击 Connect 后才会连接。",
                     ("-Server", server, "-Port", str(port)))
    if kind in ("tcp", "serial"):
        ms = number(row.get("receiveMs", 3000), 10, 60000)
        if kind == "tcp":
            ip, port = text(row["host"]), number(row["port"])
            if "%" in ip:
                raise ValueError("请使用不带区域标识的 IP 地址。")
            ip = str(ipaddress.ip_address(ip))
            target = address(ip, port)
            args = ("-TcpAddress", ip, "-TcpPort", str(port))
        else:
            device = text(row["port"]).upper()
            if not re.fullmatch(r"COM[1-9][0-9]{0,3}", device):
                raise ValueError("请指定有效的 COM 端口。")
            baud = number(row.get("baud", 115200), 50, 4000000)
            target = f"{device} · {baud} baud · 8N1"
            args = ("-SerialPort", device, "-BaudRate", str(baud))
        return Entry(*common, target, f"仅接收 · 最长 {ms} 毫秒 · 不发送数据", (*args, "-ReceiveMs", str(ms)))
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9._-]{0,62}", name):
        raise ValueError("端点 ID 必须以英文字母开头。")
    if kind == "web":
        url = text(row["url"])
        parts = urlsplit(url)
        if parts.scheme not in ("http", "https") or not parts.hostname or re.search(r"[\s\\?#@]", url):
            raise ValueError("网页仅支持不含凭据、查询或片段的 HTTP 和 HTTPS 地址。")
        if parts.port is not None:
            number(parts.port)
        if numeric_host(parts.hostname):
            ipaddress.IPv4Address(parts.hostname)
        return Entry(*common, url, "在当前默认窗口的浏览器 Block 中打开。")
    raw = text(row["path"])
    db = local_path(raw if Path(raw).anchor else str(source.parent / raw))
    if db.suffix.lower() not in (".sqlite", ".sqlite3", ".db"):
        raise ValueError("请指定 SQLite 数据库文件。")
    return Entry(*common, str(db), "在新标签中只读打开已有数据库。")


def command(entry, executable, expected=None, operation=("shell",)):
    if entry.kind == "ssh":
        relative = Path("ssh/target/debug/mint-ssh.exe")
        client = TOOLS / relative
        if not client.is_file():
            client = Path(executable).resolve().parents[2] / "tools/mint" / relative
        if not client.is_file():
            raise ValueError("找不到配套的 mint-ssh.exe。请使用包含 SSH 的 Mint 包。")
        key = entry.identity
        if ctypes.windll.kernel32.GetDriveTypeW(key.anchor) == 4:
            raise ValueError("SSH 密钥必须位于本机驱动器。")
        for part in (*reversed(key.parents), key):
            if part.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
                raise ValueError("密钥路径不支持链接。")
        if not key.is_file():
            raise ValueError("找不到本机 SSH 密钥文件。")
        if not expected:
            raise ValueError("无法确认 SSH 主机清单，请重新打开工作台。")
        return [str(client), "--expected-sha256", expected, *entry.args, *operation]
    shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
    if entry.kind == "rdp":
        return [str(shell), "-NoProfile", "-STA", "-File", str(TOOLS / "Start-MintRdp.ps1"), *entry.args]
    return [str(shell), "-NoProfile", "-NonInteractive", "-File", str(TOOLS / "Invoke-MintDevice.ps1"),
            *entry.args]


class Catalog:
    def __init__(self, panel, spec, definition):
        self.panel = panel
        self.rows = []
        self.group = ""
        self.page = 0
        self.selected = None
        self.browser = None
        self.download_dir = None
        if "connections" not in spec:
            return
        path, catalog = definition(spec["connections"])
        if not isinstance(catalog, dict) or set(catalog) - {"ssh", "endpoints", "items", "downloadDir"}:
            raise ValueError("连接目录仅支持 ssh、endpoints、items 和 downloadDir。")
        if "downloadDir" in catalog:
            self.download_dir = local_path(catalog["downloadDir"])
            if len(self.download_dir.parts) < 2 or not all(map(safe_name, self.download_dir.parts[1:])):
                raise ValueError("请为 downloadDir 指定本机专用下载目录。")
        seen = set()
        for section in ("ssh", "endpoints", "items"):
            if section not in catalog:
                continue
            source, rows = (path, catalog[section]) if section == "items" else definition(catalog[section])
            if not isinstance(rows, list) or len(rows) + len(self.rows) > 128:
                raise ValueError("请提供连接列表，合计不超过 128 项。")
            if section == "endpoints":
                from workbench import invoke

                # Use the same URL parser for the preview and the browser.
                # Listing the whole catalog once keeps this local even for large groups.
                entries = invoke(panel.options, "endpoints", Catalog=str(source),
                                 ExpectedSha256=panel.digest(source))
                targets = {entry["Id"]: entry["Target"] for entry in entries}
            for row in rows:
                item = parse_entry(source, row, section)
                if item.kind == "web":
                    item = replace(item, target=targets[item.name])
                if item.name.casefold() in seen:
                    raise ValueError("连接 ID 重复。请为每个目标指定不同的 ID。")
                seen.add(item.name.casefold())
                self.rows.append(item)
        self.rows.sort(key=lambda r: (r.group.casefold(), r.name.casefold()))
        self.groups = sorted({"/".join(r.group.split("/")[:i]) for r in self.rows
                              for i in range(1, len(r.group.split("/")) + 1)})

    def filtered(self):
        return [i for i, r in enumerate(self.rows)
                if not self.group or r.group == self.group or r.group.startswith(self.group + "/")]

    def launch(self, entry):
        from workbench import invoke

        self.panel.check_files()
        options = self.panel.options
        if entry.kind in ("web", "sqlite"):
            opened = invoke(options, "endpoints", Catalog=str(entry.source), Id=entry.name,
                            ExpectedSha256=self.panel.digest(entry.source))
            block = opened[0]["BlockId"]
        else:
            args = command(entry, options["Executable"], self.panel.digest(entry.source))
            # Send an argv to the profile's daemon. Never paste shell text
            # into a user's active terminal, and never reuse a transport.
            words = ["new", "tab", "--cwd", str(TOOLS), "--keep-open", "--json", "--direct", "--", *args]
            raw = invoke(options, "cli", TernArgs=words, Capture=True)
            block = json.loads(raw[0])["block"]
        return f"已打开 {entry.name} · Block {block}，请在对应窗口查看连接结果。"

    def dispatch(self, event):
        if not self.rows:
            return
        if self.browser is not None:
            if event == "sftp-back":
                self.browser = None
            else:
                self.browser.dispatch(event)
            return
        if event == "sftp-open" and self.selected is not None:
            entry = self.rows[self.selected]
            if entry.kind == "ssh" and not entry.prompt:
                self.browser = Browser(self.panel, entry, self.download_dir, command)
                self.browser.refresh(())
            return
        if event == "catalog-all":
            self.group, self.page, self.selected = "", 0, None
            return
        for i, group in enumerate(self.groups):
            if event == f"catalog-group-{i}":
                self.group, self.page, self.selected = group, 0, None
                return
        visible = self.filtered()
        if event == "catalog-prev" and self.page:
            self.page -= 1
            self.selected = None
            return
        if event == "catalog-next" and (self.page + 1) * PAGE < len(visible):
            self.page += 1
            self.selected = None
            return
        for i in visible[self.page * PAGE:(self.page + 1) * PAGE]:
            if event == f"catalog-item-{i}":
                self.selected = i
                return
            if event == f"catalog-open-{i}" and self.selected == i:
                self.selected = None
                self.panel.submit(self.launch, self.rows[i])
                return

    def view(self, main, controls, button, line, choices):
        if self.browser is not None:
            self.browser.view(main, controls, button, line, choices)
            return
        if not self.rows:
            main.append(line("尚未配置连接。请在工作台 JSON 中用 connections 指定本地连接目录。", "catalog-help"))
            return
        filters = [button("全部", "catalog-all", on=not self.group)]
        for i, group in enumerate(self.groups):
            if group.rpartition("/")[0] == self.group or (self.group + "/").startswith(group + "/"):
                filters.append(button(group.split("/")[-1], f"catalog-group-{i}", on=self.group == group))
        main.append(choices(filters, "catalog-groups"))
        visible = self.filtered()
        main.append(line(f"{self.group or '全部分组'} · {len(visible)} 个连接", "catalog-count", "strong"))
        selectors = []
        for i in visible[self.page * PAGE:(self.page + 1) * PAGE]:
            row = self.rows[i]
            selectors.append(button(f"{row.name} · {LABELS[row.kind][0]}", f"catalog-item-{i}", on=i == self.selected))
        main.append(choices(selectors, "catalog-items"))
        if self.selected is not None:
            entry = self.rows[self.selected]
            main.append(ui.code(entry.target, key="catalog-target", wrap=True, role="desk.catalog-target"))
            main.append(line(f"{entry.group} · {entry.detail}", "catalog-detail"))
            controls.append(button(LABELS[entry.kind][1], f"catalog-open-{self.selected}", variant="primary"))
            if entry.kind == "ssh":
                if entry.prompt:
                    main.append(line("SFTP 浏览仅支持免口令密钥。", "sftp-prompt"))
                else:
                    controls.append(button("浏览 SFTP", "sftp-open"))
        else:
            main.append(line("选择连接以预览目标。预览不会发起连接。", "catalog-preview"))
        if self.page:
            controls.append(button("上一页", "catalog-prev"))
        if (self.page + 1) * PAGE < len(visible):
            controls.append(button("下一页", "catalog-next"))
