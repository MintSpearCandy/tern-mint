# Reviewed terminal snippets

In Tern Mint on Windows, open **Terminal snippets** from the command
palette or a terminal's context menu. Global entries and entries for an
explicitly chosen local project directory are separate. Project selection
does not change the working directory. Pick a saved item, edit or save a
group draft, and choose Preview. Parameters like `{{tag}}` and
`{{file:input}}` substitute literal values with no escaping, quoting or
file-content expansion. Never put credentials in snippets or drafts.

**Insert only** writes a single line without Enter. **Send + Enter** appends
a carriage return. Even bare text may act immediately in a raw terminal.
Check existing input, the command line, terminal ID, process and path.
Changing the target or leaving the window invalidates pending confirmation.

**Choose terminals** prepares a separate operation for 1–16 live terminals
in the current local session. Choose them in order, check the expanded steps
and every foreground PID, then confirm once. Each step runs on all selected
terminals in that order before the next step. Acknowledgements concern
input delivery only. Capture reports a count up to 8192 characters, never
the screen contents. A changed target, foreground job on a write, cancellation
or missing acknowledgement stops subsequent operations. A command in flight
might still have run. Do not retry without checking every terminal.
The [Python client's writer and takeover](automation/README.md) are shared.
Independent manual input and process changes can race the final checks.

## Import

Choose a local snippets JSON list for global entries, or a Mint manifest
with a `snippets` reference and `projects` definitions. A session-specific
entry requires that its project resolve to the chosen directory. The
current session name is also checked for scripted plans. Import copies only
the chosen entry and never runs it. A simple send becomes editable text.
The original templates or steps of a scripted entry remain read-only.

Only review trusted definitions. **Review steps** accepts declarative
send, named snippet and capture actions. An imported `.luau` file requires
the original list and the bundled `mint-luau.exe` helper. The helper compiles
a snapshot when you request a preview. The dispatcher rechecks the list
and script without re-running the code. Parameters in generated text are
expanded after compilation. Up to 32 steps and 1024 UTF-8 bytes per input
are supported. Arbitrary Python or JavaScript files are never run here.
Trusted Python callers can continue using the [automation API](automation/README.md).

## Original Surface panel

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
