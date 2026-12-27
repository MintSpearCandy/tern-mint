#Requires -Version 5.1
# Decode the very same bytes checked against the workbench preview.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Path,
    [string] $ExpectedSha256
)
$ErrorActionPreference = 'Stop'
$bytes = [IO.File]::ReadAllBytes($Path)
if ($ExpectedSha256) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { $digest = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-', '') }
    finally { $sha.Dispose() }
    if ($ExpectedSha256 -ne $digest) { throw 'Definition changed. Reopen the workbench and review the current target.' }
}
$offset = 0
if ($bytes.Length -ge 3 -and $bytes[0] -eq 239 -and $bytes[1] -eq 187 -and $bytes[2] -eq 191) { $offset = 3 }
[Text.UTF8Encoding]::new($false, $true).GetString($bytes, $offset, $bytes.Length - $offset)
