#Requires -Version 5.1
<#
.SYNOPSIS
Read a Windows COM port or TCP endpoint for a finite time. Send only with -Send.
.EXAMPLE
./tools/mint/Invoke-MintDevice.ps1 -SerialPort COM7 -BaudRate 115200 -ReceiveMs 5000 -Describe
.EXAMPLE
./tools/mint/Invoke-MintDevice.ps1 -TcpAddress 127.0.0.1 -TcpPort 7000 -Send -Hex '41 0D 0A'
.NOTES
See README-MintDevice.md for timing, byte limits and explicit project tasks.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory, ParameterSetName='Serial')]
    [ValidatePattern('\ACOM[1-9][0-9]{0,3}\z')][string] $SerialPort,
    [Parameter(ParameterSetName='Serial')][ValidateRange(50,4000000)][int] $BaudRate = 115200,
    [Parameter(ParameterSetName='Serial')][ValidateRange(5,8)][int] $DataBits = 8,
    [Parameter(ParameterSetName='Serial')][ValidateSet('None','Odd','Even','Mark','Space')][string] $Parity = 'None',
    [Parameter(ParameterSetName='Serial')][ValidateSet('One','Two')][string] $StopBits = 'One',
    [Parameter(ParameterSetName='Serial')][ValidateSet('None','RequestToSend','XOnXOff')][string] $Handshake = 'None',
    [Parameter(Mandatory, ParameterSetName='TCP')][string] $TcpAddress,
    [Parameter(Mandatory, ParameterSetName='TCP')][ValidateRange(1,65535)][int] $TcpPort,
    [switch] $Send,
    [ValidateLength(1,65536)][string] $Ascii,
    [ValidateLength(2,65536)][string] $Hex,
    [ValidateNotNullOrEmpty()][string] $FilePath,
    [ValidateRange(1,100)][int] $Count = 1,
    [ValidateRange(50,60000)][int] $IntervalMs = 1000,
    [ValidateRange(10,60000)][int] $ReceiveMs = 1000,
    [ValidateRange(50,30000)][int] $TimeoutMs = 5000,
    [ValidateNotNullOrEmpty()][string] $RawPath,
    [switch] $Describe
)

$ErrorActionPreference = 'Stop'
$serial = $PSCmdlet.ParameterSetName -eq 'Serial'
$sources = @($PSBoundParameters.Keys | Where-Object { $_ -in 'Ascii','Hex','FilePath' })
if (($Send -and $sources.Count -ne 1) -or (!$Send -and ($sources.Count -or $Count -ne 1))) {
    throw 'Sending requires -Send with exactly one of -Ascii, -Hex or -FilePath.'
}
if (($Count - 1) * $IntervalMs + $ReceiveMs -gt 120000) {
    throw 'The requested schedule exceeds two minutes.'
}

function Resolve-DeviceFile([string] $Path) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($full -notmatch '\A[A-Za-z]:\\' -or $full.Substring(2).Contains(':') -or
        [IO.Path]::GetFileName($full) -match '\A(CON|PRN|AUX|NUL|COM[0-9]|LPT[0-9]) *(?:\.|\z)' -or
        [IO.DriveInfo]::new($full.Substring(0,3)).DriveType -eq [IO.DriveType]::Network) {
        throw 'Use a local drive path for device files.'
    }
    return $full
}

[byte[]] $payload = @()
if ($sources -contains 'Ascii') {
    if ($Ascii -match '[^\x00-\x7f]') { throw 'Non-ASCII text. Use -Hex or -FilePath for other bytes.' }
    $payload = [Text.Encoding]::ASCII.GetBytes($Ascii)
} elseif ($sources -contains 'Hex') {
    $digits = $Hex -replace '[ \t\r\n]', ''
    if (!$digits.Length -or $Hex -cnotmatch '\A[ \t\r\n]*(?:[0-9A-Fa-f]{2}[ \t\r\n]*)+\z') {
        throw 'Expected pairs of hexadecimal digits.'
    }
    $payload = [byte[]]::new($digits.Length / 2)
    for ($i = 0; $i -lt $payload.Length; $i++) {
        $payload[$i] = [Convert]::ToByte($digits.Substring(2 * $i, 2), 16)
    }
} elseif ($sources -contains 'FilePath') {
    $file = [IO.File]::OpenRead((Resolve-DeviceFile $FilePath))
    try {
        if (!$file.Length -or $file.Length * $Count -gt 1MB) { throw 'Expected 1 byte to 1 MiB total.' }
        $payload = [IO.BinaryReader]::new($file).ReadBytes([int]$file.Length)
        if ($payload.Length -ne $file.Length) { throw 'Incomplete input file.' }
    } finally { $file.Dispose() }
}
if ($payload.Length * $Count -gt 1MB) { throw 'Total send limit is 1 MiB.' }
if ($RawPath) { $RawPath = Resolve-DeviceFile $RawPath }

