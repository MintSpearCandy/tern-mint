# Retain and move live terminals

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
