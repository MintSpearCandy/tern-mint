# Tern Mint for Windows x64

These tools are opt-in. Original Tern settings, endpoints and session
pipes are separate. Keep configuration and credentials outside the source
tree. Review any local executable, script and configuration before use.

## Keep a running terminal

On Windows, Shift+right-click a terminal or right-click its tab and open
**Live terminals**. Keep the terminal before closing its original session,
or move it directly to another session. To recover one later, open the
list of kept terminals from the command palette in the destination session.
Bringing it back moves the running process and its existing scrollback.
Ending a kept terminal requires confirmation.

This works in the primary window while the same local daemon is alive.
It does not restart a program after reboot. A separate session called
`Mint-Kept` holds these terminals. Mint never adopts a session by name alone. Use
[Kept terminals](terminals.md) to review and migrate a running terminal
from the older script-managed `Mint-Retained` session.

### Input when more than one window shows a terminal

Opening an SSH profile normally starts an independent session. Keeping or
moving a terminal preserves its process. When two local desktop views
explicitly share a window key, Mint sends manual input from the focused
view. Switching views ends synchronized typing and invalidates queued keys
and unfinished requests to interrupt a script. After returning to the
terminal, review any active script again and retype the intended input.
A read-only subscriber never acquires keyboard control.

Focus handoff requires Windows Mint and a local daemon at protocol 104 or
later. It does not change the existing authorization of command line clients
or remote peers. Older daemons retain the previous behavior.

## Start with a terminal

