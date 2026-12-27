# Mint terminal automation for Windows

Attach to an already running Mint profile through the local Tern CLI.
This tool uses Python 3.10+ and the standard library. From a trusted checkout,
use the matching debug build or specify a trusted local Tern executable with
`--executable`. No daemon or session is created by the client.

~~~powershell
$client = './tools/mint/automation/mint_automation.py'
uv run --no-project python $client --profile lab --list
~~~

Use the profile's lowercase name and copy the complete integer IDs from
the listing. Only live terminals in tabs of the first window are eligible.
Keep large IDs exact through JSON editing. This example uses two terminals
at a Windows shell prompt. Replace the IDs and name before previewing.

~~~json
{
  "version": 1,
  "profile": "lab",
  "session": {"id": 1, "name": "demo"},
  "blocks": [3, 4294967298],
  "snippets": {"hello": "echo hello"},
  "steps": [{"op": "snippet", "name": "hello", "enter": true}, {"op": "capture"}]
}
~~~

~~~powershell
uv run --no-project python $client --profile lab ./plan.json
# Review the expanded text, target IDs and processes. Replace REVIEWED with the approval value.
uv run --no-project python $client --profile lab ./plan.json --apply REVIEWED
~~~

Only use trusted plans. A terminal can interpret even a single character as
a command. Check each prompt and any pending input before applying. Keep
secrets out of plans, command lines and snapshots. Preview displays expanded
text. It neither writes input nor reads the screen. A fingerprint binds the
reviewed expansion to the host executable path, profile route, session and
reported processes. Anyone with equivalent local permissions can compute
it. It is a change check, not a password or a single-use authorization.

## Steps and results

Each step runs in the supplied block order before the next step starts.
Up to 16 distinct blocks, 32 steps and 64 named snippets are accepted.
Inputs are 1–1024 UTF-8 bytes of printable text. Control characters are
rejected. The plan is limited to 64 KiB.

- `{"op":"send","text":"hello"}` types text literally. An explicit boolean
  `"enter":true` sends the text and Enter together through Tern's run command.
- `{"op":"snippet","name":"hello"}` expands a name from this plan's snippets.
  Enter defaults to false for both input actions.
- `{"op":"capture"}` reads the current visible screen, up to 8192 characters.
  Each result indicates truncation. A snapshot may precede the command's
  output. For a later snapshot, preview and apply a capture-only plan.

Each result includes its zero-based step index, block ID and status.
`sent` acknowledges terminal input only. `unknown` means a write may have
landed. Inspect the terminal before any further action. On error, subsequent
operations are marked `skipped`. There is no automatic retry or rollback.
CLI calls time out after eight seconds. The run checks a two-minute budget
before dispatch. Exit code 1 reports a partial or failed run and 2 a refusal.

## Cooperative takeover

Only one cooperating writer per profile may run. Capture-only plans do
not acquire the writer event. To request a handoff, run
`uv run --no-project python $client --profile lab --takeover`.
The writer checks the stop request at operation boundaries. Wait for its
final report, inspect the terminals and review a new preview. A request
cannot interrupt an in-flight action or transfer control automatically.

The lock does not govern the UI, other CLI tools or independent scripts.
The client checks session membership, a full session/block selector and
process identity before input, then checks the CLI acknowledgement. The
daemon does not provide an atomic conditional write. Changes during a call,
PID reuse, a new prompt in the same process or target name fallback after
an ID disappears remain possible. Avoid concurrent manual input, terminal
moves and sensitive prompts during a run.

## Python and Luau

From this directory, use the same preview and apply path in trusted Python.

~~~python
from mint_automation import Mint, load_plan

lab = Mint("lab")
plan = load_plan("plan.json")
print(lab.run(plan))
approval = input("Paste the reviewed approval to apply, or leave blank to stop: ")
if approval:
    print(lab.run(plan, apply=approval))
~~~

For Luau, set `"steps":[]` in the plan and add `--luau ./steps.luau` to
both preview and apply. The local `../luau/target/debug/mint-luau.exe`
must be built and trusted. The compiler returns only steps. All steps go
through the same validation and review. A plan with existing steps is rejected.

~~~luau
mint.snippet("hello", true)
mint.capture()
~~~

From the checkout root, run
`uv run --no-project python tools/mint/automation/test_mint_automation.py --luau`.
Omit `--luau` to test the Python client independently. Tests create and clean
up a separate temporary profile with two sessions and three live terminals.
