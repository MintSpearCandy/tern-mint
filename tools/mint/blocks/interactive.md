# Interactive Python tools

Use a trusted local script to report progress, ask a yes/no or multiple-choice
question and return a short result in a Mint tool block. This requires a Windows
desktop kit with Surface support, uv and CPython 3.11 or later. Nothing needs
to be installed by the tool. The child uses the same interpreter as the host, with the standard
library only.

## Try the sample

1. Inspect [interactive.json](interactive.json) and [interactive.py](interactive.py).
   They summarize sample numbers without connecting to a device.
2. Right-click the new tab button and choose the Mint tool block. Choose a
   local definition, enter the absolute path to `interactive.json` and review
   the source. Enable running for this opening only. Opening a preview does
   not execute the script.
3. Choose readings and check the command preview. Select **Run**. The tool
   reports 50% and asks whether to include the range. Select **Yes** to
   include it or **No** for the mean alone. With the first sample, the
   answers produce “Mean 2.0 · Range 1 to 3” and “Mean 2.0” respectively.
4. Run again and select **Cancel** while the question is visible. The pending
   answer is discarded. A new run gets a fresh ID and new questions.

## Suggest a saved snippet

1. Open **Mint Snippets**, save a text snippet such as `echo {{port}}`,
   reopen it and select **Copy reference**. The clipboard receives a
   revision ID and empty parameter slots. The name, project path and
   command stay out of that reference.
2. Paste the copied JSON into a trusted script as `reference`. For this
   example the value of `reference` must come from your own library.

   ```python
   # mint-tool: rpc-v1
   import mint_run as run
   reference = r'''PASTE THE COPIED REFERENCE HERE'''
   run.propose(reference, {"port": "COM7"})
   ```

3. Run the tool. With the tool focused, open **Mint Snippets**, select
   the same library and choose **Review tool suggestion**. Inspect every
   expanded argument and the full command. Values are literal substitutions
   and can contain shell syntax. Never put secrets in the suggestion.
4. Choose insert or send, select terminals, check their foreground
   processes and confirm. The local history links the input receipt with
   the tool run ID. An accepted write does not prove that the program
   succeeded.

The suggestion uses the existing single `run.result` slot and its 512
character limit. The reserved prefix `mint-action:` marks a JSON object
with `v` set to 1, a full lowercase SHA-256 `action` ID, and `args` pairs
in template order. No target, command, file slot or permission field is
accepted. You can also expand the suggestion in the tool, copy its JSON
and paste it under **Review suggestion** in a terminal's snippet library. A pasted
suggestion is reviewed as a separate request without a tool identity.
After editing the snippet, copy a fresh reference. A reference identifies
a revision and provides no authorization.

### Check an Agent reply from a terminal

Copy a reference from a saved text snippet. Share it with a chat only
if the parameter names are suitable to share. Ask for one line of JSON
with the same reference, filling just the argument values. Keep secrets
out of the chat. Mint does not send the reference or any prompt for you.

In a local terminal in the same session, open **Snippets**, choose the
same library, then **Review suggestion**. Select the Agent block by
number. Only the latest completed reply in a live, idle chat is eligible.
A single JSON line in a JSON fence is also accepted. If the chat uses
another format, you can paste a single text snippet reference manually.
Pasted text has no link to the chat.

Check the full expanded command, including shell punctuation. Choose
**Fill** or **Send**, pick the receiving terminals and confirm. A changed
chat, snippet or target invalidates the approval. You can cancel before
confirmation. Stopping a dispatch cannot recall input already accepted.
Recent actions identify the source as an Agent suggestion and keep only
a redacted dispatch summary. An acknowledged write is not an exit code.

For a self-contained sequence in this library, choose **Copy steps
reference** in the saved entry. This reference uses version 2 and only
works when you select a live chat. A pasted reference or tool result
can still suggest a single text snippet. A sequence can use saved input,
inline snippet and wait steps. It cannot read files, capture output,
run a linked script or name a session.

Review the expanded text of each step, including the Enter setting
from the saved definition. Argument values may contain shell commands.
Choose terminals yourself and confirm the preview. If the reply changes
while the sequence is waiting, subsequent input stops. Earlier writes
remain in effect. No terminal output is sent to the chat.

When you review the same reply again, a run number beside a terminal
means Mint already tried to write there. Check it before choosing
**Confirm repeat**. An attempt can include a lost reply. Use the target
picker to leave out any terminals you want to skip.

