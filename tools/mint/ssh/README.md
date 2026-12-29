# Mint SSH and SFTP

A standalone Windows pilot. Each launch opens a new russh transport. The
network process is mint-ssh.exe. Use on approved endpoints only. This tool
does not require installation of a daemon on the device. Separate launches do not pool connections. Interactive mode requests a remote
PTY and propagates size changes. Test console key mapping with the target
shell before relying on it.

From this folder, run `cargo build --locked`. Use a private, trusted JSON
file outside any checkout. A catalog is executable configuration. Never
accept one from a cloned project. Obtain the server's SHA256 fingerprint
through a separate trusted channel. A missing or changed pin fails closed.
For key authentication (`"auth": "key"`, the default), use an absolute
local OpenSSH Ed25519 private key path. Set `prompt` to true for an
encrypted key in an interactive console.

For interactive password login, set `"auth": "password"`, `"identity": ""`
and `"prompt": false`. Start `shell` in a terminal. After checking the
server fingerprint, the client prompts without echo for up to three
attempts. Leave the input empty to cancel. Never put a password in the
inventory or command line. Redirected input or output, tasks and background SFTP
require key authentication.

Remembering a secret is off by default. For a saved Windows connection,
opt in with `"remember": true` and password authentication or an encrypted
private key with `"prompt": true`. The first successful manual login saves a
local Windows Credential Manager entry unless the user opts out.
The client verifies the pinned host before trying the saved password.
A rejected saved password counts as one attempt. Entering a new password
updates the entry only after successful authentication. Cancellation leaves
the previous entry intact. Quick connections do not use stored passwords.

The desktop passes `--expected-sha256 HEX` and a single-record catalog at
an absolute `<profile>/shell-<id>.json` path. The credential is scoped to
that profile directory, record ID, username, host, port and host key pin.
Key passphrases use a separate namespace bound to the absolute identity path.
With the same arguments, replace `shell` with `credential-status` for
`saved` or `missing`, or `credential-forget` to invalidate the generated
catalog and remove the credential. Neither management command contacts
the server or prints a password. Test this flow on Windows with
`uv run --python 3.14 check_vault.py target/debug/mint-ssh.exe`. It uses
a random temporary profile and cleans up its own loopback credentials.

Connection settings may use a separate `credential-<id>.json` in the same
directory for these commands. It holds one `manager` profile with a 32-digit
lowercase hexadecimal ID. Pass `--expected-sha256 HEX CATALOG ID credential-set`
with 1–2048 UTF-8 bytes on redirected stdin. Close stdin after the secret,
without a newline. NUL, CR, LF, invalid UTF-8 and oversize input fail before
writing. Success prints `saved`. The helper makes no network request.

An empty pin places this setting in a pending entry inaccessible to login.
After the user confirms the host key, write the reviewed profile with that pin
and call `credential-promote` with the updated digest. This consumes the
matching pending entry, preserving an existing pinned credential. The result
is `saved` or `missing`. Status and forget only address the supplied scope.
Invalidate the old shell catalog when changing the profile or its secret.

For a server that requests a password and then a one-time code through
SSH keyboard-interactive, choose `"auth": "interactive"` with the same
empty identity and disabled key prompt. This method is available only
for an interactive `shell` or `files` prompt. It never falls back to a different method.
The client checks the host fingerprint before displaying any challenges.
Server text is labeled separately. Check the destination before replying.
Responses stay hidden even when the server requests echo. Leave a reply
empty to cancel. The client allows eight rounds, four questions per round
and twelve questions in total. Each response may contain up to 1024 UTF-8
bytes. Unsafe control characters and oversized challenges abort login.

### Windows desktop input copying

Keep `../sync_input.rs` with the source tree. The local daemon can request a
private pipe for a new desktop shell. This pipe accepts selected manual
input only after authentication, PTY and shell setup, and completed login
steps. Cancelling a login script or a required step timing out leaves this
shell unavailable for copying. Entering the local SFTP prompt ends an
active selection. Review each prompt before typing and stop before entering
credentials. The client cannot reliably detect a remote password prompt.

## Saved connection options

Use **Settings → Connections → SSH**. Older native profiles start with
direct access, no forwarding and no login steps. An independent SFTP
profile can also select a route.

- **Jump host** selects a saved SSH profile by ID. It may itself use one
  direct jump (two hops maximum, no proxy or cycles). For each hop, verify its
  fingerprint and configure password authentication or an unencrypted
  OpenSSH Ed25519 identity. The jump client checks the fingerprint before
  requesting a password. A saved password for the standalone jump profile
  is never read by a routed connection.
  Unlink dependents before changing its transport or deleting it.
  The target still uses its own fingerprint and authentication method.
  Only the target receives login steps and forwarding rules. Each jump
  host must allow TCP forwarding to the next endpoint.
