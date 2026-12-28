#Requires -Version 5.1
# Start and stop only this test's service tree in an unused profile.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$manager = Join-Path $PSScriptRoot 'Manage-MintService.ps1'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$run = [guid]::NewGuid().ToString('N')
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$profiles = @()
foreach ($suffix in 'a', 'b') {
    $name = "qa-$run-$suffix"
    $info = & $launcher -Profile $name -Describe
    if ($info.Config -ne (Join-Path $base "$($info.Level)-$name") -or (Test-Path -LiteralPath $info.Config)) {
        throw 'Expected an unused temporary profile.'
    }
    $profiles += $info
}
$root = $profiles[0].Config
$cwd = Join-Path $root ('test ' + [char]0x4e2d)
$service = Join-Path $root 'service.json'
$options = @{ Service = $service; Profile = $profiles[0].Profile }
$recovery = @{ Name = 'demo'; Profile = $profiles[0].Profile }
$routing = 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY', 'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE'
$parentEnvironment = @{}
foreach ($key in ($routing + @('TERN_CONFIG_DIR', 'TERN_DAEMON_SOCKET'))) {
    $parentEnvironment[$key] = [Environment]::GetEnvironmentVariable($key)
}
$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)

function Assert-Refused([scriptblock] $Action, [string] $Pattern) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -match $Pattern) { return }
        throw
    }
    throw "Expected rejection matching $Pattern"
}
function Wait-Listener {
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        $status = & $manager @options -Action Status
        if ($status.State -ne 'Running') { throw "Unexpected state $($status.State). $(& $manager @options -Action Logs | ConvertTo-Json)" }
        if ($status.PortState -eq 'Listening') { return $status }
        Start-Sleep -Milliseconds 250
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "Listener timed out. $(& $manager @options -Action Logs | ConvertTo-Json)"
}

