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

For a dedicated WebView2 data directory, start a fresh profile with the
following launcher. It selects the installed WebView2 runtime and requests
a store under that profile. The setting applies when the window starts.
An already running window retains its original browser configuration.

```powershell
./tools/mint/Start-MintWebWindow.ps1 -Profile dev
```

Once the window is open, choose one ID explicitly. Omit either command if
you do not want that connection.

```powershell
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Profile dev -Id preview
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Profile dev -Id sample
```

- **Web** opens an HTTP or HTTPS address beside the focused block and hands
  control back to you. Press F12 in the browser block for native DevTools.
  The launcher opens no Chromium debugging port. User info, query strings
  and fragments are rejected. Pages in a window share browser data.
- **SQLite** opens an existing `.sqlite`, `.sqlite3` or `.db` file in a new
  read-only database tab. Relative paths resolve from the catalog. Network
  drives, UNC paths and linked directories or files are rejected.

Both launchers use the default window of the selected Mint profile. Pass
`-Executable` to select another Tern build. Keep local files and the profile
directory under your control. This launcher does not sandbox web content.

Run `./tools/mint/Test-MintEndpoint.ps1` with the same executable option
for a disposable native-window test. The fixture uses the Windows SQLite
library, an isolated WebView2 store and a loopback HTTP listener. It checks
the read-only open state, original file hash, page title and release of
automation control. HTTPS, sign-in, DevTools interaction and multiple browser
identities within one window require separate testing.
