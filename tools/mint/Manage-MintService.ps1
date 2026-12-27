#Requires -Version 5.1
<#
.SYNOPSIS
Manage one explicitly selected local development service under a Mint profile.
.EXAMPLE
./tools/mint/Manage-MintService.ps1 -Service ./api.json -Profile dev -Action Status
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Service,
    [Parameter(Mandatory)][ValidateSet('Start', 'Stop', 'Restart', 'Status', 'Logs')][string] $Action,
    [string] $Profile = 'default',
    [ValidateRange(1, 10000)][int] $Tail = 100
)
$ErrorActionPreference = 'Stop'
$profileInfo = & (Join-Path $PSScriptRoot 'Start-Mint.ps1') -Profile $Profile -Describe
$file = Get-Item -LiteralPath $Service -Force
if ($file.PSIsContainer -or $file.Extension -ne '.json') { throw 'Expected a service JSON file.' }
$text = [IO.File]::ReadAllText($file.FullName, [Text.UTF8Encoding]::new($false, $true))
if (!$text.TrimStart().StartsWith('{')) { throw 'Expected a service object.' }
$spec = $text | ConvertFrom-Json
$identifier = '\A[A-Za-z][A-Za-z0-9_-]{0,62}\z'
if ($spec.name -isnot [string] -or $spec.name -cnotmatch $identifier) { throw 'Invalid service name.' }
$services = Join-Path $profileInfo.Config 'services'
$homeDir = Join-Path $services "svc-$($spec.name.ToLowerInvariant())"
$current = Join-Path $homeDir 'current.json'
$workerScript = Join-Path $PSScriptRoot 'Start-MintServiceWorker.ps1'