try {
    $null = New-Item -ItemType Directory -Path $cwd
    $program = Join-Path $cwd 'test listener.ps1'
    Set-Content -LiteralPath $program -Encoding Ascii -Value @'
param([int]$Port, [string]$Message)
$ErrorActionPreference = 'Stop'
[Console]::WriteLine($Message)
[Console]::Error.WriteLine('test stderr')
$routes = @(Get-ChildItem Env:TERN_* -Name | Where-Object {
    $_ -in 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY', 'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE'
})
@{ Config = $env:TERN_CONFIG_DIR; Socket = $env:TERN_DAEMON_SOCKET; Inherited = $routes } |
    ConvertTo-Json | Set-Content -LiteralPath routing.json -Encoding UTF8
$child = Start-Process -FilePath (Join-Path $PSHOME 'powershell.exe') -ArgumentList '-NoProfile -Command "Start-Sleep -Seconds 120"' -WindowStyle Hidden -PassThru
[IO.File]::WriteAllText((Join-Path $PWD.ProviderPath 'child'), [string]$child.Id)
$server = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
$server.Start()
[Console]::WriteLine('ready')
Start-Sleep -Seconds 120
'@
    $listener.Start()
    $port = $listener.LocalEndpoint.Port
    $spec = @{
        name = 'demo'
        program = 'powershell.exe'
        cwd = Split-Path -Leaf $cwd
        args = @('-NoProfile', '-NonInteractive', '-File', $program, [string]$port, 'a b & c')
        log = 'demo'
        port = $port
    }
    $spec | ConvertTo-Json | Set-Content -LiteralPath $service -Encoding UTF8
    Assert-Refused { & $manager @options -ExpectedSha256 ('0' * 64) -Action Start } 'Definition changed'
    Assert-Refused { & $manager @options -ExpectedSha256 (Get-FileHash -LiteralPath $service).Hash -Action Start } 'occupied'
    $listener.Stop()
    # The manager must be able to exit while the service keeps running.
    $shell = if ($PSEdition -eq 'Desktop') { 'powershell.exe' } else { 'pwsh.exe' }
    $start = [Diagnostics.ProcessStartInfo]::new((Join-Path $PSHOME $shell))
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.WindowStyle = [Diagnostics.ProcessWindowStyle]::Hidden
    $start.RedirectStandardOutput = $true
    $start.Arguments = "-NoProfile -NonInteractive -File ""$manager"" -Service ""$service"" -Profile $($options.Profile) -Action Start"
    foreach ($key in $parentEnvironment.Keys) { $start.EnvironmentVariables[$key] = 'wrong-profile' }
    $caller = [Diagnostics.Process]::Start($start)
    try {
        $null = $caller.StandardOutput.ReadToEndAsync()
        if (!$caller.WaitForExit(45000) -or $caller.ExitCode) { throw 'Starting from another PowerShell process failed.' }
    } finally { $caller.Dispose() }
    $first = & $manager @options -Action Status
    $ready = Wait-Listener
    if ($first.ProcessId -ne $ready.ProcessId -or $ready.Cwd -ne $cwd -or $ready.Port -ne $port) {
        throw 'Incorrect process or listener status.'
    }
    $observed = [IO.File]::ReadAllText((Join-Path $cwd 'routing.json')) | ConvertFrom-Json
    if ($observed.Config -ne $root -or $observed.Socket -ne $profiles[0].Socket -or $observed.Inherited.Count) {
        throw 'Service received the wrong profile or inherited parent pane routing.'
    }
    $descendant = [Diagnostics.Process]::GetProcessById([int][IO.File]::ReadAllText((Join-Path $cwd 'child')))
    $logs = & $manager @options -Action Logs
    if ($logs.Stdout -notcontains 'a b & c' -or $logs.Stderr -notcontains 'test stderr') {
        throw "Incorrect stream data. $($logs | ConvertTo-Json)"
    }
    Assert-Refused { & $manager @options -Action Start } 'already running'
    $copy = Join-Path $root 'duplicate.json'
    Copy-Item -LiteralPath $service -Destination $copy
    Assert-Refused { & $manager -Service $copy -Profile $options.Profile -Action Stop } 'another file'
    $other = & $manager -Service $service -Profile $profiles[1].Profile -Action Stop
    if ($other.State -ne 'Stopped' -or $other.PortState -ne 'Occupied') { throw 'Profile isolation failed.' }
    Assert-Refused { & $manager -Name demo -Profile $profiles[1].Profile -Action Stop } 'No recorded'
    Assert-Refused { & $manager @recovery -Action Start } 'require -Service'
    Assert-Refused { & $manager @recovery -Action Restart } 'require -Service'
    Assert-Refused { & $manager -Name '../demo' -Profile $options.Profile -Action Stop } 'Invalid service name'
    $current = Join-Path $root 'services/svc-demo/current.json'
    $reviewed = (Get-FileHash -LiteralPath $current).Hash
    Assert-Refused { & $manager @recovery -Action Stop -ExpectedRecordSha256 'absent' } 'instance changed'
    Assert-Refused { & $manager @options -Action Restart -ExpectedRecordSha256 ('0'*64) } 'Definition changed'
    $original = [IO.File]::ReadAllText($current)
    try {
        $fake = $original | ConvertFrom-Json
        $fake.ProcessTime++
        [IO.File]::WriteAllText($current, ($fake | ConvertTo-Json))
        Assert-Refused { & $manager @options -Action Stop } 'Stale'
        Assert-Refused { & $manager @recovery -Action Stop } 'Stale'
        $fake = $original | ConvertFrom-Json
        $fake.WorkerTime++
        [IO.File]::WriteAllText($current, ($fake | ConvertTo-Json))
        Assert-Refused { & $manager @options -Action Restart } 'Stale'
    } finally { [IO.File]::WriteAllText($current, $original) }
    $started = Join-Path (Split-Path -Parent $ready.Stdout) 'started.json'
    $originalStart = [IO.File]::ReadAllText($started)
    try {
        $fake = $originalStart | ConvertFrom-Json
        $fake.ProcessTime++
        [IO.File]::WriteAllText($started, ($fake | ConvertTo-Json))
        Assert-Refused { & $manager @recovery -Action Stop } 'Stale'
    } finally { [IO.File]::WriteAllText($started, $originalStart) }
    if ((Wait-Listener).ProcessId -ne $first.ProcessId) { throw 'Rejected stop changed the running service.' }
    $falseExit = Join-Path (Split-Path -Parent $ready.Stdout) 'exit'
    try {
        [IO.File]::WriteAllText($falseExit, '0')
        Assert-Refused { & $manager @options -Action Restart } 'Stale'
    } finally { [IO.File]::Delete($falseExit) }
    $next = & $manager @options -Action Restart -ExpectedRecordSha256 $reviewed
    Assert-Refused { & $manager @recovery -Action Stop -ExpectedRecordSha256 $reviewed } 'Definition changed'
    $ready = Wait-Listener
    if ($next.ProcessId -eq $first.ProcessId -or $ready.Stdout -eq $first.Stdout -or
        !$descendant.WaitForExit(5000)) { throw 'Restart did not replace the service tree.' }
    $descendant.Dispose()
    $descendant = [Diagnostics.Process]::GetProcessById([int][IO.File]::ReadAllText((Join-Path $cwd 'child')))
    foreach ($key in $parentEnvironment.Keys) {
        if ([Environment]::GetEnvironmentVariable($key) -cne $parentEnvironment[$key]) { throw "Parent changed $key." }
    }
    [IO.File]::WriteAllText($service, '{')
    if ((& $manager @recovery -Action Status).ProcessId -ne $next.ProcessId) { throw 'Lost service after invalid edit.' }
    [IO.File]::Delete($service)
    if ((& $manager @recovery -Action Logs).Stdout -notcontains 'ready') { throw 'Missing output after removal.' }
    $stopped = & $manager @recovery -Action Stop
    if ($stopped.State -ne 'Stopped' -or $stopped.PortState -ne 'Free' -or !$descendant.WaitForExit(5000)) {
        throw 'Recovery stop left a listener or descendant.'
    }
    $descendant.Dispose()
    if ((& $manager @recovery -Action Logs -Tail 1).Stdout -notcontains 'ready') { throw 'Missing retained output.' }
    # A missing completion marker is not a clean stop. Simulate a worker
    # disappearing only after this test's job and descendants have exited.
    $stopPath = Join-Path (Split-Path -Parent $stopped.Stdout) 'stop'
    [IO.File]::Delete($stopPath)
    if ((& $manager @recovery -Action Status).State -ne 'Interrupted') { throw 'Lost interruption status.' }

    # No newlines, back-to-back large writes on different pipes. The first
    # byte of the final UTF-8 scalar belongs to the previous segment.
    Set-Content -LiteralPath $program -Encoding Ascii -Value @'
$ErrorActionPreference = 'Stop'
if ([Console]::In.Read() -ne -1) { exit 9 }
foreach ($stream in [Console]::OpenStandardError(), [Console]::OpenStandardOutput()) {
    $buf = [Text.Encoding]::ASCII.GetBytes('x' * 65536)
    for ($i = 0; $i -lt 47; $i++) { $stream.Write($buf, 0, $buf.Length) }
    $stream.Write($buf, 0, $buf.Length-2)
    $tail = [Text.Encoding]::UTF8.GetBytes(([char]10).ToString() + [char]0x4e2d + '-last')
    $stream.Write($tail, 0, $tail.Length)
    $stream.Flush()
}
Start-Sleep -Seconds 90
'@
    $spec.Remove('port')
    $spec | ConvertTo-Json | Set-Content -LiteralPath $service -Encoding UTF8
    $large = & $manager @options -Action Start
    $deadline = [datetime]::UtcNow.AddSeconds(25)
    $final = ([char]0x4e2d).ToString() + '-last'
    do {
        Start-Sleep -Milliseconds 150
        $logs = & $manager @options -Action Logs -Tail 1
        if ([datetime]::UtcNow -gt $deadline) { throw 'Live partial lines did not arrive.' }
    } until ($logs.Stdout -contains $final -and $logs.Stderr -contains $final)
    foreach ($file in $large.Stdout, $large.Stderr) {
        if ((Get-Item -LiteralPath $file).Length -ne 7 -or
            (Get-Item -LiteralPath "$file.1").Length -ne 1MB -or
            (Test-Path -LiteralPath "$file.2")) { throw 'Incorrect rotation boundary.' }
    }
    $logs = & $manager @options -Action Logs -Tail 2
    if ($logs.Stdout.Count -ne 2 -or $logs.Stdout[0].Length -gt 65536) { throw 'Unbounded tail.' }
    if ((& $manager @options -Action Stop).State -ne 'Stopped') { throw 'Failed to stop noisy service.' }

    # Hold just this job's log without delete sharing. The writer must
    # fail visibly rather than growing past its bound or hanging the job.
    Set-Content -LiteralPath $program -Encoding Ascii -Value @'
$until = [datetime]::UtcNow.AddSeconds(60)
while (!(Test-Path -LiteralPath 'rotate')) {
    if ([datetime]::UtcNow -gt $until) { exit 8 }
    Start-Sleep -Milliseconds 100
}
[Console]::Write('x' * 2MB)
Start-Sleep -Seconds 90
'@
    $blocked = & $manager @options -Action Start
    $deadline = [datetime]::UtcNow.AddSeconds(20)
    while (![IO.File]::Exists($blocked.Stdout)) {
        if ([datetime]::UtcNow -gt $deadline) { throw 'Missing service log.' }
        Start-Sleep -Milliseconds 100
    }
    $held = [IO.File]::Open($blocked.Stdout, 'Open', 'Read', 'ReadWrite')
    try {
        [IO.File]::WriteAllText((Join-Path $cwd 'rotate'), '')
        do {
            Start-Sleep -Milliseconds 200
            $failed = & $manager @options -Action Status
        } until ($failed.State -eq 'Failed' -or [datetime]::UtcNow -gt $deadline)
        if ($failed.State -ne 'Failed' -or $held.Length -gt 1MB) { throw 'Log failure went unnoticed.' }
    } finally { $held.Dispose() }

    Set-Content -LiteralPath $program -Encoding Ascii -Value 'exit 7'
    $spec | ConvertTo-Json | Set-Content -LiteralPath $service -Encoding UTF8
    $null = & $manager @options -Action Start
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        Start-Sleep -Milliseconds 300
        $status = & $manager @options -Action Status
    } until ($status.State -eq 'Exited' -or [DateTime]::UtcNow -gt $deadline)
    if ($status.State -ne 'Exited' -or $status.ExitCode -ne 7) { throw 'Lost native process exit code.' }
} finally {
    $listener.Stop()
    if (Test-Path -LiteralPath (Join-Path $root 'services/svc-demo/current.json')) {
        $null = & $manager @recovery -Action Stop
    }
    foreach ($profileInfo in $profiles) {
        $path = $profileInfo.Config
        if ((Test-Path -LiteralPath $path) -and
            (Resolve-Path -LiteralPath $path).ProviderPath -eq (Join-Path $base "$($profileInfo.Level)-$($profileInfo.Profile)") -and
            !((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            Remove-Item -LiteralPath $path -Recurse -Force
        }
    }
}
"PASS: lifecycle, TCP ownership, rotation, blocked writer, live partial lines, interruption, exit status, isolated routing, stale PID, recovery and descendant cleanup (PowerShell $($PSVersionTable.PSVersion))"
