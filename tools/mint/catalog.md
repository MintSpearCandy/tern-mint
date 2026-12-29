# 旧清单中的连接

在 Windows 桌面版中打开**设置 → 连接 → 导入**。选择旧的 `workbench.json`，也可以直接选择连接、SSH 或端点清单。只使用自己维护的本地 UTF-8 JSON 文件，保留原有目录结构。导入前先核对目标和跳过原因。再次导入时留意冲突，只有确实需要另一份配置时才选择另存。

## 清单示例

下面的 `workbench.json` 引用同一目录中的连接清单。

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

- `hosts.json` 沿用 [SSH 主机清单](ssh/README.md) 数组。经独立渠道核对主机指纹，指定本地 Ed25519 私钥绝对路径。加密私钥可用 `"prompt": true` 在新终端输入口令。导入不会连接服务器，也不会导入或执行 SSH 任务。
- `links.json` 是 [Web 与 SQLite 端点](Open-MintEndpoint.ps1) 数组。也可以单独选择此文件导入。网页支持 HTTP 和 HTTPS，地址不能含凭据、查询或片段。SQLite 以只读模式打开已有文件，相对路径从 `links.json` 所在目录解析。例如

```json
[
  {"id": "docs", "group": "lab", "type": "web", "url": "http://127.0.0.1:8000/"},
  {"id": "data", "group": "lab/devices", "type": "sqlite", "path": "demo.db"}
]
```

## 导入后

1. 按 **Ctrl+Shift+U**，按组名或名称查找已保存的目标。核对实际地址和参数后再打开。请勿把密码、令牌或私钥内容写进清单。
2. 已登录的 SSH 终端可从文件夹按钮打开 **SFTP 文件**，复用当前连接。在两侧选择目录，核对文件名和大小后再确认传输。不要依赖旧的 `downloadDir` 字段，先检查界面显示的本机目标目录。
3. 从旧清单导入的串口和 TCP 连接保留限时只收模式。`receiveMs` 可设为 10 到 60000 毫秒，省略时接收 3000 毫秒。收完后可继续查看 HEX 和文本。新建连接默认为交互终端，会发送按键。旧版已保存的交互连接保持原状。需要只收时可修改模式或重新导入为副本。打开串口仍可能改变硬件控制线，详见[设备说明](README-MintDevice.md)。
4. 打开 RDP 配置后，按 **F** 显示或聚焦独立的 [Windows 远程桌面窗口](README-MintRdp.md)。在那里核对主机和端口，选择连接后再登录。需要在原块查看画面时，先隐藏远程桌面上的敏感信息，再在独立窗口选择 **块内只读预览**。保持窗口打开，切回原块查看。键鼠操作仍在独立窗口进行。控制块内按 **Q** 退出。RDP 配置不保存登录凭据。

清单仍可供独立脚本使用。各功能的导入方式见[迁移对照](migration.md)。