- **SOCKS5** and **HTTP CONNECT** default to anonymous access. Entering a
  proxy username requires SOCKS5 username/password or HTTP Basic. There
  is no downgrade to anonymous access. Only use a trusted network as
  credentials on the proxy connection are unencrypted.
  The proxy or jump host resolves the target. A failed route stops the
  operation. There is no fallback to a direct connection.
- For routes needing passwords, use an interactive shell or files terminal.
  On the first interactive connection, verify the displayed role, account
  and host before entering the route password. The helper waits for the
  original desktop to confirm the target key. It checks the current profiles
  and continues on the same transport. Losing the confirmation window, an
  expired request, a changed profile or a rejected key cancels authentication.
  Background tasks and automated transfers require a route without password prompts.
- **When a connection stops**, check the reported stage. On a two-hop route
  `1/2` is the first jump reached from this computer and `2/2` is the jump
  nearest the target. Failure to forward from one hop to the next can
  indicate a forwarding policy or an unreachable destination. Check both
  before trying again. A handshake failure alone does not establish a
  changed key. If host key verification fails, verify the fingerprint
  independently. Never replace a pin just to reconnect. A refused jump
  password ends that attempt. Check the account and lockout policy before
  manually reconnecting. The target retains its own authentication rules.
  No input is replayed.
- **Forwarding** supports up to eight TCP rules per shell. Local example
  `127.0.0.1:18080 → localhost:8080` reaches port 8080 on the SSH server.
  Remote reverses those roles. Only request remote forwards on trusted
  servers. The client requests 127.0.0.1, rejects non-loopback origins and
  checks reported bindings. The server controls its actual listener.
  Failure to establish a configured fixed listener stops shell startup.
  Closing the shell shuts down local listeners and relays and requests
  cancellation of remote listeners. If the server does not confirm,
  close any attached file views to end the underlying SSH connection.
  All rules share a limit of 64 active connections,
  including connections awaiting authentication.
- **Forwarding** beside Files on an active Windows SSH shell lists the
  current listeners. Add a local rule, review the loopback port and the
  destination as seen by the SSH server, then apply. Other local programs
  can use that port. Editing or stopping a local rule also closes its
  active streams. To change the destination, choose a different local
  port or stop the old rule first, then add a new one on the same port.
  An occupied port leaves the previous rule intact.
  Refresh to check the list after an interruption. These changes apply
  only to this shell by default. Closing the dialog after confirmation
  does not cancel the request. Temporary rules also stop relaying if the
  managing desktop exits.
- **Save to profile** compares the live listeners with the original
  saved SSH profile. Select the changes you want to keep, review the
  selected additions and removals for the next login and confirm. A port move appears
  as a removal and an addition. Select both to keep only the new port.
  The current shell keeps running. A skipped SOCKS5 rule stays saved
  unless replaced. Its temporary password is never saved. If the
  profile or route has changed, reopen the connection before trying
  again. Older helpers and temporary connections cannot save changes.
- **Add remote forward** requests a listener on the server's
  `127.0.0.1` and sends accepted connections to a port on this
  computer's `127.0.0.1`. Other users of the server may reach this local
  service. Trust the server's binding policy before proceeding.
  **Stop and edit** cuts current streams first. After the server confirms
  the stop, choose a new server port and review the new rule separately.
  Cancelling the edit leaves the old rule stopped. Each remote port may
  be requested only once per session, including refused requests and
  saved rules (128 distinct ports total). SSH cannot distinguish a
  delayed connection to an old listener from one to a replacement.
  Only one remote edit may be pending. After two seconds without a
  reply the destination remains blocked. A late approval triggers
  cancellation. Refresh to check the result. If stopping fails, the
  server may still be listening, but the client blocks access to the
  destination. Use **Retry stop** or end the SSH connection.
  Existing sessions with older helpers only show remote rules.
- **Local SOCKS5** is an optional forwarding rule for an interactive SSH
  shell. Choose a free local port under **Forwarding**. After SSH login,
  check the displayed `127.0.0.1` ports before setting a separate temporary
  password (12–128 printable ASCII characters without spaces, input hidden).
  Press Enter with an empty password to skip all dynamic rules. A skipped
  rule or occupied dynamic port leaves the SSH shell and fixed rules
  available. If you set the temporary password, **Add SOCKS5** can start
  another listener from the shell's Forwarding panel, even if the saved
  port was busy. Edit to move to a free port or stop to close a listener.
  Moving or stopping closes active streams for that rule. A failed move
  leaves the original listener and streams intact. Local fixed and SOCKS5
  listeners cannot share a port. All SOCKS5 listeners in one shell use
  the same temporary password until the shell ends, even if all listeners
  have been stopped. Without a temporary password, configure a Local
  SOCKS5 rule and reconnect to set one. Older helpers show read-only rules.

  Configure a password-capable SOCKS5 client for `127.0.0.1`, the selected
  port, username `mint` and the password just set. Never reuse your SSH
  password or save this temporary password in a profile or login step.
  SOCKS5 authentication is cleartext on the loopback link. Any local process
  with the password can use the tunnel. Use only trusted clients. The
  helper retains this password in memory for this shell only. It requires
  a fresh choice on reconnect. Only TCP CONNECT is supported. The SSH
  server opens the destination connection subject to its forwarding policy.

  **Switching builds.** The first change saves a v10 connection list.
  Older builds keep their original list, even when the new list includes
  dynamic forwards. Do not replace a v9 file with a v10 copy. Older builds
  cannot read dynamic rules. Changes in separate lists are not synchronized.