On Windows x64, double-click **TernMint.exe** at the root of a desktop kit.
The first launch opens a local terminal. The terminal and saved SSH
connections work without Python or a catalog. If you still see the old
dashboard, [check the shortcut and profile](#upgrading-from-the-dashboard).

- Select the link icon beside **+**, use **Ctrl+Shift+U**, or search the
  command palette for connections. Search by name, group, note, user or host.
  Star frequent targets. The picker shows favorites first among profiles,
  then recently opened profiles. Clear recent items without deleting profiles.
- Type `user@host:2222`, `ssh://user@host`, `tcp://127.0.0.1:8000`,
  `serial://COM9:115200`, `rdp://lab.invalid:3389` or an HTTP(S) URL. Open a temporary block or review
  a draft before saving. Temporary SSH uses a password and verifies the
  host for that session only. For a known endpoint, use its saved profile.
  Never enter credentials or secrets into the search box.
- In **Settings → Connections**, add, duplicate, edit, group or remove
  profiles. Hover a row or focus its controls with Tab to show **Play**
  and **More actions**. The latter offers Edit, Duplicate and Delete.
  Narrow views keep both controls visible.
  **New → New connection** opens a searchable template list.
  Choose a protocol or copy an existing profile with ↑/↓ and Enter.
  Copies start without a name, host fingerprint, saved password, forwarding
  rules or login script. Check any inherited key path and route before connecting.
  Use **New → New group** to keep an empty folder and its + button to
  preselect the destination. Only empty folders can be removed.
  The editor keeps the controls in place while you switch tabs. Change
  the protocol on the left to switch between drafts during this edit.
  Save with Ctrl+Enter or cancel with Esc.
  Use the arrow beside a group or serial setting to choose an existing
  group, a detected COM port, a baud rate or a frame format. The fields
  also accept manual input. Listing ports does not open them.
  Use paths like `Lab/Boards` to organize nested groups. Collapse
  a group, create a connection inside it, or rename or move the whole group.
  Moving preserves profile IDs and rejects duplicate names for the same protocol.
  SSH, SFTP, serial, TCP, RDP, Web and SQLite share one searchable list.
  Web uses the built-in browser. SQLite opens an existing local database
  read-only. Selecting a saved serial or TCP profile connects immediately.
  Check the target and device mode first. Opening a serial port can change
  hardware control lines even in **Receive only** mode.
- **Remote Desktop (RDP)** creates a local control block. Press **F** in
  that block to show or refocus the separate [Windows RDP window](README-MintRdp.md).
  Verify the target there and select **Connect** to sign in. To see the
  desktop in the original block, hide sensitive content and select
  **Read-only block preview** in that window after login. Press **Q** in
  the block to end the host. No credentials are stored in the profile.
- For password login, choose **Password** in **Settings → Connections** and
  enter the host, port, username and display name. No private key is required.
  Enable local storage to enter the password now or save it at the next login.
  Windows Credential Manager holds the secret. When a host is new, verify its
  fingerprint through a trusted source before confirming. The password stays
  pending until then. You can replace or forget it in the connection editor.
  A temporary connection or a duplicate never inherits this password.
  To use an OpenSSH Ed25519 private key, select **Private key**
  and enable the passphrase prompt for an encrypted key. You can save the
  passphrase in the same way. The key file itself must stay available.
  For servers that use keyboard-interactive prompts (such as a one-time
  code), select the interactive login method. Answers are hidden. This
  does not automatically combine an SSH key with a second authentication
  method. Advanced settings
  let you change keepalive (30 seconds by default, 0 disables it) and timeout
  (0 uses the built-in defaults of 8 seconds for a probe and 15 for login).
- **Route** selects direct access, a pinned SSH jump profile, SOCKS5 or
  HTTP CONNECT. First contact, subsequent logins and SFTP take the same
  route. A jump profile must use a verified fingerprint and a password or
  an unencrypted Ed25519 key. Leave the proxy username blank for anonymous
  access. Enter a username to use SOCKS5 password authentication or HTTP
  Basic. Both send credentials without encryption. Use only trusted networks.
  A new window or terminal makes its own connection. On first contact
  a password route prompts in the new terminal, then asks you to verify
  the destination fingerprint. Confirming it continues the same connection.
  The destination login has its own credentials. Cancelling the dialog or
  changing either profile before approval stops the attempt.
- **Forwarding** creates local or remote loopback listeners for the
  lifetime of that shell. **Login** sends up to eight single lines in order.
  Leave the prompt empty to send immediately or wait for literal text or
  a regular expression. Set a timeout for each step. An optional step skips
  ahead on timeout. Typing in the terminal cancels the remaining steps. These lines are stored as plain text. Never use secrets.
  Duplicating a profile clears forwarding and login steps.
- Each SSH block has a status light at the left of its address. Hover to read
  the current state. Enter credentials in the block's sign-in dialog. Press
  **Esc** to cancel, then **Reconnect** to retry in the same split. A dynamic
  SOCKS5 forward has a separate temporary password and can be skipped.
  Reconnecting an active block requires confirmation and closes its old shell
  and forwards. Finish or cancel transfers first. Review any login steps
  before running them again. No previous terminal input is replayed.
- Open **SFTP files** from the folder button in the SSH block or the command palette in a
  connected SSH terminal. Browse the local and remote folders side by side.
  Double-click a folder to enter it. Filter the current page, preview a
  UTF-8 file up to 64 KiB, create a folder or rename an entry. The default
  local folder is Downloads inside the current Mint profile. Select one
  or more files and choose **Upload** or **Download**, or drag a file to the
  other side. Check the direction, names and sizes before confirming.
  If a name is taken, choose a different name. Folders do not transfer
  recursively.
- Choose **Back to terminal** at the top right to return to the SSH shell.
  Esc closes a preview or a filter before leaving the page. You can reopen
  the same file page from the folder button. Transfers can continue while
  hidden. Pause and resume work within the same connection. Check the
  queue for the final result after cancellation. Keep the file view in a
  separate tab or use **Open in split** to see it alongside the shell.
  After the shell exits normally, an attached file view keeps its
  transport until the last view closes.
  Force-closing the transport or ending its process also disconnects the file view.
- **Device inspector** appears on a serial or TCP terminal. Review received
  bytes with timestamps, preview a HEX or text message and send it explicitly.
  Up to eight named messages are shared across devices in the same local
  profile. They are stored as plain text. Never save credentials there.
- Press **Ctrl+]** in a connected SSH terminal to open an SFTP prompt on
  the same connection. Type `help` for commands and `exit` to return.
  See [SSH options and file locations](ssh/README.md).
- Enter the SSH server's trusted SHA256 fingerprint when available.
  Otherwise the first launch retrieves it before authenticating to the target. Compare
  the displayed fingerprint with the administrator's value before saving.
  Cancelling leaves the host untrusted. A changed key blocks login. Verify
  the change independently before updating the saved fingerprint.
