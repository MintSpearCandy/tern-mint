"""Browse a saved Mint SSH connection in its own Tern Surface."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Lock

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mint_block import console_utf8, tern_sdk, ui, unique
from mint_sftp import Browser, PAGE, pinned_directory, reason, safe_name


def arguments(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--downloads", required=True, type=Path)
    parser.add_argument("client", type=Path)
    parser.add_argument("--expected-sha256", required=True)
    parser.add_argument("catalog", type=Path)
    parser.add_argument("id")
    return parser.parse_args(argv)


def local(path):
    return (path.is_absolute() and len(path.drive) == 2 and path.drive[1] == ":"
            and all(map(safe_name, path.parts[1:])))


def endpoint(args):
    # The native picker prepares a single-host snapshot. Show only the
    # endpoint bound to that digest, which mint-ssh checks on every request.
    if not local(args.client) or args.client.name.lower() != "mint-ssh.exe" or not local(args.catalog):
        raise ValueError
    with args.catalog.open("rb") as source:
        data = source.read(1024 * 1024 + 1)
    if len(data) > 1024 * 1024 or hashlib.sha256(data).hexdigest() != args.expected_sha256:
        raise ValueError
    rows = json.loads(data.decode("utf-8"), object_pairs_hook=unique)
    if not isinstance(rows, list) or len(rows) != 1 or rows[0]["id"] != args.id:
        raise ValueError
    row = rows[0]
    host, user, port = row["host"], row["user"], row["port"]
    if (not all(isinstance(s, str) and s and s.isprintable() for s in (host, user))
            or type(port) is not int or not 1 <= port <= 65535):
        raise ValueError
    if ":" in host:
        host = f"[{host}]"
    return f"{user}@{host}:{port}", row["prompt"] is False


class Files(Browser):
    """One worker owns the browser snapshot until its operation settles."""

    def __init__(self, args, pool):
        try:
            host, enabled = endpoint(args)
        except (OSError, ValueError, KeyError, TypeError, RecursionError):
            host, enabled = "", False
        destination = args.downloads if local(args.downloads) else None
        command = [str(args.client), "--expected-sha256", args.expected_sha256, str(args.catalog), args.id]
        super().__init__(self, host, destination, command)
        self.pool = pool
        self.lock = Lock()
        self.closed = False
        self.process = self.pending = None
        self.actions = {}
        self.revision = 0
        self.enabled = enabled
        self.message = ""
        if not host:
            self.message = "连接信息无效或已变更。请重新选择连接。"
        elif not enabled:
            self.message = "SFTP 仅支持无口令密钥，无法交互输入密码或密钥口令。"
        else:
            self.refresh(())

    def close(self):
        # Serialize shutdown with process creation, including a queued refresh.
        with self.lock:
            self.closed = True
            if self.process is not None:
                self.process.kill()

    def request(self, *operation):
        with self.lock:
            if self.closed:
                raise ValueError("已取消。")
            child = self.process = subprocess.Popen(
                [*self.command, *operation], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
        try:
            with child:
                try:
                    data, _ = child.communicate(timeout=30 if operation[0] == "list-json" else 120)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.communicate()
                    raise ValueError("SFTP 请求超时，请检查连接并刷新。") from None
                if child.returncode:
                    raise ValueError("请求失败，请核对连接、指纹、无口令密钥和文件权限。")
                return data
        finally:
            with self.lock:
                self.process = None

    def submit(self, operation, *args):
        self.message = "正在读取目录…" if operation == self.load else "正在下载…"
        self.pending = self.pool.submit(operation, *args)

    def poll(self):
        if not self.pending or not self.pending.done():
            return False
        try:
            self.message = self.pending.result()
        except ValueError as error:
            self.message = str(error)
        except (OSError, subprocess.SubprocessError):
            self.message = "无法访问客户端或本机下载目录，请检查路径和权限。"
        self.pending = None
        return True

    def click(self, action):
        if self.pending or self.closed or action not in self.actions:
            return
        event = self.actions[action]
        self.actions.clear()
        self.message = ""
        if event == "sftp-folder" and self.destination:
            try:
                with pinned_directory(self.destination):
                    os.startfile(self.destination, "explore")
            except (OSError, ValueError):
                self.message = "无法打开本机下载目录，请检查路径和权限。"
            return
        self.dispatch(event)

    def view(self):
        # Bind confirmations to the exact selection shown in this render.
        self.revision += 1
        self.actions.clear()

        def button(label, event, disabled=False, **props):
            action = f"{self.revision}.{event}"
            if not disabled:
                self.actions[action] = event
            return ui.button(label, key=event, role="files." + event, actions={"click": action},
                             disabled=disabled, **props)

        def line(value, key, style="muted"):
            return ui.text([ui.span(value, style)], key=key, wrap="char")

        main = [line(self.host or "SFTP", "host", "strong")]
        dock, controls = [], []
        current = None if self.pending else self.current
        start = self.page * PAGE
        if self.enabled and not self.pending:
            nav = []
            if current and current.parts:
                nav.append(button("上一级", "sftp-up"))
            nav.append(button("刷新", "sftp-refresh"))
            if current:
                if start:
                    nav.append(button("上一页", "sftp-prev"))
                if start + PAGE < len(current.items):
                    nav.append(button("下一页", "sftp-next"))
                if len(current.items) > PAGE:
                    nav.append(line(f"{self.page + 1} / {(len(current.items) + PAGE - 1) // PAGE}", "page"))
                main.append(line("/".join(current.parts) or ".", "path"))
            main.append(ui.row(*nav, key="nav", gap="sm", wrap=True))
        if current:
            main.append(ui.rule(key="divider"))
            if current.truncated:
                main.append(line("目录未完整显示，最多列出 200 项。", "truncated"))
            elif not current.items:
                main.append(line("此目录为空。", "empty"))
            for i, item in enumerate(current.items[start:start + PAGE]):
                blocked = reason(item)
                label = item.name + ("/" if item.kind == "dir" else "")
                if blocked:
                    label += f" · {blocked}"
                elif item.kind == "file":
                    label += f" · {item.size:,} 字节"
                main.append(ui.row(button(label, f"sftp-row-{i}", bool(blocked), variant="quiet",
                                          on=item == self.selected), key=f"row-{i}"))
            if self.selected:
                item = self.selected
                remote = "/".join((*current.parts, item.name))
                dock.append(line(f"远端  {remote} · {item.size:,} 字节", "source", "strong"))
                if self.destination:
                    dock.append(line(f"本机  {self.destination / item.name}", "target"))
                    controls.append(button("确认下载新文件", "sftp-download", variant="primary"))
                else:
                    dock.append(line("仅浏览。下载目录必须是本机绝对路径。", "notice"))
        if self.message:
            dock.append(ui.text(self.message, key="status", role="files.status", wrap="char"))
        if self.enabled and self.destination and not self.pending:
            controls.append(button("打开下载目录", "sftp-folder", variant="quiet"))
        controls.append(ui.button("关闭", key="close", role="files.close", variant="quiet",
                                  actions={"click": "close"}))
        dock.append(ui.row(*controls, key="controls", gap="sm", wrap=True))
        return {"main": main, "dock": dock}


def run(session, surface, panel):
    try:
        surface.render(panel.view())
        while not surface.closed:
            event = session.poll(0.12 if panel.pending else None)
            if (surface.closed or session.closed or getattr(session, "_eof", False)
                    or (event is None and not panel.pending)
                    or (isinstance(event, tern_sdk.Key) and event.name in ("escape", "q"))):
                break
            clicked = isinstance(event, tern_sdk.ActionEvent) and event.sf == surface.id
            if clicked:
                if event.act == "close":
                    break
                panel.click(event.act)
            if panel.poll() or clicked:
                surface.render(panel.view())
    finally:
        panel.close()


def main():
    args = arguments(sys.argv[1:])
    with console_utf8(), ThreadPoolExecutor(1) as pool:
        session = tern_sdk.connect(app="mint-files")
        if session is None:
            print("请在支持 Surface 的 Mint 终端中打开 SFTP。")
            return
        with session, session.open("files", mode="screen", title="SFTP", font="sans", keep=False) as surface:
            run(session, surface, Files(args, pool))


if __name__ == "__main__":
    main()