- To open a saved SSH shell without running its login steps, choose
  **Settings › Connections › More actions › Skip login steps this time**.
  This action appears only on saved SSH profiles with steps. It still checks
  host keys and uses the saved route and authentication. It leaves the
  profile intact. The next regular open runs the steps as usual.
- **Login steps** send up to eight single lines in order after PTY and
  shell acceptance. Leave the prompt empty for an immediate send, or
  specify literal text such as `board$`. Each send appends CR. Manual input,
  including Ctrl+], cancels pending steps. The client stores commands
  in plain text. Use trusted commands only and never include secrets.
  The step counter shows waiting, skipped, sent and stopped states. A
  sent line has been written to the channel. Interactive shells do not
  report a reliable exit status for each line.
  In the native SSH login editor, select a named global snippet, fill
  its arguments and specify a distinct ready prompt. Review the target
  and every expanded line before appending to the draft. Only plain
  commands and self-contained Enter steps are supported. The editor
  blocks common credential patterns but cannot detect every secret.
  Editing the source later leaves saved commands unchanged. Opening a
  saved profile starts a fresh sequence. Reusing its generated launch
  record after disconnect or session restore skips the sequence.
- **Ctrl+]** in a shell opens a local SFTP prompt over the authenticated
  transport. Shell output is buffered up to 64 KiB while the prompt is
  active. Use `pwd`, `ls [path]`, `cd path`, `get remote file`, `put name`
  and `exit`. Paths with spaces need no quotes. The remote directory starts
  at the SFTP home, independent of shell changes. Use absolute paths to
  navigate above home. The local working directory is printed on entry.
  Downloads use the remote basename. Uploads take a plain local filename.
  Both create new files only, up to 256 MiB per transfer. A failed upload
  can leave a partial remote file. Opening a separate `files` terminal
  authenticates again and starts no shell, login steps or forwards.

The native picker resolves jump IDs into a snapshot of the chain. A manual
inventory can use up to two nested `jump` hosts, each with its own ID, pin and key or password mode, or
`"proxy":{"kind":"socks5","host":"localhost","port":1080}` (also `http`).
For an authenticated proxy, add `"user":"operator"` to the proxy object.
Never add a password to the file. Run `uv run --python 3.14 check_jump_password.py target/debug/mint-ssh.exe`
to test password routes against temporary loopback servers. Run
`uv run --python 3.14 check_hops.py target/debug/mint-ssh.exe` for two hops.

Shell options are arrays such as
`"forwards":[{"direction":"local","listen":18080,"host":"localhost","port":8080}]`
and `"login":[{"expect":"board$","send":"pwd"}]`. The remote direction is
`remote`. A local SOCKS5 rule uses
`{"direction":"dynamic","listen":1080,"host":"","port":0}`.
The destination comes from the authenticated client. Use only trusted inventories.
On Windows, test this mode with
`uv run check_socks.py target/debug/mint-ssh.exe` against temporary loopback fixtures.

For prompts that vary, use a login sequence like this one.

~~~json
{
  "login": [
    {"expect":"Choose [0-9]+:", "regex":true, "optional":true, "timeout":3, "send":"1"},
    {"expect":"board$", "send":"pwd"}
  ]
}
~~~

If the menu appears, the first step selects option 1. If the shell prompt
appears first or three seconds pass, the client skips the menu. Only
optional steps can be skipped. A required step that times out stops the
whole sequence and leaves the shell open. Each step has its own timer,
from 1 to 120 seconds. Omitting it or setting it to 0 gives 15 seconds.

Use a distinct prompt terminator. A match can trigger as soon as the
prompt is complete, including across SSH packets. Matching ignores ANSI
color changes and terminal titles, and retains up to 8 KiB of prior output.
Patterns use Rust regex syntax with UTF-8 text by default and support
neither lookaround nor backreferences. Nonempty patterns must not match
empty text. Each compiled expression and its DFA cache have separate
1 MiB limits. The prompt and sent line allow 256 and 1024 UTF-8 bytes
respectively. The sent line is literal, with no capture substitution.

The optional host fields `keepalive` and `timeout` use whole seconds.
Keepalive defaults to 30 seconds. Set it to 0 to disable it or choose an
interval from 1 to 3600. The login timeout accepts 1 to 120 seconds.
Omitting it or specifying 0 gives the default of 15 seconds. For key
authentication this covers connection and authentication together. For
password and keyboard-interactive it applies separately to the connection
and each network exchange. Time spent typing is excluded.

