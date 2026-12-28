# Local development services on Windows

Right-click **+** and choose **Local services**, or find it in the command
palette. Add a definition in the block or import one from a trusted file.
Review the exact executable, arguments, working directory and ports. Import
does not start the process. Start it explicitly and follow stdout and stderr
in the block. Closing the view leaves a running service intact. Reopen
**Local services** to inspect it, stop it or restart it. After a reboot
check the definition and start the service again.

Select **Both**, **Output** or **Errors** to read a stream. The two streams
are grouped by source. They do not share a timestamp. **Pause** freezes the
displayed text while the worker keeps writing and the status keeps updating.
**Resume** shows the latest tail. During a long pause older output can
rotate away.

The worker drains stdout and stderr independently, including partial lines
as soon as the program flushes them. Programs may buffer their own output
when connected to pipes.

## Manual standard input

**Start** and **Restart** close the new process's stdin immediately. For a
program that accepts commands over a pipe, choose **Start with stdin** and
review the launch. This enables manual input for this instance alone. A
definition, import or restored pane cannot opt in. Use an ordinary terminal
for applications that need a console, raw keyboard events or a PTY.

1. Select the running service and choose **Write stdin**. Check the program,
   PID and run ID. A new observer has no pending input. Closing the view
   discards its draft and keeps the service and its input pipe open.
2. Select **UTF-8** for the exact text or **+ LF** / **+ CRLF** to append
   one line ending. Enter edits the draft. In **HEX**, supply pairs of
   digits such as `00 7F FF 0A`, with optional whitespace between bytes.
   Invalid or oversized drafts are rejected as a whole.
3. Choose **Preview**, inspect the byte count and pages of hex, then
   **Send once**. The limit is 65,536 bytes. The hex view is authoritative
   when a UTF-8 character spans two pages. A competing write, a changed
   definition or a new process invalidates an earlier review.
4. Choose **Close stdin (EOF)** and confirm to discard the draft and
   permanently close this run's input. The program can read buffered bytes
   first and may exit. To reopen stdin, stop the process if necessary and
   start a fresh instance with input enabled.

The worker writes one confirmed operation at a time in chunks of at most
4096 bytes. Counts describe bytes accepted by the pipe. Only the service
can say whether it processed them. After 1.5 seconds of backpressure, the
worker reports the accepted prefix and discards the rest. If a receipt is
lost, check the run before deciding what to send next. Nothing retries
automatically. Closing the pane cannot undo an already confirmed operation.

Use the same local account, privilege level, Windows session, profile and
application path to reconnect. Input is independent of terminal broadcasts,
shell keys and agents. The worker keeps only per-run status, sequence and
byte counts. The service itself can echo or log what it receives. Never
enter credentials. Run `Test-MintServiceInput.ps1` to check a disposable
local service with synthetic bytes, full pipes, reconnects and EOF.

## Command-line use and file format

Run `Manage-MintService.ps1` with Windows PowerShell 5.1 or PowerShell 7.
Choose a trusted UTF-8 JSON file explicitly. For a local Bun installation, save this example beside an existing
`app` directory containing your own `server.js` HTTP server.

```json
{
  "name": "preview",
  "program": "bun.exe",
  "args": ["server.js", "--port", "8765", "--host", "127.0.0.1"],
  "cwd": "./app",
  "port": 8765,
  "log": "preview"
}
```

Use an absolute local executable path or an `.exe` filename on PATH. Relative
working directories resolve from the JSON file. Provide a string array for
`args` (empty is fine). Service names and log prefixes start with an ASCII
letter and accept letters, digits, underscores and hyphens up to 63 characters.
The optional TCP port observes the service's own configuration. Set the actual
bind address and port through the service arguments.

```powershell
$options = @{ Service = './preview.json'; Profile = 'dev' }
./tools/mint/Manage-MintService.ps1 @options -Action Start
./tools/mint/Manage-MintService.ps1 @options -Action Status
./tools/mint/Manage-MintService.ps1 @options -Action Logs -Tail 30
./tools/mint/Manage-MintService.ps1 @options -Action Restart
./tools/mint/Manage-MintService.ps1 @options -Action Stop
```

Each service name belongs to one file per profile. Keep its path and name
stable. Status shows the launch snapshot while a service runs. Restart reads
the current file, stops the original instance and launches a new one.
The worker and service use the selected profile's configuration directory
and daemon pipe even when invoked from another Tern pane. The launcher
clears inherited window and pane routing for those processes only.
`Running` indicates a live process. `Listening` indicates its PID owns the TCP
listener. A listener owned by a child or a different process shows as
`Occupied`. Application readiness requires a separate application check.

One hidden Windows PowerShell worker owns each running service's Windows job.
Stop terminates the job's process tree immediately. Use this for foreground
development servers that tolerate forced shutdown. The service remains
independent of the Mint window. Start it manually after a reboot.
The recorded worker and service IDs and creation times must match the run's
startup record. A mismatch or a partially live pair reports `Stale`. Refresh
after a few seconds to allow a normal exit to finish. Stop only signals the
specific worker through its run directory. It never kills a process by port
or by a saved PID.

`Exited` carries the main program's exit code. `Interrupted` means both
processes disappeared without a stop or exit record. Inspect the latest
output and port before explicitly starting another instance. A worker or
log failure can end the job and report `Failed`. There is no automatic retry.
An `Incomplete` flag warns when output did not finish draining at exit,
for example if a descendant retained the pipe.

If a checkout switch removed the definition or an edit made it unreadable,
use the original service name and explicit profile at the original elevation
level. This reads the saved run without loading or executing the definition.
Inspect its process, working directory and port before stopping it.

```powershell
$saved = @{ Name = 'preview'; Profile = 'dev' }
./tools/mint/Manage-MintService.ps1 @saved -Action Status
./tools/mint/Manage-MintService.ps1 @saved -Action Logs -Tail 30
./tools/mint/Manage-MintService.ps1 @saved -Action Stop
```

Only Status, Logs and Stop accept `-Name`. Start and Restart require the
trusted definition at its original path. Keep the saved service directory
intact until the worker has stopped.

The profile's `services` directory holds per-run argument snapshots and
separate stdout and stderr logs. For each stream the worker keeps the current
1 MiB file and one previous 1 MiB segment with suffix `.1`. Older bytes are
discarded. Log readers must allow file renames during rotation. The limit is
per run. Remove old run directories manually when no longer needed.
Existing workers adopt rotation on their next explicit restart.

`Logs` reads at most the last 64 KiB per stream before applying `-Tail`.
The service pane shows up to 16 KiB of stdout and 8 KiB of stderr. Both
decode the tail as UTF-8 across segment boundaries. The oldest line may be
partial. Keep secrets out of arguments and log output.

Run `./tools/mint/Test-MintService.ps1` for an isolated loopback test covering
profile routing, process and port ownership, restart, log retention, recovery
without a definition and descendant cleanup.
