#Requires -Version 5.1
# TCP binds only to IPv4 loopback. SerialPort is configured but never opened.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
$device = Join-Path $PSScriptRoot 'Invoke-MintDevice.ps1'
$id = [guid]::NewGuid().ToString('N')
$raw = Join-Path ([IO.Path]::GetTempPath()) "mint $id.rx"
$source = Join-Path ([IO.Path]::GetTempPath()) "mint $id.bin"

function Test-Loopback([hashtable] $Options, [byte[]] $Expected, [int] $Writes) {
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    $client = [PowerShell]::Create()
    $peer = $null
    try {
        $listener.Start()
        $accept = $listener.AcceptTcpClientAsync()
        $options.TcpAddress = '127.0.0.1'
        $options.TcpPort = $listener.LocalEndpoint.Port
        $options.ReceiveMs = 400
        $null = $client.AddCommand($device).AddParameters($options)
        $work = $client.BeginInvoke()
        if (!$accept.Wait(10000)) { throw "No device connection. $($client.Streams.Error)" }
        $peer = $accept.Result
        $wire = $peer.GetStream()
        $wire.ReadTimeout = 3000
        $wire.WriteTimeout = 3000
        # A terminal query, a NUL and a high byte must stay inert.
        [byte[]] $reply = 27,91,54,110,0,255
        $wire.Write($reply, 0, $reply.Length)
        if (!$work.AsyncWaitHandle.WaitOne(10000)) { throw 'Device client failed to finish.' }
        $lines = $client.EndInvoke($work)
        if ($client.HadErrors) { throw "Device run failed. $($client.Streams.Error)" }
        if (!($lines -match '^\d{4}-.+Z RX \d+ HEX ') -or ($lines -join '') -match '\x1b' -or
            !($lines -match 'END receive window ended, .*received 6 bytes')) {
            throw "Missing timestamped, terminal-safe receive output. $lines"
        }
        $times = @($lines | Where-Object { $_ -match 'Z TX ' } |
            ForEach-Object { [DateTimeOffset]::Parse(($_ -split ' ')[0]) })
        if ($times.Count -ne $Writes) { throw 'Unexpected write count.' }
        for ($i = 1; $i -lt $times.Count; $i++) {
            if (($times[$i] - $times[$i - 1]).TotalMilliseconds -lt 85) { throw 'Writes too close together.' }
        }
        foreach ($byte in $Expected) {
            if ($wire.ReadByte() -ne $byte) { throw 'Unexpected wire bytes.' }
        }
        if ($wire.ReadByte() -ne -1) { throw 'Unexpected extra bytes or missing EOF.' }
        if ($options.ContainsKey('RawPath') -and
            [BitConverter]::ToString([IO.File]::ReadAllBytes($raw)) -ne [BitConverter]::ToString($reply)) {
            throw 'Raw capture changed the reply.'
        }
    } finally {
        if ($peer) { $peer.Dispose() }
        $listener.Stop()
        $client.Dispose()
    }
}

$plan = & $device -SerialPort COM9999 -BaudRate 9600 -DataBits 7 -Parity Even -StopBits Two -Handshake RequestToSend -Describe
if ($plan.Handshake -ne 'RequestToSend' -or $plan.Endpoint -ne 'COM9999 9600 7 Even Two' -or $plan.TotalSendBytes -ne 0) {
    throw 'Unexpected serial configuration.'
}
foreach ($invalid in @(
    @{ SerialPort = 'COM0' },
    @{ SerialPort = 'COM9999'; Handshake = 'unknown' },
    @{ SerialPort = 'COM9999'; BaudRate = 0 },
    @{ SerialPort = 'COM9999'; Hex = 'AA' },
    @{ SerialPort = 'COM9999'; Send = $true; Hex = '0G' },
    @{ SerialPort = 'COM9999'; Send = $true; Hex = '0' },
    @{ SerialPort = 'COM9999'; Send = $true; Hex = '0 1' },
    @{ SerialPort = 'COM9999'; RawPath = 'COM1' },
    @{ SerialPort = 'COM9999'; Send = $true; Ascii = [string][char]233 },
    @{ SerialPort = 'COM9999'; Send = $true; Ascii = 'x'; Hex = '00' },
    @{ SerialPort = 'COM9999'; Send = $true; Ascii = 'x'; Count = 101 },
    @{ SerialPort = 'COM9999'; Send = $true; Ascii = 'x'; Count = 10; IntervalMs = 60000 },
    @{ SerialPort = 'COM9999'; Send = $true; Ascii = 'x' * 65536; Count = 20 }
)) {
    $failed = $false
    try { $null = & $device @invalid -Describe } catch { $failed = $true }
    if (!$failed) { throw 'Expected invalid device request to fail.' }
}

if ([IO.File]::Exists($source) -or [IO.File]::Exists($raw)) { throw 'Expected unused test files.' }
try {
    Test-Loopback @{ RawPath = $raw } @() 0
    Test-Loopback @{ Send = $true; Ascii = 'go'; Count = 3; IntervalMs = 100 } ([byte[]](103,111) * 3) 3
    Test-Loopback @{ Send = $true; Hex = '00 0D0a FF' } @(0,13,10,255) 1
    [byte[]] $binary = (0..255) * 3
    [IO.File]::WriteAllBytes($source, $binary)
    Test-Loopback @{ Send = $true; FilePath = $source } $binary 1
    Write-Output "PASS: serial preview, invalid requests, read-only TCP, scheduled ASCII, HEX, binary and raw capture (PowerShell $($PSVersionTable.PSVersion))"
} finally {
    [IO.File]::Delete($source)
    [IO.File]::Delete($raw)
}