To inspect one selected host before adding it, run
`./target/debug/mint-ssh.exe --fingerprint board.example.invalid 22`.
This prints one OpenSSH SHA256 fingerprint and stops before user
authentication. Append an optional timeout of 1 to 120 seconds, or use
0 or omit it for the eight-second default. The query saves nothing.
Compare the entire result with the fingerprint from the administrator
before using it. Stop and investigate any mismatch.

For a one-off password session without an inventory, run
`./target/debug/mint-ssh.exe --quick-shell HOST PORT USER SHA256:FINGERPRINT`
with the independently verified fingerprint. Only these four arguments are
accepted. Type the password in the terminal after the host check. The
client never writes a host entry for this session.

The desktop app passes `--expected-sha256 HEX` before the inventory path.
This optional argument takes the lowercase SHA-256 of the inventory bytes,
including any UTF-8 BOM. A mismatch stops the client before parsing, key
loading or connection. After editing the file, review it again before updating the expected digest.

~~~json
[{
  "id": "board1",
  "group": "test/boards",
  "host": "board.example.invalid",
  "port": 22,
  "user": "developer",
  "fingerprint": "SHA256:REPLACE_WITH_THE_CONFIRMED_FINGERPRINT",
  "identity": "C:/Keys/board_ed25519",
  "prompt": true,
  "tasks": { "build": "cd src && make" }
}]
~~~

~~~powershell
$client = './target/debug/mint-ssh.exe'
& $client C:/Private/devices.json
& $client C:/Private/devices.json board1 shell
& $client C:/Private/devices.json board1 run build
& $client C:/Private/devices.json board1 ls src
& $client C:/Private/devices.json board1 put sample.c src/sample.c
& $client C:/Private/devices.json board1 get src/result.log local.log
~~~

An explicit run sends a named command. The remote shell interprets the
exact trusted command. Neither task arguments nor secrets are substituted.
Transfers require a new destination. If interrupted, check for a partial
upload before retrying. A lost connection does not guarantee a remote task
stopped. There is no automatic command replay.

## Background jump probe diagnostics

For a background jump probe only, the desktop sets
`MINT_SSH_PROBE_DIAGNOSTIC=1` on the child process. On failure, it accepts
a single stderr line `MINT-SSH/1 SITE REASON` (LF or CRLF) only with exit
code 1 and empty stdout. Sites are `jump` for one hop, `first` and `second`
for two hops, and `target` for target fingerprint discovery. The desktop
checks the code against the selected topology and shows local translations.
Unknown codes, extra output and older clients use the generic error.
Successful probes still print only the fingerprint. The first connection
through a password jump uses the interactive terminal and the original
approval flow instead.

## Windows login overlay

`--gui-login-version` returns `1`. To opt in on a new `shell`, `files` or
`--quick-shell` launch, put `--gui-login` immediately after
`--files-channel <id>:<pid>`, before any route or script choice. Connect
within 15 seconds to `\\.\pipe\tern-mint-auth-<id>` using the same process
checks as the files channel below. The helper sends `start` before opening
any required first-route trust pipe. Terminal launches without this flag
keep their console prompts.

The UTF-8 JSON Lines stream includes connection stages and one masked
`prompt` at a time. The client replies with `{"op":"answer","id":1,"secret":"…"}`
or `{"op":"cancel","id":1}`, using the current prompt ID. An optional
`"remember":false` disables saving that answer. An answer cannot enable
storage for a profile which has it off. Jump, proxy, keyboard-interactive
and local SOCKS5 answers are never saved. Only a `dynamic` prompt accepts
an empty answer to skip local SOCKS5 without closing the shell.

There is no timer on user input. Disconnecting before `ready` cancels the
launch. After `ready`, closing the overlay leaves the SSH session running.
`input:true` indicates the shell accepted its PTY and finished all login
steps. A required step timing out restores manual control with `input:false`.
Use `uv run --python 3.14 check_gui_login.py target/debug/mint-ssh.exe`
to exercise this flow with synthetic identities in an isolated console.

## Share a shell login with the Windows file view

The desktop can prepend `--files-channel <id>:<pid>` to a digest-checked
`shell` or `--quick-shell` invocation. Use a fresh random 32-character
lowercase hexadecimal ID and the GUI process ID in decimal for each launch.
Never restore or persist this address. The helper holds a handle to that
process before authentication, checks its user SID and elevation, and
creates `\\.\pipe\tern-mint-files-<id>` only after authentication. The
pipe is local, first-instance-only, restricted to that account, and
accepts only the specified live process. An unavailable pipe leaves
the terminal usable. The client should open at identification level
and verify the server PID and trusted executable before sending paths.

The byte stream carries UTF-8 JSON Lines. Requests are at most 32 KiB
and replies 256 KiB, including the newline. Check the first message
`{"event":"ready","version":1,"upload_stamp":1,"file_ops":1,"transfer_pause":1,"download_mtime":1,"host":"…","port":22,"user":"…"}`
against the selected running shell. Send one operation at a time with
a fresh positive integer ID. Only its controls can overlap it. A missing
capability means the corresponding requests must not be sent.

