#Requires -Version 7.2
<#
.SYNOPSIS
Package a previously verified Windows x64 development build for internal use.
.EXAMPLE
./tools/mint/New-MintPackage.ps1 -BuildRecord ./target/verified.json -Destination ./target/pilot
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $BuildRecord,
    [Parameter(Mandatory)][string] $Destination,
    [string] $Executable,
    [switch] $IncludeSurface,
    [string] $ConPtyPackage
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Packaging requires Windows.' }
if ($ConPtyPackage -and -not $IncludeSurface) { throw 'Use -ConPtyPackage with -IncludeSurface.' }
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").ProviderPath
$main = 'target/debug/tern.exe'
$device = 'tools/mint/device/target/debug/mint-device.exe'
$ssh = 'tools/mint/ssh/target/debug/mint-ssh.exe'
$luau = 'tools/mint/luau/target/debug/mint-luau.exe'
if (-not $PSBoundParameters.ContainsKey('Executable')) { $Executable = Join-Path $root $main }
$record = Get-Content -LiteralPath $BuildRecord -Raw -Encoding UTF8 | ConvertFrom-Json

function Assert-VerifiedCheckout {
    $changes = git -C $root status --porcelain --untracked-files=all
    if ($LASTEXITCODE -or $changes) { throw 'Package from a clean checkout.' }
    $head = git -C $root rev-parse --verify HEAD
    if ($LASTEXITCODE -or $head -cne $record.commit) { throw 'Build record commit differs from HEAD.' }
    $tree = git -C $root rev-parse 'HEAD^{tree}'
    if ($LASTEXITCODE -or $tree -cne $record.tree) { throw 'Build record tree differs from HEAD.' }
}

function Assert-WindowsX64([IO.Stream] $Stream, [string] $Path) {
    $reader = [IO.BinaryReader]::new($Stream, [Text.Encoding]::ASCII, $true)
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw 'Expected a Windows executable.' }
        $Stream.Position = 0x3c
        $Stream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Expected a Windows x64 executable.'
        }
        if ($Path -eq 'target/debug/tern.com') {
            # Skip the rest of the COFF header. Subsystem is at optional header + 68.
            $Stream.Position += 18 + 68
            if ($reader.ReadUInt16() -ne 3) { throw 'Expected a console-subsystem tern.com.' }
        }
    } finally {
        $reader.Dispose()
        $Stream.Position = 0
    }
}

function Add-PackageFile([string] $Path, [IO.Stream] $Stream) {
    $hash = (Get-FileHash -InputStream $Stream -Algorithm SHA256).Hash
    if ($expected.ContainsKey($Path) -and $hash -ne $expected[$Path]) {
        throw "Build record digest mismatch for $Path."
    }
    $hashes.Add($Path, $hash)
    $Stream.Position = 0
    $entry = $zip.CreateEntry($Path, [IO.Compression.CompressionLevel]::Fastest).Open()
    try { $Stream.CopyTo($entry) } finally { $entry.Dispose() }
}

function Add-MintConPty {
    # Keep the version, archive hash and x64 paths in sync with tools/build/package-tern.sh.
    $version = '1.24.260710001'
    $sha256 = '175640566a3b59c4b132070ee96c2c77e5ab7edd2e92732a5eb3610bbf63d90e'
    $package = 'microsoft.windows.console.conpty'
    if ($ConPtyPackage) {
        $source = [IO.File]::OpenRead((Get-Item -LiteralPath $ConPtyPackage).FullName)
    } else {
        $url = "https://api.nuget.org/v3-flatcontainer/$package/$version/$package.$version.nupkg"
        $source = (Invoke-WebRequest -Uri $url -TimeoutSec 90).RawContentStream
    }
    try {
        $source.Position = 0
        if ((Get-FileHash -InputStream $source -Algorithm SHA256).Hash -ne $sha256) {
            throw 'ConPTY NuGet package digest mismatch.'
        }
        $source.Position = 0
        $nuget = [IO.Compression.ZipArchive]::new($source, [IO.Compression.ZipArchiveMode]::Read)
        try {
            foreach ($file in 'runtimes/win-x64/native/conpty.dll', 'build/native/runtimes/x64/OpenConsole.exe') {
                $inputFile = $nuget.GetEntry($file).Open()
                $copy = [IO.MemoryStream]::new()
                try {
                    $inputFile.CopyTo($copy)
                    $copy.Position = 0
                    Add-PackageFile "target/debug/$([IO.Path]::GetFileName($file))" $copy
                } finally {
                    $inputFile.Dispose()
                    $copy.Dispose()
                }
            }
        } finally { $nuget.Dispose() }
    } finally { $source.Dispose() }
    [ordered]@{ conptyVersion = $version; nugetSha256 = $sha256 }
}

Assert-VerifiedCheckout
$expected = @{ $main = $record.binarySha256; 'target/debug/tern.com' = $record.consoleSha256 }
if ($record.PSObject.Properties['sshSha256']) { $expected[$ssh] = $record.sshSha256 }
if ($record.PSObject.Properties['luauSha256']) { $expected[$luau] = $record.luauSha256 }
if ($record.PSObject.Properties['deviceSha256']) { $expected[$device] = $record.deviceSha256 }
$desktop = 'TernMint.exe'
if ($record.PSObject.Properties['launcherSha256']) {
    if (!$expected.ContainsKey($ssh)) { throw 'Desktop packages require the SSH client.' }
    if (!$expected.ContainsKey($device)) { throw 'Desktop packages require the device terminal client.' }
    $expected[$desktop] = $record.launcherSha256
}
foreach ($digest in $expected.Values) {
    if ($digest -isnot [string] -or $digest -notmatch '\A[0-9a-f]{64}\z') { throw 'Invalid build digest.' }
}

