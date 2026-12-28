# Reviewed input in the Mint panel

Open [Start-MintPanel.ps1 -View Snippets](panels.md) with `-Config`.
Use `"snippets": "snippets.json"` in a trusted manifest. Supply a
non-empty array of up to 32 named entries. Omit `session` for a global entry.
A project name must match a configured project session. The name filters visible
terminals. It does not establish that a shell is in a particular directory or
attached to the intended device.

```json
[
  {"name": "Show version", "steps": [{"op":"send", "text":"git --version", "enter":true}]},
  {"name": "Check working copy", "session": "demo",
   "snippets": {"changes":"git --no-optional-locks status --short"}, "luau":"check.luau"}
]
```

For the second entry place this in `check.luau` beside the list.

```luau
mint.snippet("changes", true)
```

Open 片段 and choose an entry. Select 1–16 live terminals in the same session.
Refresh after changing the layout. The panel itself and retained terminals
are excluded. **预览步骤** expands the actions and displays each target and
foreground PID. It does not write input. Check the prompts, pending input,
target IDs and the full command, including whether Enter will be sent. Never
include secrets. **确认执行** applies the reviewed steps once. Target changes
require a new preview. Reload after editing any definition or script.

The [automation client](automation/README.md) checks each process before
dispatch and reports acknowledgments, not shell exit codes. Sending is ordered
and may partially complete. Use **停止后续步骤** to request cancellation between
operations. Already dispatched commands continue. Manual input, other clients,
process ID reuse and terminal moves can race the checks. Only use dedicated
terminals with known prompts. Capture actions show counts in this panel. Use
the trusted Python client to work with captured text.
