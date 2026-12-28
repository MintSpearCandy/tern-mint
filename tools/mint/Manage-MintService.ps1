#Requires -Version 5.1
<#
.SYNOPSIS
Manage one explicitly selected local development service under a Mint profile.
.EXAMPLE
./tools/mint/Manage-MintService.ps1 -Service ./api.json -Profile dev -Action Status
.EXAMPLE
./tools/mint/Manage-MintService.ps1 -Name api -Profile dev -Action Stop
#>
[CmdletBinding(DefaultParameterSetName='Definition')]
param(
    [Parameter(Mandatory, ParameterSetName='Definition')][string] $Service,
    [Parameter(Mandatory, ParameterSetName='Recorded')][string] $Name,
    [Parameter(Mandatory)][ValidateSet('Start', 'Stop', 'Restart', 'Status', 'Logs')][string] $Action,
    [Parameter(ParameterSetName='Definition')]
    [Parameter(Mandatory, ParameterSetName='Recorded')]
    [string] $Profile = 'default',
    [string] $ExpectedSha256,
    [ValidateRange(1, 10000)][int] $Tail = 100,
    [string] $ExpectedRecordSha256,
    [string] $ManualInputClient
)
$ErrorActionPreference = 'Stop'
$profileInfo = & (Join-Path $PSScriptRoot 'Start-Mint.ps1') -Profile $Profile -Describe
$byName = $PSCmdlet.ParameterSetName -eq 'Recorded'
if ($byName) {
    if ($Action -notin 'Status', 'Logs', 'Stop') { throw 'Start and Restart require -Service.' }
    $serviceName = $Name
} else {
    $file = Get-Item -LiteralPath $Service -Force
    if ($file.PSIsContainer -or $file.Extension -ne '.json') { throw 'Expected a service JSON file.' }
    $text = & (Join-Path $PSScriptRoot 'Read-MintDefinition.ps1') -Path $file.FullName -ExpectedSha256 $ExpectedSha256
    if (!$text.TrimStart().StartsWith('{')) { throw 'Expected a service object.' }
    $spec = $text | ConvertFrom-Json
    $serviceName = $spec.name
}
$identifier = '\A[A-Za-z][A-Za-z0-9_-]{0,62}\z'
if ($serviceName -isnot [string] -or $serviceName -cnotmatch $identifier) { throw 'Invalid service name.' }
$services = Join-Path $profileInfo.Config 'services'
$homeDir = Join-Path $services "svc-$($serviceName.ToLowerInvariant())"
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
function Read-ServiceTail([string] $Path) {
    # Bound bytes before decoding or splitting lines, even for old unbounded logs.
    # Read from newest to oldest, then decode once across a segment boundary.
    $buffer = [byte[]]::new(65536)
    $start = $buffer.Length
    foreach ($part in $Path, "$Path.1") {
        if (!$start) { break }
        Assert-Unlinked $part
        try {
            $stream = [IO.File]::Open($part, 'Open', 'Read', 'ReadWrite, Delete')
        } catch [IO.FileNotFoundException] { continue }
        try {
            $length = $stream.Length
            $count = [int][Math]::Min([long]$start, $length)
            $stream.Position = $length - $count
            $start -= $count
            $at = $start
            while ($count -gt 0) {
                $n = $stream.Read($buffer, $at, $count)
                if (!$n) { throw 'Service log changed while being read.' }
                $at += $n
                $count -= $n
            }
        } finally { $stream.Dispose() }
    }
    if ($start -eq $buffer.Length) { return }
    $text = [Text.Encoding]::UTF8.GetString($buffer, $start, $buffer.Length - $start)
    $lines = ($text -replace '[\x00-\x08\x0b\x0c\x0e-\x1f\x7f-\x9f\u202a-\u202e\u2066-\u2069]', '') -split '\r\n|\n|\r'
    $last = $lines.Length - 1
    if ($lines[$last] -eq '') { $last-- }
    for ($i = [Math]::Max(0, $last - $Tail + 1); $i -le $last; $i++) { $lines[$i] }
}