- To choose placement, right-click **+** and select the SSH terminal.
  With **Ask every time** enabled, choose SSH when opening a split.
  Every new SSH login starts a separate local client. Removing a saved entry
  leaves running terminals and the private key intact.

### Local terminals on Windows

In **Settings → Connections**, choose a local shell, WSL distribution or
custom CLI template. The connection picker also offers **Temporary local
terminal**. Select **Preview temporary launch** to review a draft before
starting it once. **Save as…** returns to a new editable profile. Only **Save**
writes the profile. Saved entries also ask before starting a process.

- **Local shell** starts Windows PowerShell or PowerShell 7 without loading
  profiles, or Command Prompt with AutoRun disabled. PowerShell 7 must be
  installed on a local executable search path.
- **Custom CLI** takes an absolute path to a local Windows executable.
  For both Windows templates, leave the directory blank for your home folder.
- **WSL** takes the installed distribution name and absolute Linux paths
  for the working directory and program. Mint passes them to the Windows
  WSL launcher with `--cd` and `--exec`. Mint does not start a distribution
  to discover or verify those paths.

Each argument field represents one value, including any spaces. An empty row
passes an empty string. Do not add shell quoting. An interpreter can still
execute arguments as code. Review the full argument list and keep passwords
and tokens out of profiles, which are stored as plain text. The process opens
in a new terminal tab in the current local session. Restoring a closed daemon
keeps the terminal history without rerunning the program.

### Connection storage

The native list belongs to the local Mint profile. It is independent of
older JSON catalogs and project files. Existing native SSH profiles
are read until the first change. The updated list is then saved separately
in the profile's `mint-connections/entries-v11.json`. Explicit groups use
`groups-v11.json` when changed. Older versions continue
to read their original list. Later edits in an older version are not synced.
To bring older connections into the desktop picker, use **Settings → Connections → Import**.
Choose a local `workbench.json` or its connection, SSH or endpoint list. Keep referenced
catalogs under the same folder. Check the selected rows before saving. Duplicates
and incompatible entries are skipped with reasons. A name conflict can be imported
as a separate copy. The original catalogs, existing entries and stored credentials
are left alone. The import never executes scripts, starts services or connects to hosts.

Recent history stores up to eight saved IDs. Keep secrets out of notes and URLs. The desktop launcher uses the
`desktop` profile by default. Use `TernMint.exe --profile name` for an
isolated profile. Use the command palette for [Projects and tasks](projects.md),
[Local services](services.md), [Terminal snippets](snippets.md) or
[Custom tool](toolbox.md). Each entry can import its own section of an
existing manifest. Review projects first if your tools are project-specific.

### Upgrading from the dashboard

The old dashboard and its seven standalone views have retired.
See [where to find each feature](migration.md) and how to import existing definitions.

1. Check your shortcut's target. The 0.1.0 portable kit's
   `Start-TernMint.ps1` opens its own dashboard by default. Keep that kit
   for rollback. Extract the new desktop kit into an empty directory and
   point your shortcut at **TernMint.exe** in the new directory.
2. If a previous tab is still live, save your work before closing that tab.
   Two kits using the same profile can share a running session. To check the
   new kit independently, run `.\TernMint.exe --profile check-new` from its
   root with an unused profile name. This profile starts empty. Your old
   settings and sessions stay in their original profile.
3. On a cold start, a recognized old dashboard tab becomes a terminal.
   Its scrollback remains readable. Import connections in **Settings → Connections**.
   Review each other section in the matching native entry. Leave the original
   JSON and referenced files together for tools and script references.

### Create a block

Right-click **+**, search the command palette, or choose a type when
opening a split with **Ask every time** enabled. The new types appear next
to Terminal, Files and Git. SSH, serial and TCP use bundled native clients.
The native SFTP browser uses the SSH client. To run a custom tool, use the
desktop kit with Surface support, uv on PATH and an installed Python 3.11 or later.

