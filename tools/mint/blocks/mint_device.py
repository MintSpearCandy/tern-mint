"""One short Windows serial or TCP client exchange in a Tern Surface."""
from __future__ import annotations

import argparse
import ipaddress
import os
import re
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from mint_block import console_utf8, tern_sdk, ui

# No user data on the command line. Only validated numbers, a COM name or
# numeric address, and hex digits cross into this fixed PowerShell program.
BRIDGE = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $options = @{ReceiveMs=2000; TimeoutMs=3000}
    if ($env:MINT_DEVICE_MODE -eq 'serial') {
        $options.SerialPort = $env:MINT_DEVICE_TARGET
        $options.BaudRate = [int]$env:MINT_DEVICE_NUMBER
        $options.DataBits = [int]$env:MINT_DEVICE_BITS
        $options.Parity = $env:MINT_DEVICE_PARITY
        $options.StopBits = $env:MINT_DEVICE_STOP
        $options.Handshake = $env:MINT_DEVICE_FLOW
    } else {
        $options.TcpAddress = $env:MINT_DEVICE_TARGET
        $options.TcpPort = [int]$env:MINT_DEVICE_NUMBER
    }
    if ($env:MINT_DEVICE_HEX) {
        $options.Send = $true
        $options.Hex = $env:MINT_DEVICE_HEX
    }
    & $env:MINT_DEVICE_SCRIPT @options
} catch {
    [Console]::Error.WriteLine($_.Exception.GetBaseException().Message)
    exit 1
}
"""
LIMITS = {"target": 45, "number": 7, "data": 3072}
MAX_BYTES = 1024
DISPLAY_BYTES = 2048
PARITY = {"N": "None", "O": "Odd", "E": "Even", "M": "Mark", "S": "Space"}
FLOW = {"": "None", "rtscts": "RequestToSend", "xonxoff": "XOnXOff"}


def framing(frame, flow):
    if not re.fullmatch("[5-8][NOEMS][12]", frame) or flow not in FLOW:
        raise ValueError("请检查串口帧格式和流控。")
    return frame + {"": "", "rtscts": " · RTS/CTS", "xonxoff": " · XON/XOFF"}[flow]


@dataclass(frozen=True)
class Request:
    mode: str
    target: str
    number: int
    payload: bytes
    frame: str = "8N1"
    flow: str = ""

    @property
    def endpoint(self):
        if self.mode == "serial":
            return f"{self.target} · {self.number} baud · {framing(self.frame, self.flow)}"
        host = f"[{self.target}]" if ":" in self.target else self.target
        return f"{host}:{self.number}"

    def start(self, sink):
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        return subprocess.Popen(
            [str(shell), "-NoProfile", "-NonInteractive", "-Command", BRIDGE],
            cwd=HERE.parent, stdin=subprocess.DEVNULL, stdout=sink, stderr=subprocess.STDOUT,
            shell=False, creationflags=subprocess.CREATE_NO_WINDOW,
            env={**os.environ, "MINT_DEVICE_SCRIPT": str(HERE.parent / "Invoke-MintDevice.ps1"),
                 "MINT_DEVICE_MODE": self.mode, "MINT_DEVICE_TARGET": self.target,
                 "MINT_DEVICE_BITS": self.frame[0], "MINT_DEVICE_PARITY": PARITY[self.frame[1]],
                 "MINT_DEVICE_STOP": "One" if self.frame[2] == "1" else "Two",
                 "MINT_DEVICE_FLOW": FLOW[self.flow],
                 "MINT_DEVICE_NUMBER": str(self.number), "MINT_DEVICE_HEX": self.payload.hex()},
        )


def request(mode, target, number, data="", hex_mode=False, frame="8N1", flow=""):
    framing(frame, flow)
    if mode != "serial" and (frame != "8N1" or flow):
        raise ValueError("串口参数不适用于 TCP。")
    if len(target) > LIMITS["target"] or not re.fullmatch("[0-9]{1,7}", number):
        raise ValueError("请检查目标与数字参数。")
    n = int(number)
    if mode == "serial":
        if not re.fullmatch(r"COM[1-9][0-9]{0,3}", target, re.ASCII | re.I):
            raise ValueError("请输入 COM1 到 COM9999。")
        target = target.upper()
        if not 50 <= n <= 4000000:
            raise ValueError("波特率范围为 50 到 4000000。")
    elif mode == "tcp":
        try:
            if "%" in target:
                raise ValueError
            target = str(ipaddress.ip_address(target))
        except ValueError:
            raise ValueError("请输入 IPv4 或 IPv6 地址，不带主机名或区域标识。") from None
        if not 1 <= n <= 65535:
            raise ValueError("端口范围为 1 到 65535。")
    else:
        raise ValueError("未知的连接类型。")
    if len(data) > LIMITS["data"]:
        raise ValueError("输入过长。")
    if hex_mode:
        try:
            payload = bytes.fromhex(data)
        except ValueError:
            raise ValueError("HEX 需要成对的十六进制数字，例如 41 0D 0A。") from None
    else:
        payload = data.encode("utf-8")
    if len(payload) > MAX_BYTES:
        raise ValueError(f"单次最多发送 {MAX_BYTES} 字节。")
    return Request(mode, target, n, payload, frame, flow)


def capture(sink, code):
    """Decode only the HEX column. Join chunks before decoding UTF-8."""
    sink.seek(0)
    data = bytearray()
    received = 0
    error = ""
    for line in sink:
        fields = line.split(b" ", 4)
        if len(fields) == 5 and fields[1] == b"RX" and fields[3] == b"HEX":
            received += int(fields[2])
            if len(data) < DISPLAY_BYTES:
                data.extend(bytes.fromhex(fields[4].partition(b" ASCII ")[0].decode("ascii")))
        elif fields[1:2] not in ([b"OPEN"], [b"TX"], [b"END"]):
            error = line.decode("utf-8", "replace").strip()[:500] or error
    if code:
        raise ValueError(error or f"设备脚本退出，代码 {code}。")
    return bytes(data[:DISPLAY_BYTES]), received


def units(text):
    return len(text.encode("utf-16-le")) // 2


class Panel:
    def __init__(self, mode, frame="8N1", flow=""):
        self.frame, self.flow = frame, flow
        self.mode = mode
        self.serial = mode == "serial"
        self.values = {"target": "" if self.serial else "127.0.0.1",
                       "number": "115200" if self.serial else "", "data": ""}
        self.select("target")
        self.hex_mode = False
        self.preview = self.process = None
        self.message = ""
        self.reply = b""

    def select(self, name):
        self.field = name
        self.cursor = len(self.values[name])

    @property
    def focus(self):
        return None if self.process or self.preview else "main." + self.field

    def replace(self, start, end, text, cursor):
        old = self.values[self.field]
        value = old[:start] + text + old[end:]
        if len(value) > LIMITS[self.field] or not value.isprintable():
            raise ValueError("请缩短输入并使用单行可见字符。换行可用 HEX 输入 0D 0A。")
        self.values[self.field] = value
        self.cursor = cursor
        self.message = ""
        self.reply = b""

    def edit(self, event):
        value = self.values[self.field]
        if isinstance(event, tern_sdk.EditEvent):
            if event.id != self.focus or units(value) != event.len or event.text is None:
                return
            # Native selection offsets and the resulting caret count UTF-16 units.
            raw = value.encode("utf-16-le")
            if None in (event.from_, event.to, event.cursor) or not 0 <= event.from_ <= event.to <= event.len:
                return
            start = len(raw[:2 * event.from_].decode("utf-16-le"))
            end = len(raw[:2 * event.to].decode("utf-16-le"))
            after = value[:start] + event.text + value[end:]
            cursor = len(after.encode("utf-16-le")[:2 * event.cursor].decode("utf-16-le"))
            self.replace(start, end, event.text, cursor)
            return
        key = event.name
        i = self.cursor
        if key in ("tab", "enter"):
            names = list(self.values)
            self.select(names[(names.index(self.field) + (-1 if event.shift else 1)) % len(names)])
        elif key == "left":
            self.cursor = max(0, i - 1)
        elif key == "right":
            self.cursor = min(len(value), i + 1)
        elif key == "home":
            self.cursor = 0
        elif key == "end":
            self.cursor = len(value)
        elif event.ctrl and key == "u":
            self.replace(0, len(value), "", 0)
        elif key == "backspace" and i:
            self.replace(i - 1, i, "", i - 1)
        elif key == "delete":
            self.replace(i, i + 1, "", i)
        elif event.text and not (event.ctrl or event.alt or event.meta):
            self.replace(i, i, event.text, i + len(event.text))

    def dispatch(self, event):
        act = event.act if isinstance(event, tern_sdk.ActionEvent) else None
        if self.process:
            if act == "stop":
                self.finish("已停止，设备可能已收到部分数据。")
            return
        if self.preview:
            if act == "confirm":
                reviewed, self.preview = self.preview, None
                self.start(reviewed)
            elif act == "back" or isinstance(event, tern_sdk.Key) and event.name == "escape":
                self.preview = None
            return
        if isinstance(event, tern_sdk.FocusEvent) or act == "clear":
            for name in self.values:
                if event.id == "main." + name:
                    self.select(name)
                    if act == "clear":
                        self.replace(0, len(self.values[name]), "", 0)
        elif isinstance(event, (tern_sdk.Key, tern_sdk.EditEvent)):
            self.edit(event)
        elif act in ("hex", "text"):
            self.hex_mode = act == "hex"
        elif act in ("receive", "preview"):
            self.reply = b""
            self.message = ""
            req = request(self.mode, self.values["target"], self.values["number"],
                          self.values["data"] if act == "preview" else "", self.hex_mode, self.frame, self.flow)
            if act == "receive":
                self.start(req)
            elif req.payload:
                self.preview = req
            else:
                raise ValueError("请输入要发送的内容。")

    def start(self, req):
        self.sink = tempfile.TemporaryFile()
        try:
            self.process = req.start(self.sink)
        except OSError:
            self.sink.close()
            raise
        self.active = req
        self.deadline = time.monotonic() + 15

    def poll(self):
        if not self.process:
            return False
        if self.process.poll() is not None:
            self.finish()
        elif time.monotonic() >= self.deadline:
            self.finish("操作超时，连接已关闭。")
        else:
            return False
        return True

    def finish(self, stop=None):
        if not self.process:
            return
        child, self.process = self.process, None
        with self.sink as sink:
            if stop and child.poll() is None:
                child.kill()
            code = child.wait()
            if stop:
                self.message = stop
                return
            self.reply, count = capture(sink, code)
        self.message = f"已关闭 · 发送 {len(self.active.payload)} 字节 · 接收 {count} 字节"
        if count > len(self.reply):
            self.message += f" · 仅显示前 {len(self.reply)} 字节"

    def view(self):
        def button(label, action, **props):
            return ui.button(label, key=action, role="device." + action, actions={"click": action}, **props)

        def field(name, prefix, placeholder=""):
            value = self.values[name]
            cursor = units(value[:self.cursor]) if name == self.field else None
            return ui.input(value, cursor=cursor, key=name, prefix=prefix, variant="field",
                            role="device." + name, placeholder=placeholder, clear=bool(value))

        warning = ("即使仅接收，打开串口也可能改变设备控制线。" if self.serial else
                   "TCP 明文连接，请勿发送敏感信息。")
        main = []
        if self.preview or self.process:
            req = self.preview or self.active
            main.append(ui.text([ui.span(req.endpoint, "strong")], key="endpoint"))
            if self.preview:
                main.append(ui.text(f"将发送 {len(req.payload)} 字节，随后接收 2 秒。", key="confirm"))
                main.append(ui.text([ui.span(warning, "muted")], key="warning"))
                # Keep confirmation away from the preview button, even on a double click.
                main.append(ui.row(button("返回修改", "back"), button("确认发送", "confirm", variant="primary"),
                                   key="review", gap="sm", wrap=True))
                main.append(ui.code(req.payload.hex(" ").upper(), key="bytes", wrap=True))
                actions = []
            else:
                main.append(ui.text("正在连接并收发…" if req.payload else "正在连接并接收…", key="progress"))
                actions = [button("停止", "stop")]
        else:
            main.extend([
                field("target", "串口" if self.serial else "目标 IP", "COM3" if self.serial else "127.0.0.1"),
                field("number", "波特率 · " + framing(self.frame, self.flow) if self.serial else "端口", "115200" if self.serial else "1–65535"),
                ui.row(button("文本 · UTF-8", "text", on=not self.hex_mode),
                       button("HEX", "hex", on=self.hex_mode), gap="sm", key="format"),
                field("data", "发送", "41 0D 0A" if self.hex_mode else "可选，不附加换行"),
                ui.text([ui.span(warning, "muted")], key="warning"),
            ])
            if self.message:
                main.append(ui.text(self.message, key="result", role="device.result"))
            if self.reply:
                text = self.reply.hex(" ").upper() if self.hex_mode else "".join(
                    c if c.isprintable() or c == "\n" else repr(c)[1:-1]
                    for c in self.reply.decode("utf-8", "replace"))
                main.append(ui.code(text, key="reply", wrap=True))
            actions = [button("仅接收 2 秒", "receive"), button("预览发送", "preview")]
        actions.append(button("关闭", "close", variant="quiet"))
        return {"main": main, "dock": [ui.row(*actions, gap="sm", wrap=True, key="controls")]}


def run(panel, session, surface):
    surface.render(panel.view())
    surface.focus(panel.focus)
    try:
        while not surface.closed:
            event = session.poll(0.1 if panel.process else None)
            if surface.closed or session.closed or getattr(session, "_eof", False) or (
                    event is None and not panel.process):
                break
            if isinstance(event, tern_sdk.Key) and (
                    event.name == "escape" and not panel.preview or event.ctrl and event.name == "c"):
                break
            changed = False
            focus = panel.focus
            try:
                if isinstance(event, tern_sdk.Key) or (
                    isinstance(event, (tern_sdk.ActionEvent, tern_sdk.FocusEvent, tern_sdk.EditEvent))
                    and event.sf == surface.id
                ):
                    if isinstance(event, tern_sdk.ActionEvent) and event.act == "close":
                        break
                    panel.dispatch(event)
                    changed = True
                changed = panel.poll() or changed
            except (ValueError, OSError, subprocess.SubprocessError) as error:
                panel.message = str(error)[:500]
                panel.reply = b""
                changed = True
            if changed:
                surface.render(panel.view())
                if panel.focus != focus:
                    surface.focus(panel.focus)
    finally:
        panel.finish("已关闭。")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mode", choices=("serial", "tcp"), required=True)
    parser.add_argument("--target")
    parser.add_argument("--number")
    parser.add_argument("--frame", default="8N1")
    parser.add_argument("--flow", choices=tuple(FLOW), default="")
    args = parser.parse_args()
    if (args.frame != "8N1" or args.flow) and (args.mode != "serial" or not args.target):
        parser.error("Serial settings require a serial target")
    panel = Panel(args.mode, args.frame, args.flow)
    if args.target is not None or args.number is not None:
        if not args.target or not args.number:
            parser.error("Expected both target and number")
        try:
            endpoint = request(args.mode, args.target, args.number, frame=args.frame, flow=args.flow)
        except ValueError as error:
            parser.error(str(error))
        panel.values.update(target=endpoint.target, number=str(endpoint.number))
        panel.select("data")
    with console_utf8():
        session = tern_sdk.connect(app="mint-device", features=["edit"])
        if session is None:
            print("需要支持 Surface 的 Mint 终端。")
            return
        title = "串口调试" if panel.serial else "TCP 客户端"
        with session, session.open(panel.mode, mode="screen", title=title, font="sans", keep=False) as surface:
            run(panel, session, surface)


if __name__ == "__main__":
    main()
