# Local tools in a Tern pane

To send a short test summary from a running Python session, select
**Receive a Python test report** in the native tool chooser. Review
the receiver and allow execution for this block. Select **Run** and
[connect your test program](report.md). Verify its process ID before
accepting. Closing the receiver leaves the external program running.

From a Tern terminal, change to `tools/mint/blocks`. Use an installed uv,
Python 3.11+ and Git. The host uses the checkout's Python SDK. No plugin
installation or device is required.

The native tool chooser uses the current Tern window language when it opens
a block. After changing languages, open a new block to see the change.
Existing runs keep their language. Built-in controls support English,
Simplified Chinese and Traditional Chinese, with English as the fallback.
The tool author controls field labels, questions, output and log text.
For standalone previews, use `--ui-language en`, `--ui-language zh-Hans`
or `--ui-language zh-Hant` on the host command. The host never passes
this option as a script argument. Interactive Python scripts can read
`mint_run.ui_language` to choose their own translations.

```powershell
uv run --offline --no-project python -B -X utf8 ./mint_block.py --project example.json
```

This opens a preview. Review the definition, local programs, scripts and
working directory first. To enable the Run button for this invocation, use

```powershell
uv run --offline --no-project python -B -X utf8 ./mint_block.py --project example.json --allow-run
```

Choose a file and an action to see the resolved argument list. Click **Run**
to calculate the Git object ID without writing an object, or count lines in a
separate Python process. Changing a choice clears the previous result. **Cancel**
ends the current child. **Close**, Escape or Q exits the tool.

In a block opened from the native tool chooser, check permissions under
the title and review the source and complete command below the options.
For Luau, check both the host command and the script with its arguments.
While the tool runs, expand **Run details** to see that information and the
run reference without answering a pending question. After completion,
the source and command are visible again below the options.

On Windows, Tern needs the matching `conpty.dll` and `OpenConsole.exe` beside
`tern.exe` to pass Surface messages. The inbox console host can drop them.
If TSP is unavailable, the tool prints the first command preview and exits
without running any action, even with `--allow-run`.

## Define a tool

Start from [example.json](example.json). Pass exactly one definition, either
`--project PATH` for a project's file or `--global PATH` for a personal file.
The heading shows the selected scope and source. Files are selected explicitly,
without scanning a checkout, combining scopes or inferring trust from a name.
The JSON file's parent folder is the working directory.

- Use `version` 1 and a `title`. Each field has a unique lowercase `id`, a
  `label` and a list of `choices`. The first value is initially selected.
- Give each action a `label`, an `args` array, and either a fixed `command`
  name on PATH or a relative `python` file under the definition directory.
  The Python action uses this host's interpreter in isolated mode. Reopen the
  tool after editing a script. The host checks its digest again before launch.
- Each argument is literal or one whole `$form.id` reference. A selected value
  stays one argument. There is no shell interpolation, automatic execution or
  retry. The selected program can itself interpret code or options.
- Run only trusted local definitions and commands. They have your account's
  permissions and inherit the environment. Avoid credentials in arguments
  or output. This tool provides no sandbox. Run single-process, short-lived
  actions only. Cancellation and the 15-second timeout cover the direct child.
  Combined output goes to a temporary file. The view shows the first 8 KiB
  decoded as UTF-8. Avoid programs with unbounded output or background jobs.

## Arrange the form

The native editor offers layout and spacing on the first tab. Under
Parameters, give adjacent fields the same group name to share a heading.
Leave the name empty for no heading. Groups preserve the field order and
do not change parameter IDs, arguments, or the permissions of an action.

The following version 1 example uses a sample file from this folder.

```json
{
  "version": 1,
  "title": "Compare files",
  "layout": "pairs",
  "density": "compact",
  "fields": [
    {"group": "Files", "id": "left", "label": "First", "choices": ["example.json", "demo.json"]},
    {"group": "Files", "id": "right", "label": "Second", "choices": ["demo.json", "example.json"]}
  ],
  "actions": [
    {"label": "Object IDs", "command": "git", "args": ["hash-object", "--no-filters", "--", "$form.left", "$form.right"]}
  ]
}
```

All three additions are optional. `layout` defaults to `stack`. With
`pairs`, up to two fields share a row, wrapping as the pane narrows.
`density` defaults to `regular`. Choosing `compact` reduces spacing and
uses quieter group headings. The host supplies light and dark colors.
Each `group` is plain text up to 48 printable characters. Styles,
control identifiers and event handlers cannot be supplied by the file.
Older hosts require removing these optional keys before opening a copy.

## Review a tool suggested by an Agent

From a local terminal, open the Mint tool chooser and select a saved tool
with exactly one Luau action. Choose **Show Agent reference**. The one-line
JSON identifies that saved entry and its version without including its
path, code or arguments. You can copy it and share it manually with a chat.
Ask the Agent to return the reference unchanged, with nothing else.

In the same session, return to the local terminal, choose **Review Agent
tool suggestion** in the tool chooser and select a chat. Only its latest
completed reply is read. In a project, only tools saved to that project
qualify. Outside a project, only global tools qualify. A changed reply,
definition or script requires another review. After editing a tool,
review and save it again before sharing the new reference.

