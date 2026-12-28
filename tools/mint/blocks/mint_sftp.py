"""Opt-in SFTP browsing and create-only downloads for the Windows Surface."""
from __future__ import annotations

import ctypes
import json
import re
import stat
import subprocess
import tempfile
from contextlib import ExitStack, contextmanager
from ctypes import wintypes
from dataclasses import dataclass
from pathlib import Path

from mint_block import unique

LIMIT = 64 * 1024 * 1024
PAGE = 8


def safe_name(name):
    """Use a single unambiguous Win32 component, never an ADS or DOS device."""
    return (isinstance(name, str) and 0 < len(name) <= 255 and name.isprintable()
            and name == name.strip() and not name.endswith(".")
            and not re.search(r'[<>:"/\\|?*]', name)
            and not re.fullmatch(r"CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[0-9¹²³]",
                                 name.partition(".")[0].rstrip().upper()))


@contextmanager
def pinned_directory(folder):
    """Refuse links and keep each ancestor open without FILE_SHARE_DELETE."""
    kernel = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel.GetDriveTypeW.argtypes = [wintypes.LPCWSTR]
    if kernel.GetDriveTypeW(folder.anchor) not in (2, 3, 6):
        raise ValueError("下载目录必须位于本机驱动器。")
    kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                                   wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
    kernel.CreateFileW.restype = wintypes.HANDLE
    kernel.CloseHandle.argtypes = [wintypes.HANDLE]
    with ExitStack() as locks:
        for part in (*reversed(folder.parents), folder):
            # OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT.
            handle = kernel.CreateFileW(str(part), 0x80, 3, None, 3, 0x02200000, None)
            if handle == wintypes.HANDLE(-1).value:
                raise ValueError("无法访问下载目录，请检查目录和权限。")
            locks.callback(kernel.CloseHandle, handle)
            info = part.lstat()
            if info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT or not stat.S_ISDIR(info.st_mode):
                raise ValueError("下载目录不能包含链接或重定向。")
        yield


@dataclass(frozen=True)
class Item:
    name: str
    kind: str
    size: int | None


@dataclass(frozen=True)
class Listing:
    parts: tuple[str, ...]
    items: tuple[Item, ...]
    truncated: bool


def listing(parts, raw):
    try:
        data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
        rows, truncated = data["entries"], data["truncated"]
        if type(truncated) is not bool or not isinstance(rows, list) or len(rows) > 200:
            raise ValueError
        entries = []
        names = set()
        for row in rows:
            name, kind, size = row["name"], row["kind"], row["size"]
            if (not isinstance(name, str) or not name or name in (".", "..") or name in names
                    or not name.isprintable() or "/" in name or "\\" in name
                    or kind not in ("dir", "file", "link", "other")
                    or (size is not None and (type(size) is not int or not 0 <= size < 2**64))):
                raise ValueError
            names.add(name)
            entries.append(Item(name, kind, size))
    except (KeyError, TypeError, ValueError, RecursionError):
        raise ValueError("SFTP 目录响应无效，请检查服务器与客户端版本。") from None
    entries.sort(key=lambda x: (x.kind != "dir", x.name.casefold(), x.name))
    return Listing(parts, tuple(entries), truncated)


def reason(item):
    if item.kind in ("link", "other"):
        return "不支持链接和特殊文件"
    if not safe_name(item.name):
        return "名称不适用于 Windows"
    if item.kind == "file":
        if item.size is None:
            return "大小未知"
        if item.size > LIMIT:
            return "超过 64 MiB"
    return ""


