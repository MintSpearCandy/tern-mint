#Requires -Version 5.1
# One isolated profile. Only this test's PowerShell executable may use its test worker.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$manager = Join-Path $PSScriptRoot 'Manage-MintService.ps1'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$profileName = 'qa-' + [guid]::NewGuid().ToString('N')
$profileInfo = & $launcher -Profile $profileName -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$root = Join-Path $base "$($profileInfo.Level)-$profileName"
if ($profileInfo.Config -ne $root -or (Test-Path -LiteralPath $root)) { throw 'Expected an unused profile.' }
$current = Join-Path $root 'services/svc-echo/current.json'
$service = Join-Path $root 'service.json'
$options = @{ Service = $service; Profile = $profileName }
$client = [Diagnostics.Process]::GetCurrentProcess()

function Start-TestWorker([string]$Approved = $client.MainModule.FileName) {
    $previous = 'absent'
    if (Test-Path -LiteralPath $current) { $previous = (Get-FileHash -LiteralPath $current).Hash.ToLowerInvariant() }
    $hash = (Get-FileHash -LiteralPath $service).Hash.ToLowerInvariant()
    $null = & $manager @options -Action Start -ExpectedRecordSha256 $previous -ExpectedSha256 $hash -ManualInputClient $Approved
    $record = [IO.File]::ReadAllText($current) | ConvertFrom-Json
    if (!$record.Manual) { throw 'Input unavailable.' }
    return $record
}

function Invoke-TestFrame($Record, [long] $Sequence, [byte[]] $Payload, [int] $Expected, [switch] $Eof, [switch] $Stale) {
    $dir = [IO.Pipes.PipeDirection]::InOut
    $pipe = [IO.Pipes.NamedPipeClientStream]::new('.', "tern-mint-stdin-$($Record.Run)", $dir)
    try {
        $pipe.Connect(2000)
        $writer = [IO.BinaryWriter]::new($pipe)
        $writer.Write([Text.Encoding]::ASCII.GetBytes("TSI1$($Record.Run)"))
        $writer.Write([int]$Record.Worker)
        $writer.Write([long]$Record.WorkerTime)
        $writer.Write([int]$Record.ProcessId)
        $writer.Write([long]($Record.ProcessTime + [int]$Stale.IsPresent))
        $writer.Write([int]$PID)
        $writer.Write([long]$client.StartTime.ToUniversalTime().Ticks)
        $writer.Write($Sequence)
        if ($Eof) { $writer.Write([int]-1) }
        else { $writer.Write([int]$Payload.Length); $writer.Write($Payload) }
        $writer.Flush()
        $reader = [IO.BinaryReader]::new($pipe)
        $status = $reader.ReadByte()
        $count = $reader.ReadInt32()
        if ($status -ne $Expected) { throw "Unexpected acknowledgement $status, count $count" }
        return $count
    } finally { $pipe.Dispose() }
}

function Wait-TestExit {
    $limit = [DateTime]::UtcNow.AddSeconds(10)
    do {
        Start-Sleep -Milliseconds 200
        $state = & $manager @options -Action Status
    } until ($state.State -eq 'Exited' -or [DateTime]::UtcNow -gt $limit)
    if ($state.ExitCode -ne 7) { throw 'Expected exit code 7 after EOF.' }
    return $state
}