Verify the source, version, action and permissions. Opening a block is
read-only by default. **Enable Run for this instance** grants permission
only to that block. Review the inputs and click **Run** yourself. Use
**Cancel** to stop the action. This flow never submits inputs to the
terminal or sends results back to the Agent. It accepts no arguments,
permissions, Python actions, commands or tools with multiple actions.

## Expand details in a running tool

In **Custom tool**, search for **Firmware comparison** under **Built-in
examples** and choose Luau or Python. You can also find **Reading range**
and **Sample trend** there. The chooser verifies the selected definition and
script against the running build before offering a read-only preview. If you
edited a copy, open it as a local tool to review your changes.

Both firmware examples compare the same three offline samples. Luau runs in
the bundled sandbox. Python runs with your account's permissions. Review
[detail.luau](detail.luau) or [detail.py](detail.py), check **Enable Run for
this instance**, open the block and select **Run**.

1. Select **Expand** on Board 02 to see the versions in both slots.
2. Select **Differences**. Board 01 disappears and Board 02 stays expanded.
3. Expand Board 03 to move the detail line. The last view leaves only
   **Finish**, which returns the list of slots to check.

You can also collapse a row or show all boards again. Each click replies
immediately, so these examples allow up to three changes before the final
view. Use Tab or Shift+Tab to select a button and Enter to reply once.
Each new view starts with no selection. **Finish** ends questions early.
**Cancel** stops the process and discards the view.

### Write a small view

In an interactive Python script, call `run.view(nodes)` after importing
`mint_run as run`. In a Luau tool, check `mint.view` and call
`mint.view(nodes)`. Both wait for one event. For example, these nodes
place a button beside a reading.

~~~json
[
  {"kind":"row","key":"board02","children":[
    {"kind":"text","key":"version02","text":"Board 02 · 2.3.9"},
    {"kind":"button","key":"detail02","text":"Expand"}
  ]}
]
~~~

Handle `{"event":"click","key":"detail02"}` in your script and call
the function again with the next view. Keep the same keys for surviving
items even when sorting or filtering. The host updates the changed nodes.
On `{"event":"finish"}`, return a result without asking another question.
See [Python](detail.py) and [Luau](detail.luau) for complete examples.

- Supply 1–8 top-level nodes. A row holds 1–3 text or button nodes.
  Each view allows 20 nodes including rows and at most 6 buttons.
  Use unique keys matching `[a-z][a-z0-9_]{0,23}`. A key keeps its original
  widget type and parent for the whole run.
- Text must be printable and nonblank, up to 96 characters. Button labels
  allow 16 characters, no leading or trailing spaces and at least one letter
  or digit. The host owns layout, wrapping, colors, event routing and the
  Finish and Cancel controls. Custom properties and raw actions are rejected.
- This requires `view_version` 1. Use a matching host and helper. Each
  view consumes one of four questions shared with ask, choose and form.
  The 60-second run limit includes waiting for replies. The 128-request
  and 4096-byte line limits still apply. A button click grants no additional
  access. Script keys and labels should contain no private information.

## Interactive Luau in a Mint tool block

In the Mint tool chooser open [sandbox.json](sandbox.json). Check its
[Luau source](sandbox.luau) and the arguments, enable Run for this instance
and click Run. The tool requests a yes/no decision after calculating a range.
Answering changes its report. Cancel discards the pending question. Every
run starts fresh.

In the tool editor choose **Luau** and select a relative `.luau` file
inside the definition directory. Each action takes exactly one of `command`,
`python` or `luau`. For example,

~~~json
{"label":"Analyze","luau":"sandbox.luau","args":["2,5,8"]}
~~~

Use this action only through the reviewed Mint host with the matching
bundled mint-luau helper. The host still uses Python to draw the Surface.
Only the Luau action runs in the restricted VM. Command and Python actions
in the same file retain their ordinary account privileges.

Use `mint.trend`, `mint.table` and `mint.log` for
[bounded live output](interactive.md#live-output). Only data crosses the
pipe. Each update counts as a request.

The VM receives the exact reviewed UTF-8 script (up to 64 KiB) and the
expanded arguments in a read-only, one-based `mint.args` table. Call
`mint.progress(integer)` with 0–100 or `mint.ask(question)` for a Boolean
response. Use [`mint.choose(question, labels)`](interactive.md#named-choices)
to offer up to six named options. Both share a limit of four printable
questions of up to 160 characters each. Return one
printable string of up to 512 characters. The script has no file, shell,
network or terminal API. No snippets or action plans run from its output.
Reopen after edits. Limits include 8 MiB VM memory, a 500 ms execution
budget checked at VM interrupts excluding host RPC waits, 128 requests
including startup and result, 4 KiB request frames and 60 seconds overall
including user decisions. The host terminates an unresponsive invocation.

## Interactive Python in a Mint tool block

Open [interactive.json](interactive.json) through the native Mint tool chooser
to try progress, a yes/no question and a sample report. Read the
[interactive Python guide](interactive.md) before enabling Run. The optional
mode uses a dedicated child process with a private protocol and separate limits.

## Check the example from a checkout

```powershell
uv run --offline --no-project python -B -X utf8 ./test_mint_block.py
../../../target/debug/tern.exe shot exercise.txt --out ../../../target/tool-check --theme both
```

The interaction scenario runs the two real actions and checks the second
result after changing the file. To check the plain preview on Windows,
run `fallback.txt` in place of `exercise.txt` with a development executable
without the ConPTY pair and with no other ConPTY directory on PATH.
