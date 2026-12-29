# Reviewed terminal snippets

## Quick commands

Open **Terminal Workbench** at the right end of the tab bar. In **Quick**,
use the scene menu to name a new scene or change the current scene's icon
and color. A scene can start with an empty scratchpad. Choose **+**
and enter a name, a scene and a command. For example, give `echo ready`
the name `Check`. New buttons fill the terminal input by default. To
execute the command on a click, explicitly select **Send + Enter** in its
editor. Review the target first, especially when working with raw devices.

- Changing the command resets the button to fill only. The layout, order
  and colors are stored per library separately from the snippet text.
- For a parameterized button, enter values, preview the expanded command
  and confirm. Changing the values requires a new preview. Use **Browse**
  for a local filename. A named parameter such as `{{file:image}}` must
  still refer to a local file at confirmation. The plain variable
  `{{file}}` also accepts other text, such as a path on the remote host.
  The text is inserted literally. Add any quoting your shell requires.
- Choose **Copy** for a clipboard button. The preview lets you check
  expanded parameters without typing into a terminal. Right-click
  **Copy as written** to get the original template.
- Type in the scratchpad to keep temporary notes for the current scene.
  Select part of the text to use only that part. **Fill** places it at
  the prompt. **Send** or Ctrl+Enter appends Enter. Esc returns focus
  to the terminal. Select a single line to send, or to fill an SSH, serial
  or TCP terminal. A local shell with bracketed paste can also accept a
  multi-line fill after review. Placeholders in a draft remain literal.
- Switching scenes or closing the sidebar keeps temporary edits in this
  window. They disappear when the window closes. To keep a draft across
  launches, use the scratchpad menu to save the scene's draft locally.
  Clearing the saved copy leaves your current edit alone. Keep secrets out
  of drafts and snippets.

## Snippet library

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
Expand each terminal's row to check the steps it accepted. The counter
includes writes and captures. A wait runs once for the whole selection.
**Review again** only offers terminals with no attempted input. It requires
a new confirmation and checks the original terminal and prompt again.
If the prompt or layout has changed, start a fresh selection. Inspect a
partially sent or uncertain result manually before doing anything else.

SSH, TCP and serial script input uses the current online connection. A
connection change, a login prompt or a switch into the device inspector
can stop the batch. No bytes are replayed into a new connection, even
when the helper process stays alive. An acknowledgement means that the
transport accepted the input. Check the remote output separately. Never
send credentials or use this to automate authentication.

A confirmed batch containing input reserves its selected local terminals
together for at most two minutes. Another client cannot write to those
terminals during the run. An attempted keystroke offers **Take over** in
the focused window. Confirming takes control of the entire batch. Retype
the key if still needed. Stopping, switching away, losing a target or
closing the script connection ends the reservation. An older daemon must
be updated before running a batch with input. Review and capture alone
do not reserve terminals. The [Python client](automation/README.md)
continues to share the writer event for compatibility.

To pause once between two steps across the whole selection, import a
JSON step such as `{"op":"wait","ms":1500}`. Each wait can last from
1 to 30,000 milliseconds, with 60,000 milliseconds total. A wait is
cancellable and does not verify that a command has finished. Waiting
alone is not a script. Login initialization does not accept these waits.

## Import

Choose a local snippets JSON list for global entries, or a Mint manifest
with a `snippets` reference and `projects` definitions. A session-specific
entry requires that its project resolve to the chosen directory. The
current session name is also checked for scripted plans. Import copies only
the chosen entry and never runs it. A simple send becomes editable text.
The original templates or steps of a scripted entry remain read-only.

Only review trusted definitions. **Review steps** accepts declarative
send, named snippet, wait and capture actions. An imported `.luau` file requires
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
