# 工作台的连接页

从包根目录打开工作台。只使用自己维护的本地 UTF-8 JSON 文件，放在代码仓库以外的私有目录。

```powershell
./tools/mint/Start-MintWorkbench.ps1 -Profile dev -Config C:\Private\workbench.json
```

在 `workbench.json` 里加入 `connections`。未配置时，连接页显示帮助。

```json
{"connections": "connections.json"}
```

下面是 `connections.json` 示例。三部分都可省略。`ssh` 和 `endpoints` 的文件名相对于 **workbench.json 所在目录**，不能使用上级目录、网络路径或链接。若只需串口或 TCP，可删除这两个字段。

```json
{
  "ssh": "hosts.json",
  "endpoints": "links.json",
  "items": [
    {"id": "desk", "group": "lab", "type": "rdp", "host": "127.0.0.1", "port": 3389},
    {"id": "sensor", "group": "lab/devices", "type": "serial", "port": "COM7", "baud": 115200},
    {"id": "stream", "group": "lab/devices", "type": "tcp", "host": "127.0.0.1", "port": 7000, "receiveMs": 3000}
  ]
}
```

- `hosts.json` 沿用 [SSH 主机清单](ssh/README.md) 数组。经独立渠道核对主机指纹，指定本地 Ed25519 私钥绝对路径。加密私钥可用 `"prompt": true` 在新终端输入口令。每次启动都由 `mint-ssh.exe` 建立独立的 russh 会话，只请求交互式 shell。清单里的任务不会执行。
- `links.json` 是 [Web 与 SQLite 端点](Open-MintEndpoint.ps1) 数组。可与工作台的端点页共用同一文件。网页支持 HTTP 和 HTTPS，地址不能含凭据、查询或片段。SQLite 以只读模式打开已有文件，相对路径从 `links.json` 所在目录解析。例如

```json
[
  {"id": "docs", "group": "lab", "type": "web", "url": "http://127.0.0.1:8000/"},
  {"id": "data", "group": "lab/devices", "type": "sqlite", "path": "demo.db"}
]
```

## 选择与启动

1. 打开“连接”，按组名筛选该组和下级分组。每页 10 个目标，点击“全部”清除筛选。
2. 点击目标，核对实际地址和参数。网页预览显示启动器规范化后的地址。IPv4 请写完整的四段十进制地址，各段不能有多余的前导零。缩写、八进制和十六进制形式会被拒绝。预览、翻页和筛选均不联网。
3. 点击预览下方的启动按钮。新建终端成功只说明已启动命令，连接结果请查看对应标签。命令退出后保留输出，终端中不额外启动常驻 shell。

打开网页、SQLite 或 SSH 时，启动程序会在解析清单前核对整份清单与工作台预览时的 SHA-256。即使只修改空格，也请重新打开工作台核对内容。校验范围不包含数据库、私钥或网站内容。

远程桌面使用 64 位 Windows PowerShell 5.1 和系统 ActiveX 控件。打开独立窗口后仍需点击 Connect 才会连接。串口固定 8N1，默认 115200 baud。TCP 只接受 IP 地址。两者只接收，默认 3000 毫秒，可设 10 至 60000 毫秒，不支持从此页发送数据。即使不发送，打开串口也可能触发硬件状态变化。

三个来源合计最多 128 个条目，ID 不区分大小写且全局唯一。建议使用英文字母开头的短 ID，可包含数字、点、下划线和连字符，最长 63 个字符。组名区分大小写，用 `/` 分层，最多 8 层、128 个字符。SSH 组名限英文、数字、点、下划线、连字符和分隔符。请勿在配置中存放密码、令牌或私钥内容。

## 开发者离线回归

在 Windows 源码根目录运行。需要 uv 已缓存 AsyncSSH 2.25.0、有配套 ConPTY 与 SSH 程序的 Mint 包及系统远程桌面控件。把可执行文件路径改为实际包路径。

```powershell
uv run --offline --no-config --no-python-downloads --with asyncssh==2.25.0 python -I -B -X utf8 ./tools/mint/blocks/test_mint_catalog.py --executable C:\Mint\target\debug\tern.exe
```

测试用临时 Profile 和随机密钥，验证分组、预览、重复点击、配置变化、两个独立 SSH 终端、仅接收 TCP 和退出状态。SSH 与 TCP 只连接本机回环。RDP 只创建并销毁隐藏控件，串口、Web 和 SQLite 只检查参数与临时文件。