```jsonl
{"op":"list","id":1,"remote":".","offset":0}
{"op":"get","id":2,"remote":"images/board.bin","local":"C:\\Temp\\board.bin","size":8192}
{"op":"put","id":3,"remote":"build/notes.txt","local":"C:\\Temp\\notes.txt"}
{"op":"cancel","id":3}
```

Replies echo the request ID. A `listing` has up to 200 entries with
`name`, `kind` and nullable `size`. Optional `mtime` (Unix seconds)
and `mode` (numeric permission and special bits, mask `0o7777`) come
from the directory listing. When `truncated` is true, increase
the optional offset by the number returned, up to 100,000. Each page
rereads the directory, so a changing directory can reorder entries.
`skipped` indicates invalid names or a directory response limit.
`progress` and `done` report `bytes` and `total`. `error` and `cancelled` carry
a message. After progress, wait for a terminal reply before sending another
operation. Unknown fields, malformed frames or overlapping operations
close the file connection. No operations are replayed.

### File actions

When `file_ops` is 1, a user can open a small text preview, create one
directory or rename an entry within its current directory. Use full
SFTP paths and confirm the new name before submitting a change.

```jsonl
{"op":"preview","id":4,"remote":"build/notes.txt","size":236,"mtime":1700000000}
{"op":"mkdir","id":5,"remote":"build/logs"}
{"op":"rename","id":6,"remote":"build/notes.txt","to":"build/notes.old","expected":{"kind":"file","size":236,"mtime":1700000000}}
```

A preview requires the listed size, at most 65,536 bytes. The `text` event
returns a UTF-8 `text` string. The helper checks the opened file, length
and end of file. It rejects control characters other than tab, CR and LF,
as well as invisible direction controls. Nothing is written to the terminal
or to a local file.

Both name changes return `changed` on success. Refresh the directory
afterward. A rename uses the non-replacing v3 operation. Files and
directories are eligible, links and special files are refused. Pass the
listed `kind` (`file` or `dir`), `size` and `mtime` in `expected` when
renaming and the listed `mtime` when previewing. Unavailable sizes or
times in `expected` can be null. The helper checks supplied values before
acting. This detects common changes but cannot lock remote paths against
concurrent edits. Cancellation after a change was sent cannot undo it.
If the channel disconnects, refresh before retrying.

### Transfers

When `transfer_pause` is 1, a `get` or `put` can pause and resume within
the same connection. After the first progress report and while bytes
remain, send `{"op":"pause","id":7}` using the transfer's ID. Wait for
a `progress` event with `paused: true`. The copy stops between chunks
and keeps its source and staging handles open. The underlying transport
may finish buffered I/O. Send `{"op":"resume","id":7}` to continue, or
cancel to discard the staged transfer. A terminal event takes precedence
if the transfer finishes first. Interrupted transfers cannot resume after
reconnecting.

If `download_mtime` is 1 and the directory entry has a modification time,
send the original `mtime` (Unix seconds) with `get`. The helper checks it
before opening the source. Omit this field for older helpers. Older clients
can keep sending `get` without it.

Downloads check the remote name and the open handle at startup, upon
resuming and before publishing the staged file. Both must still refer to
regular files of the expected size, with any previously available modification
times unchanged. These checks can miss same-size replacements when the
server omits timestamps or a file changes within one second. SFTP v3
provides second-resolution timestamps. On cancelled or failed uploads the
helper allows bounded time to close the remote writer before removing its
temporary file.
If cleanup cannot be confirmed, check the remote directory for a leftover
`.mint-*.part` file.

Transfers require a local absolute disk path and a remote path without
traversal or links. Optional `size` checks the selected source length.
The Windows desktop checks for `upload_stamp: 1` before previewing an
upload. With an older helper it offers listing and downloading, but asks
the user to update and reconnect for uploads. A legacy client may still
send `put` without `stamp`, as in the example above.

For reviewed desktop uploads, `put` includes both `size` and `stamp`.
The latter comes from the selected file's Windows handle and contains
the volume serial (`volume`), 16 file ID bytes (`file`), and native
last-write and change times (`written`, `changed`). Only the selected
file's metadata is inspected before confirmation. Keep these fields in
memory and on the private channel only. The desktop retains the same
review when changing a destination name or retrying. The helper checks
the handle used for reading before opening SFTP. A missing, unreadable
or mismatched source returns an error with code `source_changed`.
Select the current file explicitly to start a new review.

This check detects common editor replacements and in-place writes.
It requires a filesystem that reports file identity and does not prove
content equality if metadata is preserved or reused. It does not detect
aliases between local and remote storage.