function Assert-Unlinked([string] $Path) {
    if ((Test-Path -LiteralPath $Path) -and
        ((Get-Item -LiteralPath $Path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw "Refusing linked path $Path"
    }
}
function Get-LocalPath([string] $Path, [bool] $Directory) {
    if ($Path -notmatch '\A[A-Za-z]:[\\/]' -or $Path.Substring(2).Contains(':') -or
        [IO.DriveInfo]::new($Path.Substring(0, 3)).DriveType -eq [IO.DriveType]::Network) {
        throw "Expected a local drive path, got $Path"
    }
    $item = Get-Item -LiteralPath $Path -Force
    if ($item.PSIsContainer -ne $Directory) { throw "Unexpected file type at $Path" }
    return $item.FullName
}
function New-ServiceRequest {
    foreach ($field in $spec.PSObject.Properties.Name) {
        if ($field -notin 'name', 'program', 'args', 'cwd', 'port', 'log') { throw "Unknown service field $field" }
    }
    if ($spec.cwd -isnot [string] -or [string]::IsNullOrWhiteSpace($spec.cwd)) { throw 'Missing cwd.' }
    $cwd = $spec.cwd
    if (![IO.Path]::IsPathRooted($cwd)) { $cwd = [IO.Path]::Combine($file.DirectoryName, $cwd) }
    $cwd = Get-LocalPath $cwd $true
    $program = $spec.program
    if ($program -isnot [string] -or $program -notmatch '\.exe\z') { throw 'Expected a local .exe.' }
    if ($program -match '\A[A-Za-z0-9_.-]+\.exe\z') {
        $program = (Get-Command -Name $program -CommandType Application | Select-Object -First 1).Source
    }
    $program = Get-LocalPath $program $false
    if ($spec.args -isnot [array]) { throw 'Expected args as a string array.' }
    foreach ($word in $spec.args) {
        if ($word -isnot [string] -or $word.Contains([char]0)) { throw 'Invalid service argument.' }
    }
    if ($spec.log -isnot [string] -or $spec.log -cnotmatch $identifier) { throw 'Invalid log prefix.' }
    if ($spec.PSObject.Properties['port'] -and
        (($spec.port -isnot [int] -and $spec.port -isnot [long]) -or $spec.port -lt 1 -or $spec.port -gt 65535)) {
        throw 'Invalid TCP port.'
    }
    [pscustomobject]@{
        Source = $file.FullName
        Name = $spec.name
        Run = [guid]::NewGuid().ToString('N')
        Program = $program
        Arguments = $spec.args
        Cwd = $cwd
        Port = $spec.port
        Log = $spec.log
    }
}

function Test-Instance([int] $Number, [long] $Ticks) {
    try { $p = [Diagnostics.Process]::GetProcessById($Number) }
    catch [ArgumentException] { return $false }
    try { return !$p.HasExited -and $p.StartTime.ToUniversalTime().Ticks -eq $Ticks }
    finally { $p.Dispose() }
}
function Get-ServiceState($Record) {
    if (!$Record -or !$Record.Worker) { return 'Stopped' }
    $dir = Join-Path $homeDir $Record.Run
    if ([IO.File]::Exists((Join-Path $dir 'failure'))) { return 'Failed' }
    if ([IO.File]::Exists((Join-Path $dir 'exit'))) { return 'Exited' }
    $workerAlive = Test-Instance $Record.Worker $Record.WorkerTime
    $serviceAlive = Test-Instance $Record.ProcessId $Record.ProcessTime
    if (!$workerAlive -and !$serviceAlive) { return 'Stopped' }
    if (!$workerAlive -or !$serviceAlive) { return 'Stale' }
    return 'Running'
}
function Test-PortOccupied([int] $Port) {
    $listeners = [Net.NetworkInformation.IPGlobalProperties]::GetIPGlobalProperties().GetActiveTcpListeners()
    return $listeners.Port -contains $Port
}
function Start-LocalService($Request) {
    if ($Request.Port -and (Test-PortOccupied $Request.Port)) { throw "TCP port $($Request.Port) is occupied." }
    $dir = Join-Path $homeDir $Request.Run
    $null = New-Item -ItemType Directory -Path $dir
    [IO.File]::WriteAllText((Join-Path $dir 'request.json'), ($Request | ConvertTo-Json))
    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
    $arguments = "-NoProfile -NonInteractive -File ""$workerScript"" -RunDirectory ""$dir"""
    $worker = Start-Process -FilePath $shell -ArgumentList $arguments -WorkingDirectory $dir -WindowStyle Hidden -PassThru
    try {
        $started = Join-Path $dir 'started.json'
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while (![IO.File]::Exists($started)) {
            if ($worker.HasExited) {
                $failure = Join-Path $dir 'failure'
                if ([IO.File]::Exists($failure)) { throw [IO.File]::ReadAllText($failure) }
                throw "Service worker failed. Check $dir"
            }
            if ([DateTime]::UtcNow -gt $deadline) { throw 'Service startup timed out.' }
            Start-Sleep -Milliseconds 100
        }
        $instance = [IO.File]::ReadAllText($started) | ConvertFrom-Json
        if ($instance.Worker -ne $worker.Id -or $instance.WorkerTime -ne $worker.StartTime.ToUniversalTime().Ticks) {
            throw 'Worker identity mismatch.'
        }
        foreach ($property in $instance.PSObject.Properties) {
            $Request | Add-Member -NotePropertyName $property.Name -NotePropertyValue $property.Value
        }
        $pending = Join-Path $dir 'current.tmp'
        [IO.File]::WriteAllText($pending, ($Request | ConvertTo-Json))
        if ([IO.File]::Exists($current)) { [IO.File]::Replace($pending, $current, (Join-Path $dir 'previous.json')) }
        else { [IO.File]::Move($pending, $current) }
        [IO.File]::WriteAllText((Join-Path $dir 'accepted'), '')
        return $Request
    } catch {
        if (!$worker.HasExited) { $worker.Kill(); $worker.WaitForExit() }
        throw
    } finally { $worker.Dispose() }
}
function Stop-LocalService($Record) {
    # Only this run's worker observes its stop file. Never reopen a PID for termination.
    $dir = Join-Path $homeDir $Record.Run
    [IO.File]::WriteAllText((Join-Path $dir 'stop'), '')
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while ((Test-Instance $Record.Worker $Record.WorkerTime) -or
           (Test-Instance $Record.ProcessId $Record.ProcessTime)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw 'Service did not stop in time.' }
        Start-Sleep -Milliseconds 100
    }
}

foreach ($path in $profileInfo.Config, $services, $homeDir, $current) { Assert-Unlinked $path }
$null = [IO.Directory]::CreateDirectory($homeDir)
$lockPath = Join-Path $homeDir 'control.lock'
Assert-Unlinked $lockPath
$lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
try {
    $record = $null
    if ([IO.File]::Exists($current)) {
        $record = [IO.File]::ReadAllText($current) | ConvertFrom-Json
        if ($record.Source -ne $file.FullName -or $record.Name -ne $spec.name -or
            $record.Run -cnotmatch '\A[0-9a-f]{32}\z' -or $record.Log -cnotmatch $identifier) {
            throw 'Service name already belongs to another file or the saved record is invalid.'
        }
        Assert-Unlinked (Join-Path $homeDir $record.Run)
    }
    $state = Get-ServiceState $record
    if ($state -eq 'Stale' -and $Action -notin 'Status', 'Logs') { throw 'Stale service identity. No action taken.' }
    if ($Action -in 'Start', 'Restart') {
        if ($Action -eq 'Start' -and $state -eq 'Running') { throw 'Service is already running.' }
        $request = New-ServiceRequest
        if ($state -eq 'Running' -and $request.Port -and $request.Port -ne $record.Port -and
            (Test-PortOccupied $request.Port)) { throw "TCP port $($request.Port) is occupied." }
    }
    if ($Action -in 'Stop', 'Restart' -and $state -eq 'Running') { Stop-LocalService $record }
    if ($Action -in 'Start', 'Restart') { $record = Start-LocalService $request }
    if (!$record) {
        if ($Action -eq 'Logs') { throw 'No runs recorded.' }
        $record = New-ServiceRequest
    }
    $state = Get-ServiceState $record
    $dir = Join-Path $homeDir $record.Run
    $stdout = Join-Path $dir "service-$($record.Log).out.log"
    $stderr = Join-Path $dir "service-$($record.Log).err.log"
    if ($Action -eq 'Logs') {
        Assert-Unlinked $stdout
        Assert-Unlinked $stderr
        return [pscustomobject]@{
            Stdout = @(Get-Content -LiteralPath $stdout -Tail $Tail -Encoding UTF8)
            Stderr = @(Get-Content -LiteralPath $stderr -Tail $Tail -Encoding UTF8)
        }
    }
    $portState = 'Unspecified'
    if ($record.Port) {
        $portState = 'Free'
        if (Test-PortOccupied $record.Port) {
            $portState = 'Occupied'
            if ($state -eq 'Running' -and (Get-NetTCPConnection -State Listen -LocalPort $record.Port -OwningProcess $record.ProcessId -ErrorAction SilentlyContinue)) {
                $portState = 'Listening'
            }
        }
    }
    [pscustomobject]@{
        Name = $record.Name
        Profile = $profileInfo.Profile
        State = $state
        ExitCode = $(if ($state -eq 'Exited') { [int][IO.File]::ReadAllText((Join-Path $dir 'exit')) })
        ProcessId = $record.ProcessId
        Program = $record.Program
        Arguments = $record.Arguments
        Cwd = $record.Cwd
        Port = $record.Port
        PortState = $portState
        Stdout = $stdout
        Stderr = $stderr
    }
} finally { $lock.Dispose() }