| Block | First action | Scope |
| --- | --- | --- |
| SFTP files | Reuse the active SSH connection or pick an SFTP or SSH profile. | Reuse opens the file browser in front of the terminal. Pin it to keep a split. Selecting a saved profile starts a new file-only terminal and opens the native browser after login. Esc returns to its SFTP prompt. No shell login steps or port forwarding run. |
| Serial terminal | Select a profile or enter a COM port and baud rate. | Interactive console, including TTL, with selectable framing and flow control. |
| TCP terminal | Select a profile or enter an IP address and port. | Continuous plain TCP client for text protocols. No Telnet negotiation or TLS. |
| Local services | Add or import a [local process](services.md). | Check the command before starting. Closing the view leaves the service running. |
| Custom tool | Try the line counter or search the [tool library](toolbox.md). | Local definitions open read-only by default. Review the script, grant this block access and click Run to execute. |

New serial and TCP profiles default to **Interactive terminal**. Profiles
imported from legacy catalogs use **Receive only** for the original
`receiveMs` duration (10–60000 ms, default 3000 ms). They display a bounded
hex and ASCII capture without sending input or enabling the inspector.
Previously imported interactive profiles stay interactive. Reimport the
catalog to review a separate receive-only copy, or edit the device mode.

Interactive terminals send keystrokes directly, including Ctrl+C. Press Ctrl+]
to disconnect, then Enter to reconnect or Esc to exit the client.
Switching tabs keeps the session open. Use the connection editor to choose
CR, LF or CRLF, BS or DEL and local echo. Echo starts off. The defaults are
CR for Enter, BS for serial Backspace and DEL for TCP Backspace.
The inspector reads the original bytes before text decoding. Press
**Ctrl+\\** to use the [local device prompt](device/README.md) for
binary file sends and raw recording. Press **Ctrl+\\** again to leave the prompt.
For one-off transfers outside the terminal, see the
[device script](README-MintDevice.md).

### Build from a Windows checkout

From the repository root, after installing the Tern build prerequisites:

~~~powershell
cargo build --locked -p tern --bin tern
cargo build --locked --manifest-path tools/mint/ssh/Cargo.toml
cargo build --locked --manifest-path tools/mint/device/Cargo.toml
./tools/mint/launcher/Build.ps1
./target/debug/TernMint.exe
~~~

The last step builds the Rust console launcher as `target/debug/tern.com`
and uses the Windows .NET Framework x64 compiler for `TernMint.exe`.
Keep `tern.com` beside `tern.exe` so PowerShell waits for interactive agents.
The launcher starts the same native Tern window and exits.

## PowerShell launch

Use Windows PowerShell 5.1 or PowerShell 7 at the checkout or package root.
The classic terminal works with the standalone Tern executable.

~~~powershell
./tools/mint/Start-Mint.ps1 -Profile dev
~~~

The Surface kit includes the Windows console host and Python
SDK for [interactive tools](toolbox.md). You can import existing definitions
in the desktop app without installing Python.

## Choose an operation

| Goal | Entry point |
| --- | --- |
| Seed a new profile before launching | `Import-MintDefaults.ps1 -Profile dev -Path C:/Private/defaults.json` |
| Update a closed profile's [team defaults](#team-defaults) | `Import-MintDefaults.ps1 -Team -Profile dev -Path C:/Private/defaults.json` |
| Open a [project](projects.md), run a local or WSL task | `Open-MintProject.ps1` |
| Retain or transfer a [terminal](terminals.md) | `Manage-MintTerminal.ps1` |
| Start, inspect or stop a [local service](services.md) | `Manage-MintService.ps1` |
| Open [WebView2 and SQLite](endpoints.md) blocks | `Open-MintEndpoint.ps1` |
| Connect a [TCP or serial device](README-MintDevice.md) | `Invoke-MintDevice.ps1` |
| Open the Windows [ActiveX window](README-MintRdp.md) | `Start-MintRdp.ps1` |
| Run a pinned [SSH task or SFTP transfer](ssh/README.md) | `mint-ssh.exe` |
| Preview [terminal actions](automation/README.md) or generate them in [Luau](luau/README.md) | `mint_automation.py` |
| Read one [device stream](automation/streams.md) from multiple scripts in a process | `mint_streams.py` |
| Define an interactive [tool](toolbox.md) | `mint_block.py` |
| Preview [repository metadata](handoff.md) for a local handoff | `New-MintHandoff.ps1` |

## Terminal Workbench