$port = $null
$tcp = $null
$capture = $null
$complete = $false
try {
    if ($serial) {
        $port = [IO.Ports.SerialPort]::new($SerialPort.ToUpperInvariant(), $BaudRate, $Parity, $DataBits, $StopBits)
        $port.Handshake = $Handshake
        $port.ReadTimeout = $TimeoutMs
        $port.WriteTimeout = $TimeoutMs
        $endpoint = "$($port.PortName) $($port.BaudRate) $($port.DataBits) $($port.Parity) $($port.StopBits)"
    } else {
        # Pin one numeric address. No DNS retries or fallback to another host.
        $address = [Net.IPAddress]::Parse($TcpAddress)
        $endpoint = [Net.IPEndPoint]::new($address, $TcpPort).ToString()
    }
    $repeats = if ($Send) { $Count } else { 0 }
    if ($Describe) {
        return [pscustomobject]@{
            Transport = $PSCmdlet.ParameterSetName
            Endpoint = $endpoint
            Handshake = $(if ($serial) { $port.Handshake.ToString() })
            TotalSendBytes = $payload.Length * $repeats
            Count = $repeats
            IntervalMs = $IntervalMs
            ReceiveMs = $ReceiveMs
            TimeoutMs = $TimeoutMs
            RawPath = $RawPath
        }
    }
    if ($RawPath) {
        $capture = [IO.File]::Open($RawPath, [IO.FileMode]::CreateNew, [IO.FileAccess]::Write, [IO.FileShare]::None)
    }
    if ($serial) {
        $port.Open()
        $channel = $port
    } else {
        $tcp = [Net.Sockets.TcpClient]::new($address.AddressFamily)
        if (!$tcp.ConnectAsync($address, $TcpPort).Wait($TimeoutMs)) { throw 'TCP connection timed out.' }
        $channel = $tcp.GetStream()
        $channel.ReadTimeout = $TimeoutMs
        $channel.WriteTimeout = $TimeoutMs
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $buffer = [byte[]]::new(256)
    $next = 0
    $stop = $ReceiveMs
    $sent = $offset = $received = $chunks = 0
    $reason = 'receive window ended'
    Write-Output "$([DateTime]::UtcNow.ToString('o')) OPEN $endpoint"
    while ($true) {
        $now = $clock.ElapsedMilliseconds
        if ($sent -eq $repeats -and $now -ge $stop) { break }
        if ($now -ge 150000) { throw 'Device run exceeded 150 seconds.' }
        $ready = if ($serial) { $port.BytesToRead -gt 0 }
                 else { $tcp.Client.Poll(0, [Net.Sockets.SelectMode]::SelectRead) }
        if ($ready) {
            $n = $channel.Read($buffer, 0, $buffer.Length)
            if (!$n) {
                if ($sent -lt $repeats) { throw 'Peer closed before all writes completed.' }
                $reason = 'peer closed'
                break
            }
            $stamp = [DateTime]::UtcNow.ToString('o')
            $received += $n
            $chunks++
            if ($received -gt 1MB -or $chunks -gt 4096) { throw 'Receive limit reached. Capture truncated.' }
            if ($capture) { $capture.Write($buffer, 0, $n) }
            $view = [Text.Encoding]::ASCII.GetString($buffer, 0, $n) -replace '[^\x20-\x7e]', '.'
            $bytes = [BitConverter]::ToString($buffer, 0, $n).Replace('-', ' ')
            Write-Output "$stamp RX $n HEX $bytes ASCII $view"
        }
        if ($sent -lt $repeats -and $now -ge $next) {
            # Alternate bounded writes with reads. A delayed cycle never causes catch-up writes.
            if ($offset -lt $payload.Length) {
                $size = [Math]::Min(256, $payload.Length - $offset)
                $channel.Write($payload, $offset, $size)
                $offset += $size
                $drainDeadline = $clock.ElapsedMilliseconds + $TimeoutMs
            }
            if ($offset -eq $payload.Length) {
                if ($serial -and $port.BytesToWrite -gt 0) {
                    if ($clock.ElapsedMilliseconds -ge $drainDeadline) { throw 'Serial drain timed out.' }
                    if (!$ready) { Start-Sleep -Milliseconds 5 }
                    continue
                }
                $sent++
                $offset = 0
                $next = $clock.ElapsedMilliseconds + $IntervalMs
                $stop = $clock.ElapsedMilliseconds + $ReceiveMs
                Write-Output "$([DateTime]::UtcNow.ToString('o')) TX $($payload.Length) bytes ($sent/$repeats)"
            }
        } elseif (!$ready) { Start-Sleep -Milliseconds 5 }
    }
    $complete = $true
    Write-Output "$([DateTime]::UtcNow.ToString('o')) END $reason, sent $sent times, received $received bytes"
} finally {
    try {
        if ($tcp) { $tcp.Dispose() }
        if ($port) {
            try {
                if (!$complete -and $Send -and $port.IsOpen) { $port.DiscardOutBuffer() }
            } finally { $port.Dispose() }
        }
    } finally {
        if ($capture) { $capture.Dispose() }
    }
}
