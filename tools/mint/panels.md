# Open one Mint panel on Windows

Use the Surface package with its matching ConPTY files, an installed
`uv.exe` on PATH and local Python 3.11 or later. From the unpacked root,
run this in Windows PowerShell 5.1 or PowerShell 7.

```powershell
./tools/mint/Start-MintPanel.ps1 -View Terminals -Profile dev
```

The launcher uses the profile's default Mint window or starts one. A new
tab runs the bundled Surface SDK using uv in offline mode. Each invocation opens only the selected view. Choose **刷新列表** to refresh
the terminal list. Escape closes the view and leaves running services active.

## Existing configurations

Replace old dashboard shortcuts with one command per view. For example,
to open your existing catalog in the same profile as the desktop launcher:

```powershell
./tools/mint/Start-MintPanel.ps1 -View Connections -Profile desktop -Config C:\Private\workbench.json
```

Use the same private JSON with `-Config` and select one view with `-View`.
No files are converted. A missing
definition in another section does not block the selected view. Use the
native connection settings for new profiles. The Connections view below
only reads the separate legacy catalog. To move the supported profiles into
the native picker, open **Settings → Connections → Import**, select the catalog
and confirm the profiles to add. Later changes to either list stay local to it.

Supported views are Projects, Services, Connections, Endpoints, Tools,
Snippets and Terminals. Start a separate tab for each one you need.

## Select a trusted folder

Keep a UTF-8 JSON file outside downloaded projects. For example, save
`workbench.json` in a private folder alongside the individual definitions.

```json
{
  "projects": ["project.json"],
  "services": ["preview.json"],
  "connections": "catalog.json",
  "tools": [{"scope": "global", "group": "Checks", "file": "tools/check.json"}],
  "snippets": "snippets.json"
}
```

The fields are optional. Each path must be relative to this folder and
stay inside it. Linked paths and network drives are rejected. For the file
formats see [projects](projects.md), [services](services.md), and
[Web and SQLite connections](endpoints.md).

```powershell
./tools/mint/Start-MintPanel.ps1 -View Projects -Profile dev -Config C:\Private\workbench.json
```

- **项目** selects a project. Choose **仅打开会话** and **打开项目** to
  enter the session. To dispatch a task, choose its name, review the program
  and arguments, then select **运行任务**. Check the new tab for its exit status.
- **服务** selects a local service. **状态** and **查看日志** inspect it.
  **启动服务** starts the service. **停止服务** immediately stops its process tree.
- **端点** appears for the original top-level `endpoints` setting. It previews a target. **只读打开** opens a local SQLite database
  read-only. **打开网页** opens the selected HTTP or HTTPS address.
- **连接** filters [grouped connections](catalog.md). Select a target for a preview. Opening SSH creates a separate terminal and connection every time.
- **工具** browses [global and project tools](toolbox.md) and opens the selected declarative panel in a separate tab.
- **片段** previews [multi-terminal input](snippets.md) from local snippets or Luau.
- **终端** lists live terminals and supports [retention and moves](transfer.md). Review the source and destination before confirming.

Review the files and programs before choosing an action. They run with your
permissions. Keep credentials out of command lines, URLs and logs. Reopen the
panel after editing a definition. Old clicks are discarded when the preview changes. Projects, services, SSH
inventories and endpoints must match their reviewed bytes when opened.
The checks do not prevent a program or its environment changing after review.

For a checkout, pass `-Executable` pointing to a Surface build with its
ConPTY files. Run `./tools/mint/Test-MintPanels.ps1` with that same option
for the live local regression. Use `-Screenshots PATH` to retain native
interaction captures under a private directory. Captures include local paths.
