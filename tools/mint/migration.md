# Find your Mint features after upgrading

Keep the previous kit for rollback. Extract the new one into an empty folder
and start **TernMint.exe**. Leave private definitions, scripts and keys in
their original folders. Select the same profile to find live sessions, or
[use a fresh profile](README.md#upgrading-from-the-dashboard) for a trial.

## From the old views to the desktop

Search the command palette for the names below. Review each import separately.
Opening an import preview does not run a task, send terminal input or connect
to a target.

| Previous view | Where to go | What to check |
| --- | --- | --- |
| Projects | [Projects and tasks](projects.md) | Import the project first, check its root and tasks, then bind a local session. |
| Services | [Local services](services.md) | Check the local program, arguments, directory and ports. Start separately. Closing the view leaves a running service alone. |
| Connections | [Settings → Connections → Import](catalog.md) | Review addresses, accounts and pinned SSH fingerprints. Open saved profiles with Ctrl+Shift+U. SSH tasks stay in their original inventory. |
| Endpoints | [Settings → Connections → Import](catalog.md) | Choose the Web or SQLite list directly. Check URLs and database locations. The [endpoint script](endpoints.md) also reads the original file. |
| Tools | [Custom tool → Import tools](toolbox.md) | Bind the project for project tools. Entries reference files. Running a tool needs the Surface kit, uv and Python 3.11+. Review execution access for each block. |
| Snippets | [Terminal snippets](snippets.md) | Choose global or project scope. Review copied text and steps. Keep the original list and referenced Luau scripts for scripted previews. |
| Terminals | [Kept terminals](terminals.md) | In the original running daemon, inspect a retained terminal and choose Migrate. Check the PID before confirming. There is no terminal catalog to import. |

## Existing manifests

Choose your original local JSON file in the relevant importer. This example
shows the optional sections of a manifest named `workbench.json`. Keep
referenced paths inside the same private directory tree. A connection
catalog can also reference its own SSH inventory and endpoint list.

```json
{
  "projects": ["project.json"],
  "services": ["preview.json"],
  "connections": "catalog.json",
  "endpoints": "links.json",
  "tools": [{"scope": "global", "group": "Checks", "file": "tools/check.json"}],
  "snippets": "snippets.json"
}
```

Imports leave the original files in place. A copied entry does not follow
later edits to its source. Review changes before importing again. Keep files
referenced by tools and scripts available.

Imported serial and TCP profiles preserve the original [receive-only
duration](README-MintDevice.md), three seconds by default. Check the mode before
opening a device. Existing interactive profiles still send keystrokes. Open
an [RDP](README-MintRdp.md) profile to get its control block. Press **F** to
show the separate Windows window and verify the target before connecting.