class Browser:
    def __init__(self, panel, host, destination, command):
        self.panel = panel
        self.host = host
        self.destination = destination
        self.command = command
        self.current = None
        self.page = 0
        self.selected = None

    def request(self, *operation):
        self.panel.check_files()
        args = self.command(self.host, self.panel.options["Executable"], self.panel.digest(self.host.source),
                            operation)
        try:
            return subprocess.run(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                  stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW,
                                  timeout=30 if operation[0] == "list-json" else 120, check=True).stdout
        except subprocess.TimeoutExpired:
            raise ValueError("SFTP 请求超时，请检查连接并刷新目录。") from None
        except subprocess.CalledProcessError:
            raise ValueError("SFTP 请求失败，请检查主机指纹、密钥、文件权限和客户端版本。") from None

    def refresh(self, parts):
        self.selected = None
        self.panel.submit(self.load, parts)

    def load(self, parts):
        raw = self.request("list-json", "/".join(parts) or ".")
        # Publish a complete immutable snapshot only on success. The caller
        # disables all actions until this worker has returned.
        self.current = listing(parts, raw)
        self.page = 0
        return ""

    def download(self, parts, item):
        if not self.destination or item.kind != "file" or reason(item) or not all(map(safe_name, parts)):
            raise ValueError("请选择可下载的普通文件。")
        dest = self.destination / item.name
        remote = "/".join((*parts, item.name))
        with pinned_directory(self.destination):
            try:
                dest.lstat()
            except FileNotFoundError:
                pass
            else:
                raise ValueError("本机已有同名文件或目录，未下载。")
            # Stage inside the trusted directory on the same volume. No
            # partial final name even after a timeout or a remote size change.
            with tempfile.TemporaryDirectory(dir=self.destination, prefix=".mint-") as tmp:
                stage = Path(tmp) / "payload"
                with pinned_directory(Path(tmp)):
                    self.request("get", remote, str(stage), "--max-bytes", str(LIMIT))
                    info = stage.lstat()
                    if (not stat.S_ISREG(info.st_mode) or info.st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT
                            or info.st_size != item.size):
                        raise ValueError("远端文件大小或类型已变化，未保存。请刷新目录。")
                    try:
                        # Windows rename fails if another writer won the race.
                        stage.rename(dest)
                    except FileExistsError:
                        raise ValueError("本机已有同名文件，未覆盖。") from None
        return f"已下载 {item.size:,} 字节到 {dest}"

    def dispatch(self, event):
        current = self.current
        if event == "sftp-refresh":
            self.refresh(current.parts if current else ())
        elif not current:
            return
        elif event == "sftp-up" and current.parts:
            self.refresh(current.parts[:-1])
        elif event == "sftp-next" and (self.page + 1) * PAGE < len(current.items):
            self.page += 1
            self.selected = None
        elif event == "sftp-prev" and self.page:
            self.page -= 1
            self.selected = None
        elif event == "sftp-download" and self.selected and self.destination:
            item, self.selected = self.selected, None
            self.panel.submit(self.download, current.parts, item)
        else:
            for i, item in enumerate(current.items[self.page * PAGE:(self.page + 1) * PAGE]):
                if event != f"sftp-row-{i}" or reason(item):
                    continue
                if item.kind == "dir":
                    self.refresh((*current.parts, item.name))
                else:
                    self.selected = item
                return

    def view(self, main, controls, button, line, choices):
        main.append(line(f"SFTP · {self.host.name} · {self.host.target}", "sftp-host", "strong"))
        controls.append(button("返回连接", "sftp-back"))
        controls.append(button("刷新目录", "sftp-refresh"))
        if self.panel.pending or self.current is None:
            return
        current = self.current
        nav = []
        if current.parts:
            nav.append(button("上一级", "sftp-up"))
        if self.page:
            nav.append(button("上一页", "sftp-prev"))
        start = self.page * PAGE
        if start + PAGE < len(current.items):
            nav.append(button("下一页", "sftp-next"))
        path = "/".join(current.parts) or "."
        if len(current.items) > PAGE:
            path += f"    第 {self.page + 1} / {(len(current.items) + PAGE - 1) // PAGE} 页"
        main.append(line(path, "sftp-path"))
        if nav:
            main.append(choices(nav, "sftp-nav"))
        if current.truncated:
            main.append(line("此目录只显示部分条目。", "sftp-truncated"))
        if not current.items and not current.truncated:
            main.append(line("目录为空。", "sftp-empty"))
        for i, item in enumerate(current.items[start:start + PAGE]):
            disabled = reason(item)
            label = item.name + ("/" if item.kind == "dir" else "")
            if disabled:
                label += f" · {disabled}"
            elif item.kind == "file":
                label += f" · {item.size:,} 字节"
            main.append(choices([button(label, f"sftp-row-{i}", on=item == self.selected,
                                        disabled=bool(disabled))], f"sftp-line-{i}"))
        if self.selected:
            item = self.selected
            remote = "/".join((*current.parts, item.name))
            main.append(line(f"远端  {remote} · {item.size:,} 字节", "sftp-source", "strong"))
            if self.destination:
                main.append(line(f"本机  {self.destination / item.name}", "sftp-dest"))
                controls.append(button("确认下载新文件", "sftp-download", variant="primary"))
            else:
                main.append(line("仅浏览。请在连接目录中配置 downloadDir 后重新打开此视图。", "sftp-help"))
