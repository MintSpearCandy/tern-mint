# Mint Windows x64 pilot

This unsigned development build is for internal use only. The executable can
contain local build paths. Keep it off public download sites. The package
does not install Tern or register file associations. User settings and
session data live outside the package.

Desktop kits include **TernMint.exe** in the extracted root. After checking
the ZIP digest, double-click it to enter a local terminal. Use the link
button or Ctrl+Shift+U to find connections. Manage them in Settings.
See [the Windows guide](README.md) for requirements and profile names.
If upgrading, keep the old kit separate and [review each import](migration.md).

## Check and run

Use Windows PowerShell 5.1 or PowerShell 7. Obtain the ZIP digest from the
person who built it over a trusted channel. Compare the full value before
extracting or running any included scripts. A checksum beside a ZIP helps
detect corruption but cannot establish who sent it.

```powershell
$ErrorActionPreference = 'Stop'
$zip = Read-Host 'Path to the Mint ZIP'
$digest = Read-Host 'Expected SHA-256'
if ((Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash -ne $digest) { throw 'Wrong package' }
$dir = Join-Path $HOME 'Mint Pilot v1'
if (Test-Path -LiteralPath $dir) { throw 'Choose an unused folder' }
Expand-Archive -LiteralPath $zip -DestinationPath $dir
Set-Location -LiteralPath $dir
./tools/mint/Test-MintPackage.ps1
./tools/mint/Start-Mint.ps1 -Profile pilot-v1 -Describe
./tools/mint/Start-Mint.ps1 -Profile pilot-v1
```

Stop on any verification error. Keep personal settings, connection files
and project definitions outside this folder. Use the script for a named
pilot profile or **TernMint.exe** for the desktop profile. Running tern.exe
directly uses the regular Tern routing rules.

## Switch versions or roll back

If you still see the old dashboard, [check your shortcut and session](README.md#upgrading-from-the-dashboard).
Never unpack over the old kit. A mixed folder can keep old launch scripts.

Keep the previous folder. For a new trial, repeat the steps above with a
new folder and a new profile such as `pilot-v2`. Different folders using
the same profile share a daemon and settings. Use separate profiles to
preserve old sessions and settings. New profiles start empty.

To return, save your work in the newer version, close its windows, and run
the old package with its original profile. Closing a window can leave a
session running. Do not delete an in-use folder or force-stop a daemon.

```powershell
Set-Location -LiteralPath (Join-Path $HOME 'Mint Pilot v1')
./tools/mint/Test-MintPackage.ps1
./tools/mint/Start-Mint.ps1 -Profile pilot-v1
```

## Build an internal ZIP from a clean checkout

Use PowerShell 7.2+ and a trusted JSON build record containing the full Git
`commit`, `tree`, `binarySha256` of the tested `target/debug/tern.exe` and
`consoleSha256` of the matching `target/debug/tern.com`. Build the console
launcher with `./tools/mint/launcher/Build.ps1` and use SHA-256 for both.
Keep these files together so interactive commands retain the console until exit.
Include `sshSha256` and/or `luauSha256` only for helpers built and verified at
`tools/mint/ssh/target/debug/mint-ssh.exe` and `tools/mint/luau/target/debug/mint-luau.exe`
respectively. Keep the record outside the
checkout or under the ignored target directory. The packager does not compile
anything. It checks both source identifiers and binary digests, bundles tracked
runtime scripts, and writes a ZIP and checksum without replacing earlier files.

```powershell
$pkg = ./tools/mint/New-MintPackage.ps1 -BuildRecord ./target/verified.json -Destination ./target/pilot
./tools/mint/Test-MintPackage.ps1 -Archive $pkg.Archive -ExpectedSha256 $pkg.Sha256
$pkg.Sha256
```

## Optional interactive tools

The default package leaves Windows in charge of pseudoconsoles. Standard
terminal tasks work, but this console host drops the messages used to draw
interactive Python tools. To include the Surface example and its local SDK,
add `-IncludeSurface` to the packaging command. This downloads the pinned
Microsoft.Windows.Console.ConPTY 1.24.260710001 package from NuGet and
verifies its SHA-256 before extracting the two x64 runtime files. For an
offline build, supply an already downloaded copy with
`-IncludeSurface -ConPtyPackage ./target/conpty.nupkg`. The same check applies.

The `-surface.zip` variant includes the upstream notices in `tools/build/conpty`.
Keep `conpty.dll` and `OpenConsole.exe` beside `target/debug/tern.exe`. Use a
fresh profile so an older daemon does not handle the new panes. Follow
`tools/mint/blocks/README.md` inside the archive to try the tool in a Tern
terminal. Install uv, a local Python 3.11+ interpreter and Git separately.