try {
    $null = New-Item -ItemType Directory -Path $root
    $program = Join-Path $root 'test.ps1'
    Set-Content -LiteralPath $program -Encoding Ascii -Value @'
$stream = [Console]::OpenStandardInput()
$sha = [Security.Cryptography.SHA256]::Create()
[Console]::Error.Write('waiting')
[Console]::Write([BitConverter]::ToString($sha.ComputeHash($stream)))
exit 7
'@
    $spec = @{
        name = 'echo'; program = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
        args = @('-NoProfile', '-NonInteractive', '-File', $program); cwd = $root; log = 'demo'
    }
    $spec | ConvertTo-Json | Set-Content -LiteralPath $service -Encoding UTF8
    $denied = Start-TestWorker (Join-Path ([Environment]::SystemDirectory) 'cmd.exe')
    $refused = $false
    try { $null = Invoke-TestFrame $denied 0 ([byte[]](0,1)) 0 }
    catch { $refused = $true }
    $actual = Join-Path $root "services/svc-echo/$($denied.Run)/input-state"
    if (!$refused -or [IO.File]::ReadAllText($actual) -ne 'ready 0 0') { throw 'Another program wrote stdin.' }
    $null = & $manager @options -Action Stop
    $first = Start-TestWorker
    # Closing a partial frame must not commit any bytes, sequence or EOF.
    $partial = [IO.Pipes.NamedPipeClientStream]::new('.', "tern-mint-stdin-$($first.Run)", 'InOut')
    try { $partial.Connect(2000); $partial.WriteByte(1) } finally { $partial.Dispose() }
    $text = [Text.Encoding]::UTF8.GetBytes(([string][char]0x4e2d) + [char]10)
    $binary = [byte[]]::new(65536)
    [Random]::new(42).NextBytes($binary)
    if ((Invoke-TestFrame $first 0 ([byte[]]::new(0)) 1) -ne 0) { throw 'Empty frame sent EOF.' }
    if ((Invoke-TestFrame $first 0 $text 1 -Stale) -ne 0) { throw 'Stale PID accepted.' }
    if ((Invoke-TestFrame $first 0 $text 0) -ne $text.Length) { throw 'Short UTF-8 write.' }
    if ((Invoke-TestFrame $first 0 $text 1) -ne 0) { throw 'Stale sequence accepted.' }
    if ((Invoke-TestFrame $first 1 $binary 0) -ne $binary.Length) { throw 'Short binary write.' }
    $null = Invoke-TestFrame $first 2 @() 0 -Eof
    $state = Wait-TestExit
    $sha = [Security.Cryptography.SHA256]::Create()
    $expected = [BitConverter]::ToString($sha.ComputeHash([byte[]]($text + $binary)))
    if ([IO.File]::ReadAllText($state.Stdout) -ne $expected -or [IO.File]::ReadAllText($state.Stderr) -ne 'waiting') {
        throw 'Unexpected data after reconnect.'
    }
    $null = & $manager @options -Action Restart
    $state = Wait-TestExit
    if ([IO.File]::ReadAllText($state.Stdout) -ne [BitConverter]::ToString($sha.ComputeHash([byte[]]::new(0)))) {
        throw 'A restart inherited input.'
    }
    $reader = [IO.File]::ReadAllText($program)
    $hold = '[Console]::Write("idle"); while (!(Test-Path -LiteralPath ".\release")) { Start-Sleep -Milliseconds 100 }'
    [IO.File]::WriteAllText($program, $hold + [Environment]::NewLine + $reader)
    $slow = Start-TestWorker
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $prefix = Invoke-TestFrame $slow 0 $binary 2
    if ($prefix -le 0 -or $prefix -ge $binary.Length -or $timer.Elapsed.TotalSeconds -gt 5) {
        throw "Unexpected backpressure result $prefix"
    }
    $state = & $manager @options -Action Status
    if ($state.State -ne 'Running' -or (& $manager @options -Action Logs).Stdout[0] -ne 'idle') {
        throw 'Backpressure blocked logging.'
    }
    $actual = Join-Path $root "services/svc-echo/$($slow.Run)/input-state"
    if ([IO.File]::ReadAllText($actual) -ne "partial 1 $prefix") { throw 'Wrong partial result.' }
    [IO.File]::WriteAllText((Join-Path $root 'release'), '')
    if ((Invoke-TestFrame $slow 1 $text 0) -ne $text.Length) { throw 'Could not resume manually.' }
    $null = Invoke-TestFrame $slow 2 @() 0 -Eof
    $state = Wait-TestExit
    $sent = [byte[]]($binary[0..($prefix-1)] + $text)
    $expected = 'idle' + [BitConverter]::ToString($sha.ComputeHash($sent))
    if ([IO.File]::ReadAllText($state.Stdout) -ne $expected) { throw 'Unexpected tail or replay.' }
    Set-Content -LiteralPath $program -Encoding Ascii -Value 'Start-Sleep -Seconds 30'
    $blocked = Start-TestWorker
    $null = Invoke-TestFrame $blocked 0 $binary 2
    $state = & $manager @options -Action Stop
    if ($state.State -ne 'Stopped') { throw 'Stop failed under backpressure.' }
    "PASS rejected foreign client, truncated frame, UTF-8, binary, stale process and sequence, EOF, exit 7, cold stdin, $prefix-byte prefix, no replay and stop"
} finally {
    if (Test-Path -LiteralPath $current) { $null = & $manager @options -Action Stop }
    if ((Test-Path -LiteralPath $root) -and
        (Resolve-Path -LiteralPath $root).ProviderPath -eq $root -and
        !((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
