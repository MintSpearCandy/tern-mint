# Open a tool from the Mint workbench

The **工具** page lists the local [v1 tool definitions](blocks/README.md)
you select in your [workbench configuration](workbench.md). Use a private
directory on a local drive. For a first test, copy [example.json](blocks/example.json)
and [count_lines.py](blocks/count_lines.py) into a subdirectory named `inspect`.
Install Git on PATH. Save the following as `workbench.json` beside that directory.

```json
{
  "tools": [
    {"scope": "global", "group": "Files", "file": "inspect/example.json"}
  ]
}
```

From the Surface package root in PowerShell, supply the actual configuration path.

```powershell
./tools/mint/Start-MintWorkbench.ps1 -Profile dev -Config C:\Private\workbench.json
```

1. Select **工具**, **全局**, **Files**, then **Inspect a file**. Select an
   action to preview its resolved program and default arguments. Browsing
   never runs an action. Changing scope, project or group clears the selection.
2. Select **只读打开** to open a new Block in its own tab. The selected
   action and initial field values are shown. **Run** is disabled.
3. To run a trusted tool, return to the workbench, review **all** actions
   and choose **打开并启用运行**. This opens another instance and enables
   its Run button for every action. Check the field choices and resulting
   command in that tab, then click **Run**. Close each instance separately.

## Bind a tool to a project

Add the [project definition](projects.md) to the same configuration.
For example, if `demo.json` declares session `demo-dev`, use

```json
{
  "projects": ["demo.json"],
  "tools": [
    {"scope": "global", "group": "Files", "file": "inspect/example.json"},
    {"scope": "project", "session": "demo-dev", "group": "Checks", "file": "inspect/example.json"}
  ]
}
```

Choose **项目** and the matching session on the tools page. Opening either
kind of project tool tab creates or reuses the managed project session via
`Open-MintProject.ps1`. The launcher checks the project binding for an
existing session. It runs no project task. Global tools use the selected
profile's default tab destination. In both cases the action's working
directory is the **tool JSON file's parent directory**.

## Review and change definitions

- To register, regroup or remove a tool, edit `tools` and reopen the
  workbench. Paths are relative to the workbench file. List at most 32
  entries. Titles within a group must be unique ignoring case. Project
  session names must match exactly. Global tools omit `session`.
- v1 supports fixed command snippets and Python actions. Python scripts
  must be regular files of at most 1 MiB under the tool's directory.
  Linked paths are rejected. Luau steps and named automation snippets use
  the separate [automation runner](automation/README.md).
- Before launch the workbench checks its loaded configuration files.
  At launch and again on Run the tool checks its definition, Python script
  digests and resolved program paths and file metadata. Reload after edits.
  Already open tabs remain independent of workbench catalog edits.
- These checks catch accidental changes. Use only trusted programs,
  definitions and PATH entries. Executable contents, imported dependencies
  and data files passed as arguments are outside the digest checks.
  Programs run with your privileges. Avoid secrets in arguments or output.
  The host's [timeouts and output limits](blocks/README.md) apply.

Run the local tests from `tools/mint/blocks` in a checkout with Python
3.11 or newer. The tests use a simulated daemon and a real isolated
Python child. They do not need an open Mint window.

```powershell
uv run --offline --no-project python -B -X utf8 -m unittest test_mint_toolbox test_mint_block
```
