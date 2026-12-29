# Tern Mint for Windows x64

## First launch

1. Compare the ZIP's SHA-256 with the digest published for that build.
2. Extract the entire ZIP into a new folder. Keep the old folder if you might need to roll back.
3. Run **TernMint.exe** to open a terminal. Settings and sessions are kept separately from the original Tern installation. Use **Ctrl+Shift+U** to open Connections. In Settings, open Connections to create or edit a profile.

You can check the extracted files before starting. Run this from the new directory in Windows PowerShell 5.1 or PowerShell 7.

```powershell
.\tools\mint\Test-MintPackage.ps1
```

The file check uses the manifest beside the launcher. Verify the archive digest from its trusted source first. Keep your own keys, scripts and catalogs outside this directory.

## Try a separate profile

Save any work before changing versions. Stop a transfer in progress only when it is safe to interrupt. Avoid sharing a running daemon between different builds. Start an isolated profile for a trial.

```powershell
.\TernMint.exe --profile trial
```

To check the same profile from a PowerShell script, use the launcher with the same name.

```powershell
.\tools\mint\Start-Mint.ps1 -Profile trial -Describe
```

The desktop shortcut uses the **desktop** profile unless you specify another name. Running the inner tern.exe directly bypasses Mint's profile selection.

## Optional features

- Web pages use the Windows WebView2 runtime. Remote Desktop requires the Windows Remote Desktop ActiveX control.
- Custom Python tools require a compatible local Python runtime and uv. Review scripts before turning on execution. A program can change files with your account's permissions.
- Remote builds require a trusted SSH host and matching Git checkouts. Build arguments and transferred files may remain on disk.

## Upgrade and rollback

Back up your profile while the app is closed. Import individual legacy connections from **Settings → Connections → Import**. Native Mint does not open the old workbench. See [migration](migration.md) before importing other data.

To roll back, first close the newer version and use a separate profile with the old application or restore your own matching backup. A previous application may not understand newer catalog formats. Do not extract an older ZIP over a newer installation.