# Include tracked runtime scripts only. Never walk the user's configuration or target tree.
$scripts = git -C $root ls-files -- 'tools/mint/*.ps1' 'tools/mint/*.psm1' 'tools/mint/*.md' 'tools/mint/automation/*'
if ($LASTEXITCODE) { throw 'Could not list tracked Mint scripts.' }
$paths = @('LICENSE', 'THIRD-PARTY-NOTICES.txt')
$paths += @($scripts | Where-Object {
    $_ -match '^tools/mint/([a-z0-9_.-]+\.md|(ssh|luau|device)/README\.md)$' -or
        ($_ -match '^tools/mint/automation/(.+/)?([^/]+\.(md|py|luau))$' -and
            $_ -notmatch '/test[^/]*(/|$)|_test\.(py|luau)$') -or
        ($_ -match '^tools/mint/[a-z0-9_.-]+\.psm?1$' -and $_ -notmatch '^tools/mint/(Test-|New-MintPackage\.)')
})
if (!$IncludeSurface) { $paths = @($paths | Where-Object { $_ -notin 'tools/mint/Start-MintPanel.ps1', 'tools/mint/panels.md' }) }
if ('tools/mint/Start-MintWorkbench.ps1' -in $paths -or 'tools/mint/workbench.md' -in $paths) {
    throw 'Retired Mint launcher or guide in the package sources. Build from the current panel sources.'
}
$paths += 'tools/mint/Test-MintPackage.ps1'
if ('tools/mint/Start-Mint.ps1' -notin $paths -or 'tools/mint/PILOT.md' -notin $paths) {
    throw 'Missing tracked Mint launcher or pilot notes.'
}
if ($IncludeSurface) {
    $sdk = git -C $root ls-files -- 'sdk/python/src/tern_sdk/*.py' 'sdk/python/src/tern_sdk/py.typed'
    if ($LASTEXITCODE -or 'sdk/python/src/tern_sdk/__init__.py' -notin $sdk) { throw 'Missing Python SDK.' }
    $paths += $sdk
    $paths += 'tools/build/conpty/LICENSE', 'tools/build/conpty/NOTICE.md', 'tools/build/conpty/terminal-NOTICE.md'
    if ('tools/mint/Start-MintPanel.ps1' -notin $paths) { throw 'Missing Mint panel launcher.' }
    foreach ($file in 'mint_panel.py','mint_runtime.py','mint_catalog.py','mint_toolbox.py','mint_transfer.py','mint_snippets.py','mint_sftp.py','mint_files.py','mint_device.py','mint_tool.py','mint_review.py','demo.json') {
        $paths += "tools/mint/blocks/$file"
    }
    foreach ($file in 'README.md','mint_block.py','count_lines.py','example.json','exercise.txt','fallback.txt','test_mint_block.py') {
        $paths += "tools/mint/blocks/$file"
    }
}
$null = git -C $root ls-files --error-unmatch -- @paths
if ($LASTEXITCODE) { throw 'Package sources must be tracked. Check for missing tool files.' }
$paths += @($expected.Keys)

$directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
$null = [IO.Directory]::CreateDirectory($directory)
$variant = if ($IncludeSurface) { '-surface' } else { '' }
$name = "tern-mint-windows-x64-dev-$($record.commit.Substring(0,12))$variant.zip"
$archive = Join-Path $directory $name
if ((Test-Path -LiteralPath $archive) -or (Test-Path -LiteralPath "$archive.sha256")) {
    throw 'Choose another output directory to keep the previous package intact.'
}
$temp = Join-Path $directory ([IO.Path]::GetRandomFileName())
$hashes = [ordered]@{}
$zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
try {
    try {
        if ($IncludeSurface) { $surface = Add-MintConPty }
        foreach ($path in $paths) {
            $source = if ($path -eq $main) { $Executable }
                elseif ($path -eq $desktop) { Join-Path $root "target/debug/$desktop" }
                else { Join-Path $root $path }
            $item = Get-Item -LiteralPath $source
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link at $path." }
            $stream = [IO.File]::OpenRead($item.FullName)
            try {
                if ($expected.ContainsKey($path)) { Assert-WindowsX64 $stream $path }
                Add-PackageFile $path $stream
            } finally { $stream.Dispose() }
        }
        # The original build record may contain private paths and diagnostics.
        $manifest = [ordered]@{
            format = 1
            target = 'x86_64-pc-windows-msvc'
            profile = 'dev'
            commit = $record.commit
            tree = $record.tree
            files = $hashes
        }
        if ($IncludeSurface) { $manifest.surface = $surface }
        $writer = [IO.StreamWriter]::new($zip.CreateEntry('mint-package.json').Open())
        try { $writer.WriteLine(($manifest | ConvertTo-Json -Depth 4)) } finally { $writer.Dispose() }
    } finally { $zip.Dispose() }

    $sha = (Get-FileHash -LiteralPath $temp -Algorithm SHA256).Hash
    [IO.File]::Move($temp, $archive)
    $checksum = [IO.File]::Open("$archive.sha256", [IO.FileMode]::CreateNew)
    try { $checksum.Write([Text.Encoding]::ASCII.GetBytes("$sha  $name`n")) } finally { $checksum.Dispose() }
    [pscustomobject]@{ Archive = $archive; Sha256 = $sha; Commit = $record.commit; Files = $hashes }
} finally {
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp }
}