function Test-RunIdentity($Record, [string] $Directory) {
    $started = Join-Path $Directory 'started.json'
    Assert-Unlinked $started
    if (![IO.File]::Exists($started) -or ([IO.FileInfo]::new($started)).Length -gt 4096) { return $false }
    try { $instance = [IO.File]::ReadAllText($started) | ConvertFrom-Json }
    catch { return $false }
    foreach ($key in 'Worker', 'WorkerTime', 'ProcessId', 'ProcessTime') {
        $a = $Record.$key
        $b = $instance.$key
        if (($a -isnot [int] -and $a -isnot [long]) -or ($b -isnot [int] -and $b -isnot [long]) -or
            $a -le 0 -or $a -ne $b) { return $false }
    }
    return $Record.Worker -ne $Record.ProcessId
}
function Get-ServiceState($Record) {
    if (!$Record) { return 'Stopped' }
    $dir = Join-Path $homeDir $Record.Run
    if (!(Test-RunIdentity $Record $dir)) { return 'Stale' }
    $workerAlive = Test-Instance $Record.Worker $Record.WorkerTime
    $serviceAlive = Test-Instance $Record.ProcessId $Record.ProcessTime
    $failure = Join-Path $dir 'failure'
    $exitFile = Join-Path $dir 'exit'
    $stop = Join-Path $dir 'stop'
    foreach ($marker in $failure, $exitFile, $stop) { Assert-Unlinked $marker }
    if ($workerAlive -or $serviceAlive) {
        if (!$workerAlive -or !$serviceAlive -or [IO.File]::Exists($failure) -or
            [IO.File]::Exists($exitFile) -or [IO.File]::Exists($stop)) { return 'Stale' }
        return 'Running'
    }
    if ([IO.File]::Exists($failure)) { return 'Failed' }
    if ([IO.File]::Exists($exitFile)) { return 'Exited' }
    if ([IO.File]::Exists($stop)) { return 'Stopped' }
    return 'Interrupted'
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
    # The worker and service belong to the selected profile, regardless of
    # which terminal started this manager. Leave the caller's environment alone.
    $info = [Diagnostics.ProcessStartInfo]::new($shell)
    $info.Arguments = "-NoProfile -NonInteractive -File ""$workerScript"" -RunDirectory ""$dir"""
    $info.WorkingDirectory = $dir
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $info.EnvironmentVariables['TERN_CONFIG_DIR'] = $profileInfo.Config
    $info.EnvironmentVariables['TERN_DAEMON_SOCKET'] = $profileInfo.Socket
    foreach ($key in 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY',
                     'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE') {
        $null = $info.EnvironmentVariables.Remove($key)
    }
    $worker = [Diagnostics.Process]::Start($info)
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
    if (!(Test-RunIdentity $Record $dir)) { throw 'Stale service identity. No action taken.' }
    $stop = Join-Path $dir 'stop'
    Assert-Unlinked $stop
    if (![IO.File]::Exists($stop)) { [IO.File]::Open($stop, 'CreateNew', 'Write', 'None').Dispose() }
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while ((Test-Instance $Record.Worker $Record.WorkerTime) -or
           (Test-Instance $Record.ProcessId $Record.ProcessTime)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw 'Service did not stop in time.' }
        Start-Sleep -Milliseconds 100
    }
    # Windows can still report a listener briefly after both PIDs exit.
    # Only wait after stopping our own Job. A different owner must still
    # block the next Start, and must never be terminated by this controller.
    if ($Record.Port) {
        $release = [DateTime]::UtcNow.AddSeconds(3)
        while ((Test-PortOccupied $Record.Port) -and [DateTime]::UtcNow -lt $release) {
            Start-Sleep -Milliseconds 100
        }
    }
}