This reminder covers the last 32 Agent snippet runs that attempted input
in this window. It matches the chat revision, library, session and live
terminal instance across Fill and Send. Clearing the action list leaves
these temporary reminders in place. Closing the window drops them.
Pasting text manually starts a separate review without this reminder.

### Suggest the same snippet from Luau

A reviewed Luau tool can return one suggestion as its final result. Copy
the reference from Snippets and replace the example string below.

```luau
local reference = 'PASTE_REFERENCE_HERE'
return mint.propose(reference, {port = "COM7"})
```

This only builds a string. The desktop still requires explicit review,
terminal selection and confirmation. Changing the tool selection clears
the displayed suggestion. The same 512-character result limit applies.

## Write a tool

Use an ordinary version 1 Python action with a script below the definition
directory. Keep the marker exactly on line one. An optional UTF-8 BOM is
accepted. Use the Mint chooser for this mode. The standalone legacy runner
cannot exchange messages.

```python
# mint-tool: rpc-v1
import mint_run as run

run.progress(25)
include_units = run.ask("Include units in the sample report?")
run.result("12 ms" if include_units else "12")
```

`run.run_id` is a short, opaque string for correlating the current run. Call
the API sequentially on one thread. Selected arguments are in `sys.argv[1:]`,
the working directory is the definition's directory, and imports are isolated
from that directory. A normal exit requires exactly one final result.
Only a zero exit publishes it. A question or result must be a nonblank,
printable single line of at most 160 or 512 Unicode characters respectively.
Progress is an integer from 0 to 100. The view may combine progress updates.

### Named choices

Use a choice when one run needs a device, action or test mode. Each button
replies immediately with its original label. There is no default answer.
**Cancel** stops the run. A fresh run starts with no previous selection.

```python
# mint-tool: rpc-v1
import mint_run as run

mode = run.choose("Test mode?", ["Quick", "Full", "Receive only"])
run.result("Selected " + mode)
```

A restricted Luau action can ask the same question.

```luau
local mode = mint.choose("Test mode?", {"Quick", "Full", "Receive only"})
return "Selected " .. mode
```

Supply 2–6 labels of 1–16 printable Unicode characters each. Include a letter
or number in each label and omit leading and trailing spaces. Labels must
remain distinct after NFKC normalization, case folding and collapsing spaces.
Use short names that are easy to distinguish in a narrow panel. Branch on
known labels in the reviewed script. Never interpret an answer as a command.
Both kinds of question share the four-question limit and 60-second deadline.

### Adjust more than one parameter during a run

Use `run.form(title, fields)` in an interactive script when related
choices must travel together. This example holds a sample set in memory.
It replaces one table each time you apply a filter. **Finish** drops
unapplied edits and ends the questions. **Cancel** terminates this run.
The same API is [available in Luau](../luau/README.md).

```python
# mint-tool: rpc-v1
import mint_run as run

samples = [12, 28, 14, 3, 25, 9, 15, 7]
fields = [
    dict(id="window", label="Window", choices=["Last 4", "All"], value="All"),
    dict(id="limit", label="Limit", choices=["10", "20", "30"], value="20"),
]

def update():
    window, limit = (f["value"] for f in fields)
    values = samples if window == "All" else samples[-4:]
    count = sum(n > int(limit) for n in values)
    run.table(["Window", "Limit", "Above"], [[window, limit, str(count)]])
    return f"{count} above {limit}"

summary = update()
for _ in range(4):
    event = run.form("Filter samples", fields)
    if event["event"] == "finish":
        break
    for field in fields:
        field["value"] = event["values"][field["id"]]
    summary = update()
run.result(summary)
```

The initial table shows two samples above 20. Choose **Last 4** and
**10**. The table still shows the old filter until you select **Apply**.
Now change the limit to **30**, then choose **Finish**. The result
remains two samples above 10. The fourth Apply ends this example without
another prompt. Each form consumes one of the four questions for this
run, shared with `ask` and `choose`. After Finish, return your result
without asking another question.

A title is printable text of up to 80 characters. Supply one to three
fields, each with a unique lowercase ID matching `[a-z][a-z0-9_]{0,23}`.
Use distinct field labels and two to four distinct choices per field.
Each is at most 16 printable characters with a letter or number and no
surrounding whitespace. Set `value` to one of the choices. Displayed
choices and labels come from the script. Only the host renders controls.
Applying a form grants no terminal access and leaves the script's
original permissions unchanged.

