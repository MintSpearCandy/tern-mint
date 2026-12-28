# Retain and move terminals from the Mint panel

Run [Start-MintPanel.ps1 -View Terminals](panels.md) in the same Windows profile as your
running terminals. No JSON definition is required. In **终端**, select
**刷新列表** to reload the live terminals. The panel's own block is
excluded. If its identity cannot be verified, only inspection is available.

1. Select the source by session, program and block number. Check the
   working directory shown for that block.
2. Select **保留终端** to keep it in the dedicated `Mint-Retained` session,
   or **移至 …** to send it directly to another uniquely named session.
   The destination needs a live terminal in a regular tab. You can also
   select a retained terminal and move it back to a regular session.
3. Check the source and destination in the preview. **取消** clears the
   selection. Only **确认保留** or **确认迁移** starts a transfer. Moving
   to a regular session focuses the new tab.

Keep the holding session and its marker tab open. Verify the terminal
is marked **已保留** before closing its original session. The process
continues in the same daemon. Closing the terminal, stopping the daemon,
or rebooting can end it.

## If a transfer cannot be verified

The panel checks a fresh list for changes to the source and destination
before calling the [terminal manager](terminals.md). The manager verifies
the child PID during the move. These are separate operations. Avoid
concurrent renames, restarts and layout changes. A failed layout step can
leave the block in the destination. Refresh and locate the block before
trying again. The panel never retries a transfer or replays a command.

## Local regression

From a checkout with uv and a local Python 3.11 or newer, run

```powershell
uv run --offline --no-project python -B -X utf8 tools/mint/blocks/test_mint_transfer.py
```

For a live check, open two disposable sessions in one profile. Confirm that
cancelling a preview leaves the source in place. Retain the source, then
move it into the second session. Check its block number and shell PID
before and after both actions. Use `$PID` in a PowerShell terminal.