$profilesRoot = Split-Path -Parent $profileInfo.Config
foreach ($path in (Split-Path -Parent $profilesRoot), $profilesRoot, $profileInfo.Config, $services, $homeDir, $current) {
    Assert-Unlinked $path
}
if ($byName -and ![IO.File]::Exists($current)) { throw 'No recorded service in this profile.' }
$null = [IO.Directory]::CreateDirectory($homeDir)
$lockPath = Join-Path $homeDir 'control.lock'
Assert-Unlinked $lockPath
$lock = [IO.File]::Open($lockPath, 'OpenOrCreate', 'ReadWrite', 'None')
try {
    $record = $null
    if ([IO.File]::Exists($current) -and ([IO.FileInfo]::new($current)).Length -gt 1MB) {
        throw 'Invalid service record size.'
    }
    # The desktop confirms a particular run, not whichever instance happens
    # to own the name once this controller acquires its exclusive lock.
    if ($ExpectedRecordSha256) {
        Assert-Unlinked $current
        if ($ExpectedRecordSha256 -eq 'absent') {
            if ([IO.File]::Exists($current)) { throw 'Service instance changed.' }
        } else {
            if (![IO.File]::Exists($current)) { throw 'Service instance changed.' }
            $verified = & (Join-Path $PSScriptRoot 'Read-MintDefinition.ps1') -Path $current -ExpectedSha256 $ExpectedRecordSha256
            $record = $verified | ConvertFrom-Json
        }
    }
    if ([IO.File]::Exists($current)) {
        if (!$record) {
            if ($ExpectedRecordSha256) { throw 'Service instance changed.' }
            $record = [IO.File]::ReadAllText($current) | ConvertFrom-Json
        }
        if ($record.Source -isnot [string] -or (!$byName -and $record.Source -ne $file.FullName) -or
            $record.Name -isnot [string] -or $record.Name -ne $serviceName -or
            $record.Run -isnot [string] -or $record.Run -cnotmatch '\A[0-9a-f]{32}\z' -or
            $record.Log -isnot [string] -or $record.Log -cnotmatch $identifier) {
            throw 'Service name already belongs to another file or the saved record is invalid.'
        }
        Assert-Unlinked (Join-Path $homeDir $record.Run)
    }
    if ($byName -and !$record) { throw 'No recorded service in this profile.' }
    $state = Get-ServiceState $record
    if ($state -eq 'Stale' -and $Action -notin 'Status', 'Logs') { throw 'Stale service identity. No action taken.' }
    if ($Action -in 'Start', 'Restart') {
        if ($Action -eq 'Start' -and $state -eq 'Running') { throw 'Service is already running.' }
        $request = New-ServiceRequest
        # Manual input is a choice for a single launch, never a definition
        # property, a restart default or an operation on a running process.
        if ($ManualInputClient) {
            if ($Action -ne 'Start' -or !$ExpectedRecordSha256 -or !$ExpectedSha256) {
                throw 'Manual input requires a reviewed new start.'
            }
            $client = Get-LocalPath $ManualInputClient $false
            Assert-Unlinked $client
            if ($client -notmatch '\.exe\z') { throw 'Invalid input client.' }
            $request | Add-Member -NotePropertyName InputClient -NotePropertyValue $client
        }
        if ($state -eq 'Running' -and $request.Port -and $request.Port -ne $record.Port -and
            (Test-PortOccupied $request.Port)) { throw "TCP port $($request.Port) is occupied." }
    }
    if ($Action -in 'Stop', 'Restart' -and $state -eq 'Running') { Stop-LocalService $record }
    if ($Action -in 'Start', 'Restart') { $record = Start-LocalService $request }
    if (!$record) {
        if ($Action -eq 'Logs') { throw 'No runs recorded.' }
        $record = New-ServiceRequest
        $state = 'Stopped'
    } else { $state = Get-ServiceState $record }
    $dir = Join-Path $homeDir $record.Run
    $stdout = Join-Path $dir "service-$($record.Log).out.log"
    $stderr = Join-Path $dir "service-$($record.Log).err.log"
    if ($Action -eq 'Logs') {
        return [pscustomobject]@{
            Stdout = @(Read-ServiceTail $stdout)
            Stderr = @(Read-ServiceTail $stderr)
            Incomplete = [IO.File]::Exists((Join-Path $dir 'incomplete'))
        }
    }
    if ($state -eq 'Exited' -and ([IO.FileInfo]::new((Join-Path $dir 'exit'))).Length -gt 64) {
        throw 'Invalid service exit record.'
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
        Incomplete = [IO.File]::Exists((Join-Path $dir 'incomplete'))
        Stdout = $stdout
        Stderr = $stderr
    }
} finally { $lock.Dispose() }