On Windows, use the right sidebar button on the tab bar or choose
**Terminal Workbench** in the command palette. The target at the top
follows the focused terminal. Select its name to switch terminals.
Drag the divider to resize the sidebar. Double-click to restore its width.

- **Quick** groups buttons by scene. Use the scene menu to create a scene
  or change its icon and color. Choose **+** to add a button. Use the grid
  button for automatic sizing, a list or two to four columns per scene.
  Drag to reorder or right-click for more actions. See [Quick commands](snippets.md).
- **Snippets** searches names, groups and command text. Pin or unpin a
  button here without deleting its snippet. Select the folder for the
  global library or a specific local project.
- **Sync** mirrors manual typing to selected terminals in the current split.
  Each SSH connection authenticates separately. Wait for login to finish.
  Switching focus stops the group. Stop syncing before entering secrets.
- **Logs** shows a read-only snapshot of the selected screen. Refresh it on
  demand, copy text or export to a new text file. Review it for secrets first.
  The old live filter and its toolbar button are retired.
- **Tools** opens the tool picker, run history and Agent context actions.
  A connected SSH shell also offers its SFTP page here.

See [quick commands and scratchpad behavior](snippets.md#quick-commands).

## Tools and snippets

In Settings, open **Tools and snippets** to find global entries and entries
for the current project. Type a name, a group, a scope or a type. Press Enter
when one match remains. The editor checks the original entry before opening.
You still choose a terminal and review the command before sending anything.
A custom tool keeps its own per-block permission check.

The terminal snippets list lets you save one draft per group in each scope.
Save before switching. Drafts are plain text, so keep credentials out of them.
Use **Fill** for text you want to edit at the prompt.

## Team defaults

Close all windows and the daemon for the destination profile first. The
`-Team` option accepts a local UTF-8 file such as
`{"revision":1,"font_size":16,"scrollback_lines":50000}`.
It leaves personal settings in place. Without `-Team`, the script only
initializes a profile that has no settings file.

In **Settings → Terminal → Team defaults**, choose **Follow team** for each
value you want to inherit on launch. Choosing the built-in value pins its
current number. You can import a previous team revision to roll back.
A damaged defaults file falls back to the last valid backup if available.

### Transfer personal settings

In **Settings → Terminal → Personal settings**, choose **Export…**, select
the terminal font size or scrollback limit, and save a new local JSON file
outside your Mint profiles. Only the selected choices travel. **Follow team**
uses the receiving profile's defaults. The file contains no terminal output,
connection details, paths or credentials.

Choose **Import…** to preview the current and proposed sources and values.
Check each change you want, then choose **Import selected**. **Undo import…**
can restore individual choices from the most recent import in this window.
It skips choices you have since changed. Reducing scrollback can discard
older output permanently, even if you later restore the limit.

## Windows ZIPs

See `PORTABLE.md` for a release archive and `PILOT.md` for a development
archive. Each ZIP includes the guide for
its own build. Use the SHA-256 published with the exact download and extract
into a new directory.

## Build and check

Use the pinned Rust toolchain, x64 MSVC, Windows SDK, CMake and Ninja.
The SSH, device and Luau helpers have separate lockfiles. Building the desktop alone
does not build them. The helper tests use uv to provision their environment.

~~~powershell
cargo build --locked -p tern --bin tern
./tools/mint/launcher/Build.ps1
cargo test --locked -p stencil-vcs --lib
cargo build --locked --manifest-path tools/mint/ssh/Cargo.toml
cargo build --locked --manifest-path tools/mint/device/Cargo.toml
cargo build --locked --manifest-path tools/mint/luau/Cargo.toml
cargo test --locked --manifest-path tools/mint/luau/Cargo.toml
./tools/mint/Test-MintProfile.ps1
./tools/mint/Test-MintProject.ps1
uv run tools/mint/ssh/check.py tools/mint/ssh/target/debug/mint-ssh.exe --desktop .
uv run --no-project python -B tools/mint/automation/test_mint_automation.py --luau
~~~

Mint extends `tern new session`, `tern new tab` and `tern split` with
`--direct -- PROGRAM [ARG ...]`. Use an absolute executable and separate
arguments. This skips shell expansion and avoids retaining a shell for
each task. It stores no replay command. Invoking a shell explicitly still
runs that shell and its normal argument semantics apply.
