# Open Web and SQLite blocks on Windows

Use Windows PowerShell 5.1 or PowerShell 7. Keep a trusted UTF-8 JSON catalog
on a local drive outside downloaded projects. Never store passwords, tokens
or private links in it. Use a unique ID per endpoint and slash-separated groups.

```json
[
  {"id":"preview","group":"dev/web","type":"web","url":"http://127.0.0.1:8765/"},
  {"id":"sample","group":"dev/data","type":"sqlite","path":"./sample.sqlite"}
]
```

From the checkout root, list a group and its descendants or preview one ID.
These commands open no connections.

The list shows normalized web URLs. Use four decimal octets without
leading zeros for IPv4. To bind a later open to a reviewed catalog, pass
its SHA-256 hex digest as `-ExpectedSha256`. The script checks the raw bytes
before parsing them.

```powershell
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Group dev
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Id sample -Describe
```

## Choose a browser sign-in

Launch a Mint profile with the installed WebView2 runtime. Close older Mint
windows before upgrading. The first time you use the new sign-in stores,
**sign in again**. Mint leaves the old shared browser data in place and
does not copy account data into the new stores.

```powershell
./tools/mint/Start-MintWebWindow.ps1 -Profile dev
```

The regular Mint launcher uses the same per-profile WebView2 directory.
In a native browser block, press the account icon in the address bar before
entering a URL. Choose the shared store in the current Mint profile, the
session, the repository when available, or **New sign-in environment**.
Give each account a different name. Reuse that name to return to its
cookies and local storage. Choose a default for new blocks under
**Settings › General › Browser**.

Switching environments reloads all tabs in that browser block, including
their existing addresses. Start from a blank block for an address that
may contain sign-in details. **Temporary browsing** gives each web view
a separate InPrivate session. Reopening a temporary page starts fresh.
The block and its URL can still be restored. Downloaded files, browser
metadata and addresses are outside the temporary sign-in guarantee.

For the current page, select **Open page DevTools** in the same account
menu or press **F12**. Use Console or Network there. This action opens
WebView2's own inspector locally without enabling a remote debugging port.
Keep the inspector and any data you copy from it private.

For a quick check on a regular Windows web page, use **Start page diagnostics**
in the account menu. Choose **Mark before next action** just before you
manually run a query on that page. Repeat up to eight times, then choose
**Stop and review events**. Each group shows when HTTP statuses and console
levels arrived relative to its marker. A response to an earlier request
can appear in a later group. These times cannot identify the request,
measure its duration or prove that an action succeeded.

Only the last 128 events are retained. Check the omitted count and when the
console listener connected. Hiding the page or changing its address ends
collection and discards the recording. Only one page per window can record.
Markers stay in memory and never interact with the website. **Export selected**
saves just the checked statuses and levels with times relative to recording
start, without markers, addresses or message text.

Mint requires a current WebView2 runtime with profile support. It checks
the configured data directory and requested profile before navigating.
If startup fails, update the runtime, check that this profile's WebView2
folder is writable and has no directory redirects, and remove conflicting
WebView2 data folder or debugging overrides. The Mint window uses WebView2
even when a WPE engine preference is present. A request requiring a
per-page proxy cannot open directly in that environment.

## Open a catalog endpoint

Once the window is open, choose one ID explicitly. Omit either command if
you do not want that connection.

```powershell
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Profile dev -Id preview
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Profile dev -Id sample
```

- **Web** opens an HTTP or HTTPS address beside the focused block and hands
  control back to you. Press F12 in the browser block for native DevTools.
  The launcher opens no Chromium debugging port. User info, query strings
  and fragments are rejected. This script uses the Agent environment.
  Use a native browser block for a personal login.
- **SQLite** opens an existing `.sqlite`, `.sqlite3` or `.db` file in a new
  read-only database tab. Relative paths resolve from the catalog. Network
  drives, UNC paths and linked directories or files are rejected.

Both launchers use the default window of the selected Mint profile. Pass
`-Executable` to select another Tern build. Keep local files and the profile
directory under your control. This launcher does not sandbox web content.

## Script migration

Mint limits `tern browser` and the Lua browser relay to Agent pages.
Use `open` without a profile to create a page in the default Agent store.
Give `profile` a nonempty string for a different script store. Even a name
matching a personal environment has separate data. An explicit null profile
and requests to drive a user page return an error. Older pages outside the
new Agent stores must be reopened through the script API. The user setting
for the agent's starting profile does not override this boundary. Releasing
control leaves an Agent page accessible to subsequent script calls.

These are browser identity and API boundaries. Scripts running as the
same OS user still need to be trusted. Explicit development control sessions
can inspect pages directly. Do not expose that control channel to others.

Run `./tools/mint/Test-MintEndpoint.ps1` with the same executable option
for a disposable native-window test. The fixture uses the Windows SQLite
library, an isolated WebView2 store and a loopback HTTP listener. It checks
the read-only open state, original file hash, page title and release of
automation control. HTTPS, sign-in, DevTools interaction and multiple browser
identities within one window require separate testing.
