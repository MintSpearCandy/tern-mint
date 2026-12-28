# Retain, move and observe live terminals

## Follow one terminal from another

In a second terminal on the same local Mint profile, run `tern ls` and copy
the numeric block ID. Replace 12 with that ID. Use the console launcher next
to the Mint executable if it is outside your PATH.

~~~powershell
./target/debug/tern.com observe 12 --contains "build" --json
~~~

Use Ctrl+C to stop this observer. It sends no input to the target. A direct
self-reference and known feedback loops between local observing terminals
are rejected. Redirected text can still include sensitive messages or echoes.
Treat it as private terminal output.

- Readers share the most recent 256 KiB for each observed program. The first
  reader starts the buffer. The last reader leaving releases it. Add
  `--replay` to include available history and see the live boundary.
- The display shows CR/LF-delimited text, strips terminal controls and keeps
  the first 16 KiB of a long line. Matching is case-sensitive. Unterminated
  text waits for a delimiter or the end of the stream. Serial and SSH
  transport bytes are outside this view.
- JSON lines report the source, generation, byte offsets and events. A
  `gap` marks an overwritten range for a slow reader. A stalled reader can
  expire after two minutes. `truncated` marks a shortened line.
- Exit, restart, hibernation, movement to another window or detected
  password input ends this stream. Start a fresh observation to follow a
  replacement. Detection cannot guarantee redaction.
- This command requires daemon level 99. An older daemon continues serving
  existing commands. Restart it after closing or saving live work to use
  observation.

## Bring a script-retained terminal into the Windows app

In the main local Mint window for the same profile and running daemon, open
**Kept terminals** from the command palette. Filter by `Mint-Retained`
to see the legacy rows. Opening the list leaves all terminals in place.

1. Choose **Migrate…** beside one terminal. Check its session and block IDs,
   PID and working directory. The old script recorded the holding session
   and marker, so check which live process you actually want to keep.
2. Choose **Migrate** to move just that running terminal into `Mint-Kept`
   with its history. The old marker tab and `retained-session.json` stay
   in place. Cancel to leave the terminal where it is.
3. Choose **Bring here** from an ordinary session or **Move…** to select
   another session. Migration alone does not send input or restart a process.

If verification fails, check the original profile, marker tab and session
name. Keep the original successful, exited marker intact. Unlock the session
and leave each running terminal in its own tab with no floating dependents.
Pinned SFTP browsers stay in their original session. A missing marker, duplicate
session name or changed process cannot be resolved by matching names. Inspect
the original session manually. Never edit the IDs to force a match.

## PowerShell commands

Run the following commands from the checkout root with Windows PowerShell 5.1
or PowerShell 7. Use the same profile as the running Mint window. Select a
current block ID from the list, replacing 42 with that ID.

```powershell
./tools/mint/Manage-MintTerminal.ps1 -Profile dev -Action List
./tools/mint/Manage-MintTerminal.ps1 -Profile dev -Action Retain -BlockId 42
./tools/mint/Manage-MintTerminal.ps1 -Profile dev -Action Move -BlockId 42 -Session build
```

**Retain** moves the live block into a tab of the dedicated `Mint-Retained`
session. Verify the returned `Retained` value before closing the source
session. Leave the holding session and its marker tab open. An existing
session of the same name without the matching saved IDs is rejected.

**Move** transfers a live block directly from its current session to an
existing, uniquely named session and focuses the new tab. You can use Move
without retaining first. The destination needs a regular terminal tab.
The CLI first moves the block beside a destination block, then gives it its
own tab. If a layout step fails, use List to locate the block before proceeding.

This works in the profile's default local window while the same daemon is
running. Parked, hibernated and exited blocks are outside this command's scope.
Dock floating dependents before moving their owner. Avoid concurrent layout
edits while moving. Closing the retained terminal or its holding session,
terminating the program, or stopping the daemon can end the live process.
Retention offers no process recovery after a machine restart.

Use `-Executable` to select another Tern build. Run
`./tools/mint/Test-MintTerminal.ps1` with that same option for a disposable
profile test of PID, directory and output continuity across session removal.
