# Local projects on Windows

Search for **Projects and tasks** in the command palette. Create a project
from a local directory, or import a project file or an older manifest. Review
names, roots and any skipped rows before saving. A project can have several
sessions. Each session can be bound to one project at a time. Bind an existing
local session or open a fresh one. The current project's detail view links to
its tools, snippets and the profile's local services.

## Work on a second copy

Open a project's checkout list, register a local directory and select the
copy for this session. Open a new terminal there. Existing terminals and
running tasks stay in their original directories. A different session can
use a different copy of the same project.

Each added copy has its own task definitions and tool scope. Review and
configure those for the new directory. Registering a copy leaves the
source tree and Git branches alone. A WSL or remote mapping is a note
such as `build:/work/board`. It does not transfer files or open a connection.
Removing a registration leaves its files on disk.

Older builds cannot read the extended project list. The first local update
from a compatible list saves the original bytes under the profile as
`mint-projects-v1.pre-checkouts.json`. If the name already holds different
bytes the snapshot has a digest suffix. Before reverting, close the
profile, keep the current project file separately and verify the intended
snapshot. Restore a copy of that snapshot as `mint-projects-v1.json`.
Registrations and edits since that snapshot remain in the newer file.

## Compare checkouts before editing

In **Code checkouts**, choose **Compare checkouts** and pick A and B from
the same project. The local scan pairs repositories by exact relative path,
including case. A dot represents a repository at the checkout root. The two
folders must be independent. Scanning leaves session bindings, Git data
and files unchanged.

Matching HEADs can still have different working files. Each side counts
staged or modified paths once and lists the untracked count separately.
The overlap count highlights paths with changes on both sides, even if
both edits happen to have the same bytes. The scanner follows the change
package limits below. A repository found on only one side might have
been skipped on the other. Scans run in sequence. Choose **Rescan**
after editing or switching branches.

**Repositories** shows each local branch beside its configured upstream,
using only local refs. Ahead and behind count commits reachable from
just one tip, including merged branches. Ahead may indicate unpushed
work. The server may have changed, the push destination may differ and
a fetch exclusion can leave the local tracking ref stale. A detached
HEAD, a missing ref and a branch with no upstream have separate labels.
Ambiguous settings, unsupported mappings or an incomplete history walk
show an unknown status. The walk reads at most 8,192 commits per
repository and 16,384 commits or 64 MiB per checkout.

**File differences** compares saved bytes at the same repository and
file path, even for files with no pending edits. It also counts paths
seen on only one side. Skipped files, metadata, permissions and unsaved
buffers are outside this comparison. The list shows up to 1,024 paths
in pages of 24. The total includes later differences. Both views share
one scan and leave the upstream refs untouched.

## Prepare a local change package

In **Projects and tasks**, bind the current session to the intended checkout
and choose **Local change package**. Check the repositories and skipped
paths first. Select changes, review the full paths and byte counts, then
generate the package. Rescan if the selection or disk contents have changed.

Each repository uses its own HEAD, index and working files. Independent
repositories can be siblings or live below an untracked directory in a
larger repository. A path already tracked by the parent cannot also belong
to a nested repository. Ignored directories are not searched for new
repositories. Linked worktrees, submodules, external Git metadata, links
and index conflicts are unsupported. Resolve conflicts before scanning.

The scan reads files already on disk. Unsaved editor buffers are excluded.
It compares bytes without Git filters or global ignore settings. Review line
endings, untracked files and anything potentially sensitive. Filename checks
are conservative and cannot identify all secrets. Only package trusted
local checkouts. The scan allows common ASCII file names and basic Chinese
ideographs. A file can be up to 8 MiB. Select at most 128 files and
64 MiB of content across up to 32 repositories.

The result is local to this profile under `mint-snapshots`. The `files`
directory holds the final contents, even for files edited after staging.
Only the manifest records deletions. Use the package only if `manifest.json`
exists and its hashes agree. Review the contents before sharing them.
Creating a package leaves the source, index and remote host untouched.

## Run a task

Choose a task to check the executable, arguments, folder and destination.
Only an explicit start launches the task. Inspect output in its terminal.
Restoring a previous terminal does not authorize running a task again.

## Command-line use and file format

Use Windows PowerShell 5.1 or PowerShell 7. Keep a UTF-8 JSON file in a trusted
location of your choice. The launcher reads only the file passed to `-Project`.
A relative root is resolved from that file. For example, save `demo.json`
beside an existing `demo` directory.

```json
{
  "root": "./demo",
  "session": "demo-dev",
  "tasks": [
    { "name": "status", "program": "git.exe", "args": ["status", "--short"] }
  ]
}
```

Use a local drive directory and a session name starting with an ASCII letter.
Session and task names accept letters, digits, dots, hyphens and underscores,
up to 63 characters. Task names must be unique ignoring case. Both `tasks`
and the string array `args` are optional. Use an absolute path to a local
`.exe` or its filename on PATH. Review programs and arguments before running
a task. An explicitly selected shell can execute arbitrary commands. Keep
secrets out of task arguments, which can appear in process or session data.

From the checkout root, preview the project and selected task without
connecting to Mint.

```powershell
./tools/mint/Open-MintProject.ps1 -Project ./demo.json -Profile dev -Task status -Describe
```

Open Mint once with `./tools/mint/Start-Mint.ps1 -Profile dev` if the profile
is offline. Run these commands separately. The first opens the session or
focuses its original terminal. Only the second launches a task.

```powershell
./tools/mint/Open-MintProject.ps1 -Project ./demo.json -Profile dev
./tools/mint/Open-MintProject.ps1 -Project ./demo.json -Profile dev -Task status
```

The launcher uses the profile's default window and starts no daemon. Both
scripts accept `-Executable` for another Tern build. The default is
`target/debug/tern.exe`. The profile defaults to `default`.

Mint records the project file, root, session and original block IDs under
`projects` in that profile. An unmanaged or ambiguous session name, a changed
binding, or a missing original terminal stops the operation. Return the
original terminal to the project root if you changed directories. Choose a
different session name to work in another session for the same project.

Each explicit task starts a fresh tab at the root. The result's `BlockId`
identifies the new block. Inspect that tab for output and exit status.
The result confirms dispatch only. The tab stays open after exit.

Run `./tools/mint/Test-MintProject.ps1` (optionally with `-Executable`) to
exercise preview, reuse, collisions and task dispatch in a disposable profile.

### Use an existing WSL distribution

Name the local distribution explicitly. With a shared checkout on a
Windows drive, wsl.exe starts this task in the corresponding mounted
project directory. Use a trusted script from the same working copy.

~~~json
{"name":"linux","program":"wsl.exe","args":["-d","Ubuntu","--exec","/usr/bin/python3","-I","-B","check.py"]}
~~~

An optional regression uses temporary sources and does not install any
Linux packages. Run `./tools/mint/Test-MintProject.ps1 -WslDistribution Ubuntu`
on a machine with that distribution, Windows drive mounts and Python 3.
