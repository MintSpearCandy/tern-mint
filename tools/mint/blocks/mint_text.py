"""Built-in Surface text. One isolated host process owns one launch locale."""

import json
from contextvars import ContextVar

language = ContextVar("tool_language", default="en")
LANGUAGES = ("en", "zh-Hans", "zh-Hant")

# English is also the fallback. Only host-authored templates are looked up.
_MESSAGES = {
    "Project":
        ("项目", "專案"),
    "Example":
        ("示例", "範例"),
    "Local":
        ("本机", "本機"),
    "Global":
        ("全局", "全域"),
    "Source":
        ("来源", "來源"),
    "Interactive Luau · Sandbox":
        ("交互式 Luau · 沙箱", "互動式 Luau · 沙箱"),
    "Interactive Python · No sandbox":
        ("交互式 Python · 无沙箱", "互動式 Python · 無沙箱"),
    "Runs as you without a sandbox. Only run trusted programs.":
        ("以当前用户权限运行，无沙箱。仅运行可信程序。", "以目前使用者權限執行，無沙箱。僅執行可信程式。"),
    "Luau script and arguments":
        ("Luau 脚本和参数", "Luau 指令碼與參數"),
    "Run details":
        ("运行详情", "執行詳情"),
    "Action":
        ("动作", "動作"),
    "Cancel":
        ("取消", "取消"),
    "Close":
        ("关闭", "關閉"),
    "Run":
        ("运行", "執行"),
    "Stop this process. Earlier changes may remain.":
        ("停止此进程。已完成的更改可能保留。", "停止此程序。已完成的變更可能保留。"),
    "Preview only":
        ("仅预览", "僅預覽"),
    "Read-only. Review the files and enable Run in a new tool block to continue.":
        ("只读预览。请核对文件后重新打开工具并允许运行。", "唯讀預覽。請核對檔案後重新開啟工具並允許執行。"),
    "Running":
        ("运行中", "執行中"),
    "Cancelled":
        ("已取消", "已取消"),
    "Timed out":
        ("已超时", "已逾時"),
    "Protocol error":
        ("工具通信协议错误", "工具通訊協定錯誤"),
    "Completed":
        ("已完成", "已完成"),
    "Exited with code {code}":
        ("已退出，退出码 {code}", "已結束，結束代碼 {code}"),
    "[Output clipped]":
        ("[输出已截断]", "[輸出已截斷]"),
    "Open interactive scripts through the Mint tool chooser.":
        ("请通过 Mint 工具选择器打开交互脚本。", "請透過 Mint 工具選擇器開啟互動指令碼。"),
    "Script changed. Review the file and reopen the tool.":
        ("脚本已变更。请核对文件并重新打开工具。", "指令碼已變更。請核對檔案並重新開啟工具。"),
    "Could not start · {reason}":
        ("无法启动 · {reason}", "無法啟動 · {reason}"),
    "Running · Interactive Luau":
        ("运行中 · 交互式 Luau", "執行中 · 互動式 Luau"),
    "Running · Interactive Python":
        ("运行中 · 交互式 Python", "執行中 · 互動式 Python"),
    "Could not start the managed tool process.":
        ("无法启动受管工具进程。", "無法啟動受管工具程序。"),
    "Tool progress · {percent}%":
        ("进度 · {percent}%", "進度 · {percent}%"),
    "Interactive Luau · {seconds} s · Sandbox blocks files, network, commands and terminal access.":
        ("交互式 Luau · 限时 {seconds} 秒。沙箱禁止访问文件、网络和终端，也不能执行命令。", "互動式 Luau · 限時 {seconds} 秒。沙箱禁止存取檔案、網路和終端機，也不能執行命令。"),
    "Interactive Python · {seconds} s · Runs as you without a sandbox. Mint grants no terminal access. Trust the script before running.":
        ("交互式 Python · 限时 {seconds} 秒。以当前用户权限运行，无沙箱。Mint 不授予终端权限。仅运行可信脚本。", "互動式 Python · 限時 {seconds} 秒。以目前使用者權限執行，無沙箱。Mint 不授予終端機權限。僅執行可信指令碼。"),
    "Apply": ("应用", "套用"),
    "Finish": ("完成", "完成"),
    "Tool view · Click to reply or use Tab and Enter.":
        ("工具视图 · 点击即回复，也可用 Tab 选择后按 Enter。", "工具檢視 · 按一下即回覆，也可用 Tab 選取後按 Enter。"),
    "Apply sends these choices to the script.":
        ("按「应用」将这些选项发送给脚本。", "按「套用」將這些選項傳送給指令碼。"),
    "Unapplied changes. Finish discards them.":
        ("有未应用的修改。按「完成」会放弃这些修改。", "有未套用的修改。按「完成」會放棄這些修改。"),
    "Choose once to reply to the script. This grants no Mint permissions.":
        ("点击选项即向脚本回答，不授予 Mint 权限。", "點選選項即向指令碼回答，不授予 Mint 權限。"),
    "Only this script sees your answer. It grants no Mint permissions.":
        ("仅此脚本收到回答，回答不授予 Mint 权限。", "僅此指令碼收到回答，回答不授予 Mint 權限。"),
    "No":
        ("否", "否"),
    "Yes":
        ("是", "是"),
    "Review in Snippets. Nothing was sent to a terminal.":
        ("请在终端片段中核对。尚未向终端发送内容。", "請在終端機片段中核對。尚未向終端機傳送內容。"),
    "Snippet suggestion":
        ("片段建议", "片段建議"),
    "Tool result":
        ("工具结果", "工具結果"),
    "min {low} · max {high}":
        ("最低 {low} · 最高 {high}", "最低 {low} · 最高 {high}"),
    "Tool log · 1 line":
        ("工具日志 · 1 行", "工具記錄 · 1 行"),
    "Tool log · {count} lines":
        ("工具日志 · {count} 行", "工具記錄 · {count} 行"),
    "{count} earlier omitted":
        ("已省略前 {count} 行", "已省略前 {count} 行"),
    "Duplicate field {key}":
        ("重复字段 {key}", "重複欄位 {key}"),
    "Expected 1 to 256 printable characters":
        ("请输入 1 至 256 个可打印字符", "請輸入 1 至 256 個可列印字元"),
    "Expected a list of {minimum} to {limit} entries":
        ("列表需包含 {minimum} 至 {limit} 项", "清單需包含 {minimum} 至 {limit} 項"),
    "Expected fields {fields}":
        ("需要字段 {fields}", "需要欄位 {fields}"),
    "Choose stack or pairs and regular or compact spacing.":
        ("布局请选择 stack 或 pairs，间距请选择 regular 或 compact。", "版面請選用 stack 或 pairs，間距請選用 regular 或 compact。"),
    "Group names can have up to 48 characters.":
        ("分组名最多 48 个字符。", "群組名稱最多 48 個字元。"),
    "Choose a local Python file under the definition directory":
        ("请选择工具定义目录内的本机 Python 文件", "請選擇工具定義目錄內的本機 Python 檔案"),
    "Choose a fixed program name on PATH":
        ("请指定 PATH 中的固定程序名", "請指定 PATH 中的固定程式名稱"),
    "Executable unavailable · {name}":
        ("程序不可用 · {name}", "程式無法使用 · {name}"),
    "Definition exceeds 64 KiB":
        ("工具定义超过 64 KiB", "工具定義超過 64 KiB"),
    "Unsupported tool version":
        ("不支持此工具版本", "不支援此工具版本"),
    "Invalid or duplicate identifier {name}":
        ("标识无效或重复 · {name}", "識別碼無效或重複 · {name}"),
    "Duplicate choices for {name}":
        ("选项重复 · {name}", "選項重複 · {name}"),
    "Unknown parameter {arg}":
        ("未知参数 {arg}", "未知參數 {arg}"),
    "Links are not allowed for tool folders, definitions or scripts.":
        ("工具目录、定义和脚本不能使用链接。", "工具目錄、定義和指令碼不能使用連結。"),
    "Expected a local file of at most {size} KiB · {path}":
        ("需要不超过 {size} KiB 的本地文件 · {path}", "需要不超過 {size} KiB 的本機檔案 · {path}"),
    "Choose a relative .luau script within the tool directory.":
        ("请用相对路径选择工具目录内的 .luau 脚本。", "請用相對路徑選擇工具目錄內的 .luau 指令碼。"),
    "Luau script exceeds 64 KiB.":
        ("Luau 脚本超过 64 KiB。", "Luau 指令碼超過 64 KiB。"),
    "Each action must be a JSON object.":
        ("工具动作需要 JSON 对象。", "工具動作需要 JSON 物件。"),
    "Python scripts must be in the tool directory.":
        ("Python 脚本需要在工具定义目录内。", "Python 指令碼必須位於工具定義目錄內。"),
    "Changed tool source.":
        ("工具源码已变更。", "工具原始碼已變更。"),
    "Unsupported Mint tool protocol.":
        ("不支持此 Mint 工具协议。", "不支援此 Mint 工具通訊協定。"),
    "Tool definition changed while reading.":
        ("读取时工具定义发生变化。", "讀取時工具定義已變更。"),
    "The definition, script or program changed. Reopen the tool and check the preview.":
        ("工具定义、脚本或程序已变化，请重新打开工具并核对预览。", "工具定義、指令碼或程式已變更，請重新開啟工具並核對預覽。"),
    "Choose an absolute path to a local JSON file.":
        ("请选择本地 JSON 文件的绝对路径。", "請選擇本機 JSON 檔案的絕對路徑。"),
    "Choose a JSON file on a local drive.":
        ("请选择本地磁盘上的 JSON 文件。", "請選擇本機磁碟上的 JSON 檔案。"),
    "Choose a local definition for the reviewed tool.":
        ("请选择已核对工具的本地定义文件。", "請選擇已核對工具的本機定義檔案。"),
    "The definition or script changed. Reopen the tool to review it.":
        ("定义或脚本已变更，请重新打开工具核对。", "定義或指令碼已變更，請重新開啟工具核對。"),
    "Invalid JSON · line {line}, column {column}":
        ("JSON 格式错误 · 第 {line} 行，第 {column} 列", "JSON 格式錯誤 · 第 {line} 行，第 {column} 欄"),
    "Expected UTF-8 text.":
        ("文件必须使用 UTF-8 编码。", "檔案必須使用 UTF-8 編碼。"),
    "Tool definition nested too deeply.":
        ("工具定义嵌套过深。", "工具定義巢狀層次過深。"),
    "File not found":
        ("找不到文件", "找不到檔案"),
    "Access denied":
        ("访问被拒绝", "拒絕存取"),
    "System error {code}":
        ("系统错误 {code}", "系統錯誤 {code}"),
}


def tr(message, **fields):
    translated = _MESSAGES.get(message)
    lang = language.get()
    if translated and lang in ("zh-Hans", "zh-Hant"):
        message = translated[1 if lang == "zh-Hant" else 0]
    return message.format(**fields) if fields else message


def failure(error):
    if isinstance(error, json.JSONDecodeError):
        return tr("Invalid JSON · line {line}, column {column}", line=error.lineno, column=error.colno)
    if isinstance(error, UnicodeError):
        return tr("Expected UTF-8 text.")
    if isinstance(error, RecursionError):
        return tr("Tool definition nested too deeply.")
    if isinstance(error, OSError):
        if isinstance(error, FileNotFoundError):
            reason = tr("File not found")
        elif isinstance(error, PermissionError):
            reason = tr("Access denied")
        else:
            reason = tr("System error {code}", code=getattr(error, "winerror", None) or error.errno)
        return f"{reason} · {error.filename}" if error.filename else reason
    return str(error)
