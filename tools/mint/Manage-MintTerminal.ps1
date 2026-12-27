#Requires -Version 5.1
<#
.SYNOPSIS
List live Mint terminals, retain one outside its source session or move it to another session.
.EXAMPLE
./tools/mint/Manage-MintTerminal.ps1 -Profile dev -Action Retain -BlockId 42
.EXAMPLE
./tools/mint/Manage-MintTerminal.ps1 -Profile dev -Action Move -BlockId 42 -Session build
#>
[CmdletBinding(DefaultParameterSetName='List')]
param(
    [ValidateSet('List', 'Retain', 'Move')][string] $Action = 'List',
    [uint64] $BlockId,
    [string] $Session,
    [string] $Profile = 'default',
    [string] $Executable
)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$options = @{ Profile = $Profile }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
$holding = 'Mint-Retained'
$binding = Join-Path $info.Config 'retained-session.json'

function Invoke-TerminalCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command | ConvertFrom-Json
}

function Get-LiveTerminals($Tree) {
    foreach ($space in $Tree.sessions) {
        foreach ($tab in $space.tabs) {
            foreach ($block in $tab.blocks) {
                if (!$block.live -or $block.hibernated -or $null -ne $block.exited) { continue }
                [pscustomobject]@{
                    Profile = $info.Profile
                    Session = $space.name
                    SessionId = $space.id
                    BlockId = $block.id
                    Program = $block.program
                    Cwd = $block.cwd
                    Retained = $space.name -eq $holding -and $space.id -eq $saved.session -and
                        $space.tabs.blocks.id -contains $saved.block
                }
            }
        }
    }
}

if ($Action -eq 'List' -and ($BlockId -or $Session)) { throw 'List takes no block or session.' }
if ($Action -ne 'List' -and !$BlockId) { throw 'Specify a live terminal with -BlockId.' }
if ($Action -eq 'Move' -and [string]::IsNullOrWhiteSpace($Session)) { throw 'Specify the destination with -Session.' }
if ($Action -eq 'Retain' -and $Session) { throw 'Retain uses a dedicated session.' }
if ($Action -eq 'Move' -and $Session -eq $holding) { throw 'Use Retain to move into the holding session.' }

$tree = Invoke-TerminalCli @('ls', '--json')
$saved = $null
if (Test-Path -LiteralPath $binding) {
    if ((Get-Item -LiteralPath $binding -Force).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Refusing linked retention metadata.'
    }
    $saved = [IO.File]::ReadAllText($binding) | ConvertFrom-Json
}
if ($Action -eq 'List') { return Get-LiveTerminals $tree }

$matchesFound = @(Get-LiveTerminals $tree | Where-Object BlockId -EQ $BlockId)
if ($matchesFound.Count -ne 1) { throw "No unique live terminal for block $BlockId." }
$source = $matchesFound[0]
$peers = @($tree.sessions.tabs.blocks | Where-Object { $_.pip.owner -eq $BlockId })
if ($peers.Count) { throw 'Dock the floating blocks first to avoid moving them too.' }
$processId = (Invoke-TerminalCli @('process', $BlockId, '--json')).child.pid
if (!$processId) { throw 'Cannot verify the running terminal process.' }

$targetName = if ($Action -eq 'Retain') { $holding } else { $Session }
$dest = @($tree.sessions | Where-Object name -EQ $targetName)
if ($dest.Count -gt 1) { throw "Ambiguous destination session '$targetName'." }
if ($Action -eq 'Retain') {
    if (!$dest.Count) {
        # The CLI needs a destination block. Keep an exited marker so the
        # holding session can be reused without running a permanent shell.
        $saved = Invoke-TerminalCli @('new', 'session', $holding, '--cwd', $info.Config, '--keep-open',
            '--json', '--', 'cmd.exe', '/d', '/c', 'echo', $holding)
        if (!$saved.session -or !$saved.block) { throw 'Missing holding session or marker.' }
        [IO.File]::WriteAllText($binding, ($saved | ConvertTo-Json))
    } elseif ($dest[0].id -ne $saved.session -or $dest[0].tabs.blocks.id -notcontains $saved.block) {
        throw "Unmanaged '$holding' session. Rename it before retaining a terminal."
    }
    $destination = $saved.session
    $anchor = $saved.block
} else {
    if (!$dest.Count) { throw "Missing destination session '$Session'." }
    $destination = $dest[0].id
    $target = $dest[0].tabs.blocks | Where-Object { $_.live -and !$_.pip -and !$_.hibernated } | Select-Object -First 1
    if (!$target) { throw 'The destination needs a terminal in a regular tab.' }
    $anchor = $target.id
}

if ($source.SessionId -eq $destination) { return $source }
# Recheck both IDs just before the move. Never send input or replay commands.
$tree = Invoke-TerminalCli @('ls', '--json')
$from = $tree.sessions | Where-Object id -EQ $source.SessionId
$to = $tree.sessions | Where-Object id -EQ $destination
if ($from.tabs.blocks.id -notcontains $BlockId -or $to.name -ne $targetName -or
    $to.tabs.blocks.id -notcontains $anchor -or
    (Invoke-TerminalCli @('process', $BlockId, '--json')).child.pid -ne $processId) {
    throw 'Terminal or destination changed before the move.'
}
$null = Invoke-TerminalCli @('move', $BlockId, 'right-of', $anchor, '--json')
try {
    $null = Invoke-TerminalCli @('move', $BlockId, 'new-tab', '--json')
    if ($Action -eq 'Move') { $null = Invoke-TerminalCli @('focus', $BlockId, '--json') }
} catch {
    throw "Block $BlockId moved, but final layout failed. Inspect List before continuing. $($_.Exception.Message)"
}
$tree = Invoke-TerminalCli @('ls', '--json')
$after = @(Get-LiveTerminals $tree | Where-Object BlockId -EQ $BlockId)
if ($after.Count -ne 1 -or $after[0].SessionId -ne $destination -or
    (Invoke-TerminalCli @('process', $BlockId, '--json')).child.pid -ne $processId) {
    throw 'Cannot verify terminal continuity. Inspect List before continuing.'
}
$after[0]
