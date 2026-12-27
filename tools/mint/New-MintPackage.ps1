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
    [string] $Executable
)
$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'Packaging requires Windows.' }
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/../..").ProviderPath
$main = 'target/debug/tern.exe'
$ssh = 'tools/mint/ssh/target/debug/mint-ssh.exe'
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

function Assert-WindowsX64([IO.Stream] $Stream) {
    $reader = [IO.BinaryReader]::new($Stream, [Text.Encoding]::ASCII, $true)
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw 'Expected a Windows executable.' }
        $Stream.Position = 0x3c
        $Stream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw 'Expected a Windows x64 executable.'
        }
    } finally {
        $reader.Dispose()
        $Stream.Position = 0
    }
}

Assert-VerifiedCheckout
$expected = @{ $main = $record.binarySha256 }
if ($record.PSObject.Properties['sshSha256']) { $expected[$ssh] = $record.sshSha256 }
foreach ($digest in $expected.Values) {
    if ($digest -isnot [string] -or $digest -notmatch '\A[0-9a-f]{64}\z') { throw 'Invalid build digest.' }
}

# Include tracked runtime scripts only. Never walk the user's configuration or target tree.
$scripts = git -C $root ls-files -- 'tools/mint/*.ps1' 'tools/mint/*.psm1'
if ($LASTEXITCODE) { throw 'Could not list tracked Mint scripts.' }
$paths = @('LICENSE', 'THIRD-PARTY-NOTICES.txt', 'tools/mint/PILOT.md') + @($expected.Keys)
$paths += @($scripts | Where-Object {
    $_ -match '^tools/mint/[a-z0-9_.-]+\.psm?1$' -and $_ -notmatch '^tools/mint/(Test-|New-MintPackage\.)'
})
$paths += 'tools/mint/Test-MintPackage.ps1'
if ('tools/mint/Start-Mint.ps1' -notin $paths) { throw 'Missing tracked Mint launcher.' }

$directory = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination)
$null = [IO.Directory]::CreateDirectory($directory)
$name = "tern-mint-windows-x64-dev-$($record.commit.Substring(0,12)).zip"
$archive = Join-Path $directory $name
if ((Test-Path -LiteralPath $archive) -or (Test-Path -LiteralPath "$archive.sha256")) {
    throw 'Choose another output directory to keep the previous package intact.'
}
$temp = Join-Path $directory ([IO.Path]::GetRandomFileName())
$hashes = [ordered]@{}
$zip = [IO.Compression.ZipFile]::Open($temp, [IO.Compression.ZipArchiveMode]::Create)
try {
    try {
        foreach ($path in $paths) {
            $source = if ($path -eq $main) { $Executable } else { Join-Path $root $path }
            $item = Get-Item -LiteralPath $source
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link at $path." }
            $stream = [IO.File]::OpenRead($item.FullName)
            try {
                if ($expected.ContainsKey($path)) { Assert-WindowsX64 $stream }
                $hash = (Get-FileHash -InputStream $stream -Algorithm SHA256).Hash
                if ($expected.ContainsKey($path) -and $hash -ne $expected[$path]) {
                    throw "Build record digest mismatch for $path."
                }
                $hashes[$path] = $hash
                $stream.Position = 0
                $entry = $zip.CreateEntry($path, [IO.Compression.CompressionLevel]::Fastest).Open()
                try { $stream.CopyTo($entry) } finally { $entry.Dispose() }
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
