#Requires -Version 5.1
<#
.SYNOPSIS
Seed one Windows Mint profile, or explicitly deploy its team defaults.
.DESCRIPTION
Use a UTF-8 JSON file up to 4096 bytes with three positive integers.
The revision has up to nine digits. Font size is 8-32 pixels and scrollback
is 1000-10000000 lines. For example,
{"revision":1,"font_size":16,"scrollback_lines":50000}.
Without -Team, keep the returned revision with your deployment record. Only the two
preferences go into Tern's settings.json. A pre-existing file always wins.

Run this explicitly with the profile closed. Changes made later in Settings
persist normally. Resetting a preference restores Tern's built-in default.
To try another revision or roll back, seed a fresh profile from that file.
There is no automatic re-import, merge, policy enforcement or daemon restart.
With -Team, publish a local revision for the next launch of this closed
profile. This never edits settings.json. Existing personal values take
precedence, including values written by an earlier seed. In Settings >
Terminal > Team defaults, choose Follow team to remove a personal value.
Re-import an older valid revision with -Team to roll back. The previous
valid file is used if the deployed file becomes unreadable or invalid.
.EXAMPLE
./tools/mint/Import-MintDefaults.ps1 -Path ./defaults.json -Profile trial -Team
.EXAMPLE
./tools/mint/Import-MintDefaults.ps1 -Path ./defaults.json -Profile trial
./tools/mint/Start-Mint.ps1 -Profile trial
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Path,
    [string] $Profile = 'default',
    [switch] $Team
)

$ErrorActionPreference = 'Stop'
$desc = & (Join-Path $PSScriptRoot 'Start-Mint.ps1') -Profile $Profile -Describe
$settings = Join-Path $desc.Config 'settings.json'
$utf8 = [Text.UTF8Encoding]::new($false, $true)
function Read-MintDefaults([string] $File) {
    $source = Get-Item -LiteralPath $File
    if ($source -isnot [IO.FileInfo] -or $source.Length -gt 4096) {
        throw 'Expected a defaults file of at most 4096 bytes.'
    }
    $json = $utf8.GetString([IO.File]::ReadAllBytes($source.FullName)).TrimStart([char]0xfeff)
    # Both shells accept extensions to JSON and can silently discard duplicate keys.
    # Require exactly three unsigned integer members before checking all three names.
    $space = '[ \t\r\n]*'
    $member = '"(revision|font_size|scrollback_lines)"' + $space + ':' + $space + '[1-9][0-9]{0,8}'
    if ($json -cnotmatch "\A$space\{$space($member$space,$space){2}$member$space\}$space\z") {
        throw 'Expected revision, font_size and scrollback_lines as positive JSON integers.'
    }
    $defaults = ConvertFrom-Json -InputObject $json
    if (-not $defaults.revision -or $defaults.font_size -lt 8 -or $defaults.font_size -gt 32 -or
        $defaults.scrollback_lines -lt 1000 -or $defaults.scrollback_lines -gt 10000000) {
        throw 'Specify one revision, font_size (8-32) and scrollback_lines (1000-10000000).'
    }
    return $defaults
}
$defaults = Read-MintDefaults $Path
$backup = Join-Path $desc.Config 'mint-team-defaults.previous.json'
if ($Team) { $settings = Join-Path $desc.Config 'mint-team-defaults.json' }
$values = [ordered]@{
    font_size = $defaults.font_size
    scrollback_lines = $defaults.scrollback_lines
}
if ($Team) { $values['revision'] = $defaults.revision }
$created = $false
if ($Team -or -not [IO.File]::Exists($settings)) {
    # A redirected Mint directory could point into another profile.
    $profiles = Split-Path -Parent $desc.Config
    foreach ($dir in (Split-Path -Parent $profiles), $profiles, $desc.Config) {
        if ((Test-Path -LiteralPath $dir) -and
            ((Get-Item -LiteralPath $dir -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Refusing to initialize settings under a redirected Mint directory.'
        }
    }
    $null = [IO.Directory]::CreateDirectory($desc.Config)
    if ($Team) {
        foreach ($target in $settings, $backup) {
            if ((Test-Path -LiteralPath $target) -and
                ((Get-Item -LiteralPath $target -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw 'Refusing a redirected team file.'
            }
        }
    }
    $temp = Join-Path $desc.Config ([IO.Path]::GetRandomFileName())
    $data = $utf8.GetBytes((ConvertTo-Json -InputObject $values))
    $file = [IO.File]::Open($temp, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    try {
        try { $file.Write($data, 0, $data.Length) }
        finally { $file.Dispose() }
        if ($Team -and [IO.File]::Exists($settings)) {
            # Do not replace a valid fallback with a damaged deployment.
            $valid = $true
            try { $null = Read-MintDefaults $settings }
            catch { $valid = $false }
            if ($valid) { [IO.File]::Replace($temp, $settings, $backup) }
            else {
                $discard = Join-Path $desc.Config ([IO.Path]::GetRandomFileName())
                [IO.File]::Replace($temp, $settings, $discard)
                [IO.File]::Delete($discard)
            }
        } else {
            # A concurrent first publication wins.
            [IO.File]::Move($temp, $settings)
        }
        $created = $true
    } finally {
        [IO.File]::Delete($temp)
    }
}
[pscustomobject]@{
    Created = $created
    ImportedRevision = $(if ($created) { $defaults.revision })
    Profile = $desc.Profile
    Settings = $settings
}
