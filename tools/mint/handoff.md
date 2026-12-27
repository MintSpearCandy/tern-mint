# Share a local revision snapshot

Use Windows PowerShell 5.1 or PowerShell 7 with Git for Windows. Choose a
trusted project on a fixed local drive. Give each selected checkout a neutral
alias. For example, two nested checkouts can both be called `core` on disk.

```powershell
$selection = @{
    Root = './demo'
    Repository = @('library=Libs/core', 'component=Components/core')
}
./tools/mint/New-MintHandoff.ps1 @selection
```

The default action prints JSON to the console. It starts no model, sends no
message and creates no report file. Only the selected roots are inspected.
Each entry is `alias=relative/path`. Use `main=.` to include the project root
if it is itself a checkout. Select up to 64 unique roots and aliases. Aliases
start with an ASCII letter and contain up to 48 letters, digits, underscores
or hyphens.

Review the preview before saving. Choose a new JSON filename in an existing
directory outside the project. An optional note can explain a reproduction
step or ask a question.

```powershell
./tools/mint/New-MintHandoff.ps1 @selection -OutFile ./review.json -Note 'Compare the two revisions before retesting.'
```

Saving takes a fresh reading and returns exactly the JSON written to disk.
Existing files are never replaced. Review this final version before choosing
to reference the file in an existing Agent conversation or share it with a
colleague. **Aliases and notes are copied verbatim.** Keep paths, addresses,
credentials and confidential details out of both. Commit IDs may also be
sensitive.

## What the snapshot means

- `capturedAtUtc` is the UTC time when collection finished. Repositories
  are checked in order. Avoid switching branches during collection.
- `head` is the full Git object ID, or JSON `null` before the first commit.
  `dirty` flags staged, unstaged or untracked changes. Those changes are
  absent from the commit. The report includes no patches, file names, branch
  names, remotes, file contents or terminal history.
- Each row describes one checkout. Select submodules separately to inspect
  changes within them. Local Git excludes apply. System and user Git config
  are disabled for collection, so personal ignore and line-ending rules
  may differ. Git hooks, filesystem monitors, optional index updates and lazy
  fetching are disabled. Checkouts with local filters, config includes or
  per-worktree settings are refused.
- Use ordinary local directories. Junctions and other reparse points in
  the selected paths are rejected. A linked checkout's Git directory and
  common directory must also be inside the selected project. Choose the
  common parent as the root when reviewing sibling worktrees.

Run `./tools/mint/Test-MintHandoff.ps1` to exercise two same-name checkouts,
an unborn branch, local changes, export protection and out-of-project paths
in a temporary directory.