Downloads stage beside the destination and publish without replacement.
Uploads create an exclusive temporary file, check the size, then use
standard non-replacing SFTP v3 rename. Cancellation before publication
discards the staged file. A rename already sent may finish. Forced
termination or link loss can leave a `.mint-*.part` file or an uncertain
result. Refresh before retrying.

Closing the pipe cancels its active request. The GUI can reconnect while
the shell runs. After natural shell exit, an already attached view keeps
the authenticated transport until that pipe or the SSH session closes.
Killing the PTY process ends both. The pipe never injects input into
the shell. Ctrl+] remains available independently. Run the isolated
Windows check with `uv run --python 3.14 check_channel.py target/debug/mint-ssh.exe`.

## Browse and download

Use a trusted inventory with a confirmed host fingerprint and a key
which can be loaded without prompting. Omit `prompt` or set it to false.
Both `list-json` and `get --max-bytes` reject `prompt: true` before connecting.
The ordinary `get REMOTE LOCAL` can request a passphrase in a terminal.

~~~powershell
$client = './target/debug/mint-ssh.exe'
$inventory = 'C:/Private/devices.json'
$digest = (Get-FileHash -Algorithm SHA256 -LiteralPath $inventory).Hash.ToLowerInvariant()
& $client --expected-sha256 $digest $inventory board1 list-json .
& $client --expected-sha256 $digest $inventory board1 list-json logs
& $client --expected-sha256 $digest $inventory board1 get logs/run.txt run.txt --max-bytes 67108864
~~~

On success `list-json` writes one UTF-8 JSON object to stdout. Check the
exit status before parsing. Each entry contains its basename, kind
(`dir`, `file`, `link` or `other`) and the server's byte size or `null`.

~~~json
{"entries":[{"name":"logs","kind":"dir","size":null},{"name":"report.txt","kind":"file","size":84}],"truncated":false}
~~~

Listings return at most 200 entries in server order, with a 10-second
SFTP deadline. A true `truncated` flag means there may be more entries
or that an unusable name was skipped. Select a narrower directory to
continue. Printable POSIX names can include characters such as `:` which
are unsuitable for Windows. Never use server names as unchecked local
paths. Directory entries are advisory and may change.

For browsing and downloading, use POSIX paths with up to 64 components
of at most 255 UTF-8 bytes each, 4096 bytes total. A single leading slash
is allowed. Use `.` or `/` to list the login directory or root. Empty,
`.` and `..` components, backslashes, colons and control characters are
rejected. Directory components must be directories, downloads require
regular files with a known size, and links are refused. These checks
rely on the server's reported attributes. SFTP cannot lock names against
concurrent changes or detect every same-size modification.

Choose a fresh local filename in an existing trusted directory without
links or parent traversal. The client checks the remote size before,
during and after the transfer, syncs a temporary file in that directory,
then publishes it without replacing any existing path. The optional
`--max-bytes N` sets a byte ceiling and a 90-second SFTP deadline. Plain
`get` keeps support for larger files without these extra limits. A
reported transfer failure discards the staged file. Abrupt process
termination or power loss can leave a `.mint-*.part` file. Inspect it
before removing it. No transfer is resumed automatically.

## Upload selected files before a build

`put-tree` takes a trusted local UTF-8 JSON plan. Store it and the inventory
outside the checkout. The root is an absolute local directory common to
all selected repositories. List individual files with forward slashes and
the exact on-disk spelling. Contents come from the working tree, including
uncommitted edits and untracked files. No repository history, deletions or
unlisted files are synchronized.

~~~json
{
  "root": "D:/Work/Device",
  "directory": "build-007",
  "files": ["Components/app/main.c", "Libs/driver/device.h", "Makefile"],
  "task": "compile"
}
~~~

Omit `task` for an upload only. Otherwise define the name in the inventory's
`tasks` map, for example `"compile": "make"`. Confirm the command in the
trusted inventory. It must be suitable for running inside the new directory.
Use a dedicated private account directory on a trusted server. The server
must provide a POSIX shell and the same starting directory for SSH and SFTP.

~~~powershell
$client = './target/debug/mint-ssh.exe'
$catalog = 'C:/Private/devices.json'
$plan = 'C:/Private/selection.json'
& $client $catalog board1 put-tree $plan
# After reviewing the destination, task, paths and file hashes, paste the approval.
& $client $catalog board1 put-tree $plan --apply REVIEWED_SHA256
~~~

The preview makes no SSH connection. Its approval binds the endpoint, host
pin, identity path, root, destination, ordered file hashes and named command.
Rerunning with `--apply` reads the files again before connecting. A mismatch
requires a new review. The accepted in-memory bytes are the ones uploaded.
Do not edit the checkout during snapshot creation. Files are read individually.

The client opens one pinned connection, creates a new directory directly
under the SFTP starting directory, creates subdirectories and exclusively
creates each file. It closes the file, reads it back and compares the bytes.
It reports each verified path as a JSON line. After all files verify and the
SFTP channel closes, the optional command runs on the same SSH connection.
It first changes to the selected directory and exits with 125 if that fails.
The remote task output and exit code follow. No action rolls back a task
which has already started.

