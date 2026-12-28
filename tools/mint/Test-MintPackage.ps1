#Requires -Version 5.1
<#
.SYNOPSIS
Check a ZIP against a trusted SHA-256, or verify the extracted package beside this script.
.EXAMPLE
./tools/mint/Test-MintPackage.ps1 -Archive $zip -ExpectedSha256 $trustedDigest
.EXAMPLE
./tools/mint/Test-MintPackage.ps1
#>
[CmdletBinding(DefaultParameterSetName='Extracted')]
param(
    [Parameter(Mandatory, ParameterSetName='Zip')][string] $Archive,
    [Parameter(Mandatory, ParameterSetName='Zip')][ValidatePattern('\A[0-9a-fA-F]{64}\z')][string] $ExpectedSha256,
    [Parameter(ParameterSetName='Extracted')][string] $Directory
)
$ErrorActionPreference = 'Stop'
if ($PSCmdlet.ParameterSetName -eq 'Zip') {
    $actual = Get-FileHash -LiteralPath $Archive -Algorithm SHA256
    if ($actual.Hash -ne $ExpectedSha256) { throw 'Archive SHA-256 mismatch.' }
    return $actual
}
if (-not $PSBoundParameters.ContainsKey('Directory')) { $Directory = Join-Path $PSScriptRoot '../..' }
$root = (Resolve-Path -LiteralPath $Directory).ProviderPath
$manifest = 'mint-package.json'
$data = Get-Content -LiteralPath (Join-Path $root $manifest) -Encoding UTF8 -Raw | ConvertFrom-Json
if ($data.profile -eq 'release' -and $data.version -eq '0.1.0' -and
        $data.files.PSObject.Properties['tools/mint/Start-MintWorkbench.ps1']) {
    throw 'This is the 0.1.0 kit. Keep it for rollback. Extract the current kit into a new folder and launch TernMint.exe. Keep existing catalogs for selective import.'
}
if ($data.format -ne 1 -or $data.profile -ne 'dev' -or $data.target -ne 'x86_64-pc-windows-msvc' -or
    $data.commit -notmatch '\A[0-9a-f]{40}\z' -or $data.tree -notmatch '\A[0-9a-f]{40}\z') {
    throw 'Invalid Mint development package manifest.'
}
$remaining = @{}
foreach ($file in $data.files.PSObject.Properties) {
    $remaining.Add($file.Name, $file.Value)
}
foreach ($name in 'target/debug/tern.exe', 'target/debug/tern.com', 'tools/mint/Start-Mint.ps1', 'tools/mint/Test-MintPackage.ps1',
                  'tools/mint/PILOT.md', 'LICENSE', 'THIRD-PARTY-NOTICES.txt') {
    if (-not $remaining.ContainsKey($name)) { throw "Missing manifest entry for $name." }
}
$retired = @(
    'tools/mint/Start-MintWorkbench.ps1', 'tools/mint/blocks/workbench.py', 'tools/mint/workbench.md',
    'tools/mint/Start-MintPanel.ps1', 'tools/mint/panels.md', 'tools/mint/transfer.md',
    'tools/mint/blocks/mint_panel.py', 'tools/mint/blocks/mint_runtime.py', 'tools/mint/blocks/mint_catalog.py',
    'tools/mint/blocks/mint_snippets.py', 'tools/mint/blocks/mint_toolbox.py', 'tools/mint/blocks/mint_transfer.py'
)
# Walk the extracted directory instead of opening paths supplied by the manifest.
function Test-MintFiles([string] $Prefix) {
    foreach ($item in Get-ChildItem -Force -LiteralPath (Join-Path $root $Prefix)) {
        $path = $Prefix + $item.Name
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Unexpected link at $path." }
        if (($path -eq 'Start-TernMint.ps1' -and !$remaining.ContainsKey($path)) -or
                $path -in $retired) {
            throw "Retired Mint file at $path. Extract the current kit into an empty folder. Keep your existing catalogs. See tools/mint/migration.md in the new kit."
        }
        if ($item.PSIsContainer) {
            Test-MintFiles "$path/"
        } elseif ($path -ne $manifest) {
            if (-not $remaining.ContainsKey($path)) { throw "Unexpected package file $path." }
            $hash = (Get-FileHash -LiteralPath $item.FullName -Algorithm SHA256).Hash
            if ($hash -ne $remaining[$path]) { throw "SHA-256 mismatch for $path." }
            $remaining.Remove($path)
        }
    }
}
Test-MintFiles ''
if ($remaining.Count) { throw "Missing package files: $($remaining.Keys -join ', ')" }
[pscustomobject]@{ Commit = $data.commit; Tree = $data.tree; Files = $data.files }