### Trust and lifetime

**Only run reviewed local code.** The process runs as your Windows account
without a sandbox. It can independently access files, programs and networks
available to that account. Never put secrets in the definition, arguments,
questions or results. These are visible in the tool. Tool questions come from
the script. Your reply is a boolean or a selected label. Neither grants Mint permissions.

This channel has no terminal, device, Agent, file or session operations.
No listener is opened. There is no attach, resume or retry. Closing the tool,
cancelling, or timing out revokes the run and ends its Windows job. Moving the
same live tool between layouts does not start a second run. Completed side
effects cannot be undone. Windows limits the job to eight active processes and
256 MiB committed memory in total. Mint refuses to run the script if it cannot
bind the job. Normal Python actions without the marker keep their original
execution and output behavior.

### Live output

Choose the longer series in [interactive.json](interactive.json) to see the
line chart, table and recent log. The values are simulated. Send only public
data. The host owns the controls and styles. Display updates cannot attach
actions, prompt for a decision or supply the final result.

~~~python
# mint-tool: rpc-v1
import mint_run as run

run.trend("Latency (ms)", [7, 3, 8, 4])
run.table(["Phase", "Time"], [["Read", "7 ms"], ["Write", "4 ms"]])
run.log("Sample complete")
run.result("Four samples")
~~~

Use the same calls with `mint.` and dense arrays in a Luau action. See
[sandbox.luau](sandbox.luau). In either language:

* `trend(label, points)` replaces a single series. Include units in the label
  (40 characters). Supply 2–64 evenly spaced, finite numbers in ±10¹².
* `table(columns, rows)` replaces the entire read-only table. Supply 1–4
  distinct headers of up to 24 characters and 1–10 rows of equal width.
  Format each cell as a string of up to 64 characters.
* `log(line)` appends one line of up to 160 characters. The view keeps only
  the last eight lines and counts earlier lines omitted.

All strings must contain printable, nonblank text. Calls count toward
the same per-run message and frame limits as progress and questions. The
host coalesces display changes at 200 ms intervals and flushes the final
snapshot on success. Changing the action or parameters, running again,
cancelling or failing clears the display. Nothing from these display calls
is added to action history. Ordinary Python scripts still run as you.

### Protocol v1

The packaged bootstrap and the reviewed tool host own a private pair of pipes.
Before executing script bytes, the bootstrap checks their SHA-256 against the
reviewed digest. It reserves the protocol streams, redirects ordinary Python
prints to discarded stderr and provides no console input. Descendants see EOF
on standard input. Do not write directly to stdout. Only the tool host talks
to the Surface SDK. Tool history uses its existing typed run receipts and
excludes script text, replies, questions and results.

Each frame is one UTF-8 JSON-RPC 2.0 object terminated by LF. Request IDs are
successive positive integers starting at 1. The bootstrap sends `run.hello`
with version 1 and the ordered list `run.progress`, `run.ask`, `run.result`.
Mint returns the same version and capabilities plus the run ID, script digest
and limits. The optional `display_version: 1` grant enables `run.display`
with exactly one shape (`label, points`, `columns, rows` or `line`) and a
Boolean acknowledgement. The three original methods take exactly one parameter each, respectively
`percent`, `question` and `text`. Acknowledgements return true except for the
question, which returns the user's boolean answer.

The optional `choose_version: 1` grant enables `run.choose` with exactly
`question` and `labels` (an array of strings). It returns the selected string.
Without this grant, the Python SDK rejects the call and Luau omits the function.
The original hello list stays unchanged.

The optional `form_version: 1` grant enables `run.form` with only `title`
and `fields`. Apply returns `{"event":"apply","values":{"id":"choice"}}`
with exactly the requested IDs. Finish returns only `{"event":"finish"}`.
The host keeps draft edits local. Answers are tied to the pending question.
Older hosts cannot offer forms.

Limits are 4,096 bytes per
line including LF, 128 requests including hello, four questions and one
outstanding request. The handshake has five seconds. The 60-second deadline
includes startup and waiting for answers.

An unsupported method, unexpected field, malformed message or exhausted
quota closes the channel. The tool shows a protocol error and the existing
history records a cancelled run. Exceptions in the script report the exit
code without exposing a traceback. The script must handle any private
diagnostics outside this channel.
