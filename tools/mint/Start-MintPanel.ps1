#Requires -Version 5.1
<#
.SYNOPSIS
Open one manifest-backed Mint view in a new tab of the selected profile.
.EXAMPLE
./tools/mint/Start-MintPanel.ps1 -View Projects -Profile dev -Config C:\Private\workbench.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidateSet('Projects','Services','Connections','Endpoints','Tools','Snippets','Terminals')]
    [string] $View,
    [string] $Config,
    [string] $Profile = 'default',
    [string] $Executable
)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$panel = Join-Path $PSScriptRoot 'blocks/mint_panel.py'
if (!$Executable) { $Executable = Join-Path $PSScriptRoot '../../target/debug/tern.exe' }
$binary = Get-Item -LiteralPath $Executable -ErrorAction Stop
foreach ($required in 'conpty.dll', 'OpenConsole.exe') {
    if (!(Test-Path -LiteralPath (Join-Path $binary.DirectoryName $required) -PathType Leaf)) {
        throw 'Install the Mint Surface package with its matching ConPTY files.'
    }
}
foreach ($required in $panel, (Join-Path $PSScriptRoot 'blocks/mint_block.py'),
        (Join-Path $PSScriptRoot '../../sdk/python/src/tern_sdk/__init__.py')) {
    if (!(Test-Path -LiteralPath $required -PathType Leaf)) { throw "Missing Surface dependency $required" }
}
$uv = (Get-Command uv.exe -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$options = @{ Profile = $Profile; Executable = $binary.FullName }
$info = & $launcher @options -Describe
$command = @($uv, 'run', '--quiet', '--offline', '--no-project', '--no-config', '--no-python-downloads',
    'python', '-I', '-B', '-X', 'utf8', $panel, '--view', $View.ToLowerInvariant(), '--profile', $info.Profile, '--executable', $binary.FullName)
if ($Config) {
    if (![IO.Path]::IsPathRooted($Config)) { $Config = [IO.Path]::Combine($PWD.ProviderPath, $Config) }
    if ($Config -notmatch '\A[A-Za-z]:[\\/]' -or $Config.Substring(2).Contains(':') -or
        [IO.DriveInfo]::new($Config.Substring(0, 3)).DriveType -eq [IO.DriveType]::Network) {
        throw 'Choose a trusted local JSON file.'
    }
    $Config = [IO.Path]::GetFullPath($Config)
    $part = [IO.Path]::GetPathRoot($Config)
    foreach ($name in $Config.Substring($part.Length).Split('\')) {
        $part = [IO.Path]::Combine($part, $name)
        if ([IO.File]::GetAttributes($part) -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Linked paths are not allowed for manifest definitions.'
        }
    }
    if ([IO.Path]::GetExtension($Config) -ne '.json' -or ![IO.File]::Exists($Config)) {
        throw 'Select a local JSON manifest file.'
    }
    $command += @('--config', $Config)
}
function Get-MintWindow {
    try {
        $tree = & $launcher @options -TernArgs @('inspect', '--json') -Capture | ConvertFrom-Json
        if ($tree.clients | Where-Object { $_.kind -eq 'window' -and !$_.window }) { return $tree }
    } catch { Write-Verbose 'Waiting for the profile window.' }
}
$tree = Get-MintWindow
if (!$tree) {
    $window = & (Join-Path $PSScriptRoot 'Start-MintWebWindow.ps1') @options -PassThru
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(60)
        do {
            if ($window.HasExited) { throw 'Mint window exited before the panel opened.' }
            Start-Sleep -Milliseconds 300
            $tree = Get-MintWindow
            if ([DateTime]::UtcNow -gt $deadline) { throw 'Timed out waiting for the Mint window.' }
        } until ($tree.sessions.Count)
    } finally { $window.Dispose() }
}
# A dedicated tab never injects commands into an existing terminal.
$arguments = @('new', 'tab', '--cwd', $PSScriptRoot, '--json', '--direct', '--') + $command
$opened = & $launcher @options -TernArgs $arguments -Capture | ConvertFrom-Json
if (!$opened.block) { throw 'Mint did not create a panel block.' }
$null = & $launcher @options -TernArgs @('focus', $opened.block, '--json') -Capture
[pscustomobject]@{ Profile = $info.Profile; BlockId = $opened.block; SessionId = $opened.session; Config = $Config; View = $View }
