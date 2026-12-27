#Requires -Version 5.1
<#
.SYNOPSIS
Open a local project in an existing Mint profile, optionally starting one named task.
.EXAMPLE
./tools/mint/Open-MintProject.ps1 -Project .\demo.json -Profile dev -Describe
.EXAMPLE
./tools/mint/Open-MintProject.ps1 -Project .\demo.json -Profile dev -Task build
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Project,
    [string] $Profile = 'default',
    [string] $Executable,
    [ValidateNotNullOrEmpty()][string] $Task,
    [switch] $Describe
)

$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$options = @{ Profile = $Profile }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$profileInfo = & $launcher @options -Describe
$identifier = '\A[A-Za-z][A-Za-z0-9._-]{0,62}\z'

function Invoke-ProjectCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command | ConvertFrom-Json
}

function Get-LocalItem([string] $Path, [bool] $Directory) {
    if ($Path -notmatch '\A[A-Za-z]:[\\/]' -or $Path.Substring(2).Contains(':') -or
        [IO.DriveInfo]::new($Path.Substring(0, 3)).DriveType -eq [IO.DriveType]::Network) {
        throw "Expected a local drive path, got $Path"
    }
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.PSIsContainer -ne $Directory) { throw "Unexpected file type at $Path" }
    return $item
}

function Resolve-TaskProgram([string] $Program) {
    if ($Program -match '\A[A-Za-z0-9_.-]+\.exe\z') {
        $Program = (Get-Command -Name $Program -CommandType Application | Select-Object -First 1).Source
    }
    $file = Get-LocalItem $Program $false
    if ($file.Extension -ne '.exe') { throw 'Task program must be a local .exe.' }
    return $file.FullName
}

# Read only the explicitly named file. Relative roots are relative to that file.
$file = Get-Item -LiteralPath $Project -Force
if ($file.PSIsContainer -or $file.Extension -ne '.json') { throw 'Expected a project JSON file.' }
$text = [IO.File]::ReadAllText($file.FullName, [Text.UTF8Encoding]::new($false, $true))
if (!$text.TrimStart().StartsWith('{')) { throw 'Expected a project object.' }
$spec = $text | ConvertFrom-Json
if ($spec.session -isnot [string] -or $spec.session -cnotmatch $identifier) { throw 'Invalid session name.' }
if ($spec.root -isnot [string] -or [string]::IsNullOrWhiteSpace($spec.root)) { throw 'Missing project root.' }
$path = $spec.root
if (![IO.Path]::IsPathRooted($path)) { $path = [IO.Path]::Combine($file.DirectoryName, $path) }
$root = (Get-LocalItem $path $true).FullName
$session = $spec.session
$tasks = @{}
if ($spec.PSObject.Properties['tasks'] -and $spec.tasks -isnot [array]) { throw 'Expected a tasks array.' }
foreach ($entry in $spec.tasks) {
    if ($entry.name -isnot [string] -or $entry.name -cnotmatch $identifier -or $tasks.ContainsKey($entry.name)) {
        throw 'Invalid or duplicate task name.'
    }
    foreach ($field in $entry.PSObject.Properties.Name) {
        if ($field -notin 'name', 'program', 'args') { throw "Unknown task field $field" }
    }
    if ($entry.program -isnot [string] -or [string]::IsNullOrWhiteSpace($entry.program) -or
        ($entry.PSObject.Properties['args'] -and $entry.args -isnot [array])) {
        throw "Invalid program or args for $($entry.name)"
    }
    foreach ($word in $entry.args) {
        if ($word -isnot [string] -or $word.Contains([char]0)) { throw 'Expected string arguments without NUL.' }
    }
    $tasks[$entry.name] = $entry
}

$result = [pscustomobject]@{
    Profile = $profileInfo.Profile
    Project = $file.FullName
    Root = $root
    Session = $session
    SessionId = $null
    BlockId = $null
    Created = $false
    Task = $Task
    Tasks = @($tasks.get_Keys() | Sort-Object)
}
if ($Task) {
    if (!$tasks.ContainsKey($Task)) { throw "Unknown project task $Task" }
    $selected = $tasks[$Task]
    # Never send project-supplied words through Tern's shell command parser.
    # Only our fixed runner and a single data argument cross that boundary.
    $payload = @{ root = $root; program = Resolve-TaskProgram $selected.program; args = $selected.args }
    if ($Describe) {
        $result | Add-Member -NotePropertyName Program -NotePropertyValue $payload.program
        $result | Add-Member -NotePropertyName Arguments -NotePropertyValue $payload.args
        return $result
    }
    $data = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes(($payload | ConvertTo-Json -Compress)))
    $runner = Join-Path $PSScriptRoot 'Invoke-MintTask.ps1'
    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
    if ($data.Length -gt 24000) { throw 'Task arguments are too long for the Windows command line.' }
}
if ($Describe) { return $result }

try { $listing = Invoke-ProjectCli @('ls', '--json') }
catch { throw "Open Mint profile '$Profile' first. $($_.Exception.Message)" }
if ($listing.sessions -isnot [array]) { throw 'Missing session list.' }
$found = @($listing.sessions | Where-Object name -EQ $session)
$bindings = Join-Path $profileInfo.Config 'projects'
$binding = Join-Path $bindings "session-$($session.ToLowerInvariant()).json"
foreach ($path in $bindings, $binding) {
    if ((Test-Path -LiteralPath $path) -and
        ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Refusing a linked project binding at $path"
    }
}
if ($found.Count -eq 0) {
    $null = [IO.Directory]::CreateDirectory($bindings)
    $new = Invoke-ProjectCli @('new', 'session', $session, '--cwd', $root, '--json')
    if (!$new.session -or !$new.block) { throw 'Missing new session or block ID.' }
    $result.SessionId = $new.session
    $result.BlockId = $new.block
    $result.Created = $true
    $record = $result | Select-Object Project, Root, Session, SessionId, BlockId | ConvertTo-Json
    [IO.File]::WriteAllText($binding, $record, [Text.UTF8Encoding]::new($false))
} else {
    if ($found.Count -ne 1 -or !(Test-Path -LiteralPath $binding -PathType Leaf)) {
        throw "Ambiguous or unmanaged session '$session'. Choose another session name."
    }
    $saved = [IO.File]::ReadAllText($binding) | ConvertFrom-Json
    $existing = $found[0]
    $anchor = @($existing.tabs.blocks | Where-Object id -EQ $saved.BlockId)
    if ($saved.Session -ne $session -or $saved.Project -ne $file.FullName -or $saved.Root -ne $root -or
        $saved.SessionId -ne $existing.id -or $anchor.Count -ne 1 -or
        !$anchor[0].live -or $anchor[0].cwd -ne $root) {
        throw "Session '$session' does not match the project, root or original terminal."
    }
    $result.SessionId = $existing.id
    $result.BlockId = $anchor[0].id
    if (!$Task) { $null = Invoke-ProjectCli @('focus', $result.BlockId, '--json') }
}
if ($Task) {
    $tab = Invoke-ProjectCli @('new', 'tab', $result.SessionId, '--cwd', $root, '--keep-open', '--json',
        '--', $shell, '-NoProfile', '-NonInteractive', '-File', $runner, '-Payload', $data)
    if ($tab.session -ne $result.SessionId -or !$tab.block) { throw 'Unexpected task destination.' }
    $result.BlockId = $tab.block
}
$result
