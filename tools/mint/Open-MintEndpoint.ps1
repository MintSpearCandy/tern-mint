#Requires -Version 5.1
<#
.SYNOPSIS
List a local catalog or open one Web or read-only SQLite block in Mint.
.EXAMPLE
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Group dev
.EXAMPLE
./tools/mint/Open-MintEndpoint.ps1 -Catalog ./connections.json -Profile dev -Id docs
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Catalog,
    [string] $Group,
    [string] $Id,
    [string] $Profile = 'default',
    [string] $Executable,
    [switch] $Describe,
    [string] $ExpectedSha256
)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$options = @{ Profile = $Profile }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
$identifier = '\A[A-Za-z][A-Za-z0-9._-]{0,62}\z'
$groupPattern = '\A[^/\\\x00-\x1f]+(?:/[^/\\\x00-\x1f]+)*\z'

function Get-LocalFile([string] $Path, [string] $Base) {
    if (![IO.Path]::IsPathRooted($Path)) { $Path = [IO.Path]::Combine($Base, $Path) }
    if ($Path -notmatch '\A[A-Za-z]:[\\/]' -or $Path.Substring(2).Contains(':') -or
        [IO.DriveInfo]::new($Path.Substring(0, 3)).DriveType -eq [IO.DriveType]::Network) {
        throw 'Choose a file on a local drive.'
    }
    $full = [IO.Path]::GetFullPath($Path)
    $part = [IO.Path]::GetPathRoot($full)
    foreach ($name in $full.Substring($part.Length).Split('\')) {
        $part = [IO.Path]::Combine($part, $name)
        if ([IO.File]::GetAttributes($part) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Linked files and folders are not supported.'
        }
    }
    $file = Get-Item -LiteralPath $full -Force
    if ($file.PSIsContainer) { throw 'Expected a local file.' }
    $file
}
function Invoke-EndpointCli([string[]] $Command) {
    & $launcher @options -TernArgs $Command -Capture | ConvertFrom-Json
}

$file = Get-LocalFile $Catalog $PWD.ProviderPath
if ($file.Extension -ne '.json') { throw 'Choose a local JSON catalog.' }
$text = & (Join-Path $PSScriptRoot 'Read-MintDefinition.ps1') -Path $file.FullName -ExpectedSha256 $ExpectedSha256
if (!$text.TrimStart().StartsWith('[')) { throw 'Expected a JSON array.' }
if ($Group -and $Group -notmatch $groupPattern) { throw 'Invalid group path.' }
$seen = @{}
$rows = foreach ($item in ($text | ConvertFrom-Json)) {
    if ($item.id -isnot [string] -or $item.id -cnotmatch $identifier -or $seen.ContainsKey($item.id)) {
        throw 'Invalid or duplicate endpoint ID.'
    }
    $seen[$item.id] = $true
    if ($item.group -isnot [string] -or $item.group -notmatch $groupPattern) { throw 'Invalid group path.' }
    if ($item.type -isnot [string] -or $item.type -notin 'web', 'sqlite') { throw 'Unsupported endpoint type.' }
    $web = $item.type -eq 'web'
    $field = if ($web) { 'url' } else { 'path' }
    foreach ($key in $item.PSObject.Properties.Name) {
        if ($key -notin 'id', 'type', 'group', $field) { throw 'Unexpected endpoint field. Do not store credentials.' }
    }
    $target = $item.$field
    if ($target -isnot [string] -or [string]::IsNullOrWhiteSpace($target)) { throw "Missing endpoint $field." }
    if ($web) {
        $uri = $null
        if ($target -notmatch '\Ahttps?://' -or $target -match '[\s\\?#@\x00-\x1f]' -or
            ![Uri]::TryCreate($target, [UriKind]::Absolute, [ref]$uri) -or !$uri.Host -or $uri.UserInfo) {
            throw 'Use an HTTP or HTTPS URL without credentials, query or fragment.'
        }
        # .NET accepts legacy IPv4 forms such as 010.0.0.1 and 127.1.
        # Reject them before listing or opening, including numeric DNS
        # fallbacks that another URL parser may interpret differently.
        $authority = ($target -split '://', 2)[1].Split('/')[0]
        if (!$authority.StartsWith('[')) {
            $server = $authority.Split(':')[0]
            if ($uri.HostNameType -eq 'IPv4' -or
                $server -match '\A(?:0x[0-9a-f]+|[0-9]+)(?:\.(?:0x[0-9a-f]+|[0-9]+))*\.?\z') {
                if ($uri.HostNameType -ne 'IPv4' -or $server -cne $uri.Host) {
                    throw 'Use canonical dotted-decimal IPv4 in web addresses.'
                }
            }
        }
        $target = $uri.AbsoluteUri
    }
    if (!$Group -or $item.group -eq $Group -or $item.group.StartsWith("$Group/", [StringComparison]::OrdinalIgnoreCase)) {
        [pscustomobject]@{ Id = $item.id; Group = $item.group; Type = $item.type; Target = $target }
    }
}
if (!$Id) { return $rows | Sort-Object Group, Id }
$entry = $rows | Where-Object Id -EQ $Id
if (!$entry) { throw 'No endpoint matches the selected ID and group.' }
if ($entry.Type -eq 'sqlite') {
    $db = Get-LocalFile $entry.Target $file.DirectoryName
    if ($db.Extension -notin '.sqlite', '.sqlite3', '.db') { throw 'Expected a SQLite database file.' }
    $stream = [IO.File]::Open($db.FullName, 'Open', 'Read', 'ReadWrite')
    try {
        $header = [byte[]]::new(16)
        if ($stream.Read($header, 0, 16) -ne 16 -or
            [Text.Encoding]::ASCII.GetString($header) -cne "SQLite format 3$([char]0)") {
            throw 'Missing SQLite database header.'
        }
    } finally { $stream.Dispose() }
    $entry.Target = $db.FullName
}
if ($Describe) { return $entry }

$tree = Invoke-EndpointCli @('inspect', '--json')
$windows = @($tree.clients | Where-Object { $_.kind -eq 'window' -and !$_.window })
if ($windows.Count -ne 1) { throw "Open the default Mint window for profile '$Profile' first." }
if ($entry.Type -eq 'sqlite') {
    $opened = Invoke-EndpointCli @('db', $entry.Target, '--read-only', '--tab', '--json')
    if (!$opened.blocks -or $opened.discarded) { throw 'Database block did not open.' }
    $block = $opened.blocks[0]
} else {
    $session = $tree.sessions | Where-Object shown
    $tab = $session.tabs | Where-Object shown
    $owner = @($tab.blocks | Where-Object focused)
    if ($owner.Count -ne 1) { throw 'Focus a block in the default Mint window.' }
    $op = @{ op = 'open'; owner = $owner[0].id; url = $entry.Target; how = 'beside' }
    $opened = Invoke-EndpointCli @('browser', ($op | ConvertTo-Json -Compress), '--timeout', '15')
    $block = $opened.ok.block
    if (!$block) { throw 'Browser block did not open.' }
    $release = @{ op = 'release'; block = $block } | ConvertTo-Json -Compress
    $null = Invoke-EndpointCli @('browser', $release, '--timeout', '5')
}
$entry | Add-Member -NotePropertyName BlockId -NotePropertyValue $block
$entry
