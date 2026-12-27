# Tern Mint for Windows x64

These tools are opt-in. Original Tern settings, endpoints and session
pipes are separate. Keep configuration and credentials outside the source
tree. Review any local executable, script and configuration before use.

## Launch

Use Windows PowerShell 5.1 or PowerShell 7 at the checkout or package root.
The classic terminal works with the standalone Tern executable.

~~~powershell
./tools/mint/Start-Mint.ps1 -Profile dev
~~~

The [Surface kit](PILOT.md) includes the matching Windows console host and
Python SDK. With uv and Python 3.11+ installed, open the dashboard in a fresh
profile. The optional [workbench file](workbench.md) lists definitions you
want to see. No project task or network connection starts by default.

~~~powershell
./tools/mint/Start-MintWorkbench.ps1 -Profile desk
~~~

## Choose an operation

| Goal | Entry point |
| --- | --- |
| Seed a new profile before launching | `Import-MintDefaults.ps1 -Profile dev -Path C:/Private/defaults.json` |
| Open a [project](projects.md), run a local or WSL task | `Open-MintProject.ps1` |
| Retain or transfer a [terminal](terminals.md) | `Manage-MintTerminal.ps1` |
| Start, inspect or stop a [local service](services.md) | `Manage-MintService.ps1` |
| Open [WebView2 and SQLite](endpoints.md) blocks | `Open-MintEndpoint.ps1` |
| Connect a [TCP or serial device](README-MintDevice.md) | `Invoke-MintDevice.ps1` |
| Open the Windows [ActiveX window](README-MintRdp.md) | `Start-MintRdp.ps1` |
| Run a pinned [SSH task or SFTP transfer](ssh/README.md) | `mint-ssh.exe` |
| Preview [terminal actions](automation/README.md) or generate them in [Luau](luau/README.md) | `mint_automation.py` |
| Read one [device stream](automation/streams.md) from multiple scripts in a process | `mint_streams.py` |
| Define an interactive [tool](blocks/README.md) | `mint_block.py` |
| Preview [repository metadata](handoff.md) for a local handoff | `New-MintHandoff.ps1` |

## Build and check

Use the pinned Rust toolchain, x64 MSVC, Windows SDK, CMake and Ninja.
The two helper clients have separate lockfiles. Building the desktop alone
does not build them. The helper tests use uv to provision their environment.

~~~powershell
cargo build --locked -p tern --bin tern
cargo test --locked -p stencil-vcs --lib
cargo build --locked --manifest-path tools/mint/ssh/Cargo.toml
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
