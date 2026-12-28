"""Local definition access and the bounded PowerShell bridge for Mint blocks."""
from __future__ import annotations

import ctypes
import json
import os
import stat
import subprocess
import tempfile
from pathlib import Path

TOOLS = Path(__file__).resolve().parent.parent

# Only these shipped scripts can be selected. Neither paths nor project
# arguments are spliced into a PowerShell command line.
SCRIPTS = {
    "cli": "Start-Mint.ps1",
    "terminals": "Manage-MintTerminal.ps1",
    "projects": "Open-MintProject.ps1",
    "services": "Manage-MintService.ps1",
    "endpoints": "Open-MintEndpoint.ps1",
}
BRIDGE = r"""
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
try {
    $r = $env:MINT_PANEL_REQUEST | ConvertFrom-Json
    Remove-Item Env:MINT_PANEL_REQUEST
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
            cwd=TOOLS, env={**os.environ, "MINT_PANEL_REQUEST": json.dumps(req, ensure_ascii=False)},
            stdin=subprocess.DEVNULL, stdout=out, stderr=err, creationflags=subprocess.CREATE_NO_WINDOW,
            timeout=55,
        )
        if completed.returncode:
            err.seek(0)
            raise ValueError(err.read(2000).decode("utf-8", "replace").strip() or "操作未完成，请检查当前窗口与配置。")
        out.seek(0)
        return json.load(out)


def local_bytes(path, extension=".json"):
    if not path.is_absolute() or len(path.drive) != 2 or path.suffix.lower() != extension:
        raise ValueError("请选择本机支持的文件。")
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