**On failure** the client reports unverified paths and skips the task on
transfer or verification errors. Interrupted transfers can leave a partial
directory. Never assume an existing directory is yours. Inspect the directory
on the server, remove only files you have identified as this run's output,
and choose a fresh name for a reviewed retry. There is no automatic cleanup,
resume, overwrite or atomic publish. Avoid concurrent server-side changes.
SFTP path checks cannot lock a directory against another process.

Limits are 64 KiB for the plan, 1–128 files, 8 MiB per file, 64 MiB total
and five minutes for the SFTP stage. Use a fresh directory name starting
with an ASCII letter or digit, up to 64 letters, digits, underscores or
hyphens. Relative paths support up to 16 components and 512 bytes. Each
component accepts up to 128 ASCII letters, digits, spaces and `._+-`.
Hidden components, Windows reserved names, links and common credential
paths or private key markers are rejected. This filter cannot identify
every secret. Review the actual file contents before approval.

## Build a reviewed change package on Linux

Use the project's remote build action to approve a specific SSH host, local
snapshot, baseline directory, argv and optional output files. This operation
needs an interactive Windows console, a pinned host and an SSH server that
accepts non-PTY exec with binary stdin/stdout. It supports the catalog's usual
routes and authentication, including interactive prompts. It skips shell
login steps and port forwards. The lower-level invocation is

~~~text
mint-ssh.exe --expected-sha256 CATALOG_SHA256 CATALOG HOST_ID build-checkout ABSOLUTE_BUILD_JSON PLAN_SHA256
~~~

Windows builds keep artifacts on the server by default. With a non-empty
artifact list, choose **Receive artifacts** in the final review to save a copy
for that run only. Choose an existing, trusted local directory outside the
project and Mint profile. No links, device names, conflicting paths or existing
run folders are accepted. This adds `--receive DIRECTORY DIRECTORY_ID` after
the plan digest. The ID is the volume serial, file index and creation FILETIME
as 8, 16 and 16 lowercase hex digits. The directory stays local.

On success, each side buffers at most 64 MiB of combined artifact data.
The helper checks the command plan, input digest, remote directory, exit
status, file lengths and SHA-256 hashes before publishing a new
`mint-build-<run_id>` directory. It contains `receipt.json` and the original
relative paths under `files/`. Mint never opens or executes these files.
These checks rely on a trusted build host and do not certify the firmware.

A failed or cancelled transfer does not retry the build. Check the exit
code and the remote run directory before deciding whether to rebuild.
A local `.mint-build-<run_id>.partial` folder is incomplete. Discard it only
after checking the run ID and waiting for the helper to exit.

Use lowercase SHA-256 of the exact reviewed bytes. `build.json` sits beside
the exported `manifest.json`, empty `.mint-change-package` marker and selected
payload under `files/`. Supply UTF-8 without a BOM. For example, replacing
the digest and generating a fresh random 128-bit lowercase hex ID for each
approved build,

~~~json
{
  "format": "mint-remote-build-v1",
  "manifest_sha256": "<sha256 of manifest.json>",
  "base": "/srv/baselines/product",
  "run_id": "<32 lowercase hex digits>",
  "argv": ["make", "-j2"],
  "artifacts": ["build/app.bin"]
}
~~~

Use a dedicated non-root Linux account with an ordinary absolute home
matching the account database, Python 3.9+ as `python3` and Git in
`/usr/bin/git` (recommend 2.31+). Prefer read-only baselines and keep them
stable. A standard full clone of each repository must exist at the same
relative path, checked out at the reviewed base commit. For local clones
use `--no-hardlinks`. Linked worktrees, shared object stores, partial or
shallow clones, metadata links, Git config includes, tracked links and
submodules are unsupported. A parent may not track a child repository
or its contents. Only Git object bytes and the executable bit are used.
The working files, staged changes, checkout filters and LFS smudging are
excluded. Review any untracked content and secrets before approving.

By default the base of each repository is its local HEAD. To build with
unpushed commits, open **Repositories** in the project's changes preview
and select the remote checkout's exact ancestor for each affected repository.
Review all net changes from that base to local HEAD. Only a linear range of
up to 32 commits per repository is supported. No Git history, intermediate
files or commit messages are uploaded. The `mint-local-changes-v2` manifest
records the selected bases, HEADs, counts and final file sources. Explicitly
selected working files override committed bytes, including deletions.
Unselected edits are excluded. Review the final file list before approving.
The original format still applies without a range. A diverged remote HEAD,
unsupported path, mode change or invalid range requires a new review.

Select **Check remote edits on listed paths** for a single build if you
also edit the host checkout. This adds `compare_disk: true` to the
reviewed plan. After receiving metadata, the worker checks only manifest
paths against the earlier base and the selected inputs, including deletions
and the owner execute bit. A match with either is allowed. A conflict or
unreadable path stops the build before file upload. The check runs again
before launch, when uploads can already be on disk. Compare the reported
path on both machines and review a new build to proceed. Neither check
returns remote file contents or hashes, imports edits or updates the checkout.

