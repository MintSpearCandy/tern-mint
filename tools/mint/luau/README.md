# Mint Luau action generator

For a separate interactive Surface tool, use the
[reviewed Luau tool workflow](../blocks/README.md#interactive-luau-in-a-mint-tool-block).
The private `--tool rpc-v1` entry takes its input from Mint through a pipe.
It exposes no action-generation functions.

## Show details for a row

[The offline firmware example](../blocks/detail.luau) uses `mint.view`
to expand a row and hide unchanged records. Open `detail-luau.json` in
the tool chooser with a matching host and helper. The [small view
contract](../blocks/README.md#write-a-small-view) describes the node
keys, supported events and limits. Only plain tables are accepted.

## Adjust a filter during a tool run

In an interactive Luau tool, a host that grants `form_version = 1` exposes
`mint.form(title, fields)`. Adjusting a choice edits a local draft. **Apply**
returns all selected values together. **Finish** discards unapplied edits
and ends questions for this run. The script can still update its display
and return its final result. Cancel stops the run without an answer.

~~~lua
assert(mint.form and mint.table, "Open with a Mint kit that supports forms")
local window, threshold = "All", "20"
local samples = {12, 18, 7, 11, 24, 26}
local function refresh()
    local count = 0
    for i = (window == "All" and 1 or #samples - 3), #samples do
        if samples[i] > tonumber(threshold) then count += 1 end
    end
    mint.table({"Window", "Limit", "Above"}, {{window, threshold, tostring(count)}})
end
refresh()
for _ = 1, 4 do
    local reply = mint.form("Sample filter", {
        {id="window", label="Window", choices={"Last 4", "All"}, value=window},
        {id="threshold", label="Threshold", choices={"10", "20", "30"}, value=threshold},
    })
    if reply.event == "finish" then break end
    window, threshold = reply.values.window, reply.values.threshold
    refresh()
end
return window .. " above " .. threshold
~~~

Use plain tables, an 80-character title or shorter and 1–3 fields with
unique IDs matching `[a-z][a-z0-9_]{0,23}`. Give each field 2–4 distinct
choices and set its value to one of them. Labels and choices must be
printable, contain a letter or digit, have no outer spaces and fit in 16
characters. The four-question budget includes `ask`, `choose` and `form`
together. Waiting for replies counts toward the host's 60-second run
limit. Choosing a value grants no permission to operate a terminal.

## Standalone step generation

Build with `cargo build --locked`, test with `cargo test --locked`. Give
`target/debug/mint-luau.exe` a trusted UTF-8 source file. It emits one JSON
array of steps after successful completion. It never opens a terminal or
sends input. The Python runner resolves targets, previews and verifies the
plan before dispatch.

~~~lua
for i = 1, 2 do
    mint.send("echo check-" .. i, true)
end
mint.snippet("status", true)
mint.capture()
~~~

Omitting the second argument leaves Enter off. Each payload accepts up to
1024 UTF-8 bytes without control characters. The generator caps source at
64 KiB, steps at 32, VM memory at 8 MiB and checks a 500 ms deadline at VM
interrupt points. These are guardrails for local scripts. They do not
establish an OS security boundary or stop long native calls. No project
file is loaded automatically.
