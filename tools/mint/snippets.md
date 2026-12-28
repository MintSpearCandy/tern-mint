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

## Example list

Save the array in a local `snippets.json`. To import a project entry,
reference the list from the same [manifest](migration.md) as its project.
The second example assumes a project with the session name `demo`.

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