This uses Linux `/proc/self/fd` and reads up to 128 MiB per file and
256 MiB per pass. Missing parent directories, links and non-regular files
stop the check. The samples exclude the index, unsaved edits and unlisted
files. They cannot detect changes outside the samples or prove the entire
checkout matches. Leave the option off to skip reading host working files.

When the host already has the newer commits, select **Require commits
on host** in **Review remote build**. This applies to all selected ranges
for this run only. The host must still have each earlier base checked out.
Mint checks each single-parent chain back to that base and both endpoint
trees, including file modes, additions, deletions and selected overrides.
The host first receives the plan and manifest, including paths, arguments
and checksums. Missing objects or a mismatched chain stop the build before
any selected file content is sent. The host extracts the newer version
from its existing objects and receives only selected disk edits. A later
HEAD change or a failed input check can still stop the build. Mint never
fetches, uploads history, updates branches or retries in another mode.
The check makes no claim
about a branch name or files in intermediate revisions.

This option uses `mint-remote-build-verified-v1` in `build.json`. The
required `upload_bytes` counts only `disk` and `overlay` data in manifest
order. The v2 manifest's `payload_bytes` still covers the complete local
package. The worker separately bounds reads of the earlier bases to
2 GiB and 150,000 entries, with a 256 MiB budget for tree data, range
commits and earlier paths. The host's `result.json` adds `verified_ranges`
with each repository path, base, tip, commit count and both tree IDs.
The input digest covers regular file paths, sizes, modes and content after
selected edits. Different modes can leave different empty directories
with the same file digest.

The client checks the plan, manifest and all selected bytes before
connecting. The server uses a fixed embedded worker. It creates
`$HOME/mint-build-<run_id>` exclusively, checks HEADs and object hashes,
then receives the selected file bytes. A deletion omits only the matching
baseline file in the fresh input tree. After checking the input inventory,
digests and HEADs it launches argv once in `src/` without shell interpolation.
The compiler receives closed stdin and a minimal environment with private
`HOME` and `TMPDIR` under the run directory. **Run only trusted commands and
trusted source.** These processes retain the account's filesystem and network
permissions. Use OS isolation for untrusted builds.

The terminal shows the run path, input hashes, UTF-8 output from both streams,
build exit code and requested artifact hashes on success. The run retains
the original plan and manifest. A completed run writes `result.json`, including
the compiler exit code. A verification failure can leave a partial directory
without a result. Ctrl+C requests cancellation. Connection loss can leave the
outcome unknown. A started command may already have had side effects and
background processes can survive. Inspect the run before approving a new
build. No automatic retry, reuse, cleanup or artifact download takes place.

Limits include 64 KiB for the plan, 1 MiB for the manifest, 32 repositories,
128 selected files (8 MiB each, 64 MiB total), 100,000 baseline files
(128 MiB each, 2 GiB total), 64 single-line arguments of up to 4096 UTF-8
bytes each and 16 relative artifact paths (512 MiB per ordinary file).

To check the worker offline on Linux, run `uv run check_checkout_disk.py`
as a non-root user with Git in `/usr/bin/git`. It uses disposable repositories
and local pipes without an SSH server.

For a local test, run `uv run --python 3.12 check_checkout.py target/debug/mint-ssh.exe`
on Windows with Git for Windows and non-root WSL Ubuntu. The fixture binds
only to loopback, compiles a synthetic Python file and simulates the account
home lookup inside a private temporary tree. It needs no SSH service in WSL.

## Project tasks and loopback checks

To open a dedicated block, add an entry to the trusted project tasks array.
Use the absolute path to the client from your own build or checked package.

~~~json
{"name":"build-board1","program":"C:/Mint/tools/mint/ssh/target/debug/mint-ssh.exe","args":["C:/Private/devices.json","board1","run","build"]}
~~~

Run `uv run check.py target/debug/mint-ssh.exe` for local tests. Append
`--desktop ../../..` to include a built Mint desktop. The temporary servers
only bind to loopback. On Windows, a private ConPTY also checks hidden
password and OTP input, multiple rounds, quick sessions, cancellation,
retries, hostile prompts and rejection before prompting. Loopback tests
also observe SSH keepalive traffic and timeouts against a silent listener.
The servers use fresh
keys and separate ports. This checks a PTY via a pipe, status and stream
delivery, host rejection, safe SFTP creation, the project task path, and
16 simultaneous transports. It checks bounded directory listings,
interrupted downloads, size changes and concurrent destination creation.
It also checks preview isolation, stale approvals,
exclusive tree creation, interrupted and altered uploads, and a two-repository
project task. The loopback fixture compiles known Python syntax without
executing any uploaded code. It does not measure desktop rendering or
physical network latency.
