#Requires -Version 5.1
# Offline only. No visible windows and no calls to Connect.
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
if ($PSEdition -ne 'Desktop' -or [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    $shell = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell/v1.0/powershell.exe'
    & $shell -NoProfile -NonInteractive -STA -File $PSCommandPath
    if ($LASTEXITCODE) { throw 'Windows PowerShell RDP test failed.' }
    return
}
$script = Join-Path $PSScriptRoot 'Start-MintRdp.ps1'
$expected = Join-Path ([Environment]::SystemDirectory) 'mstscax.dll'
foreach ($bad in @(
    @{ Server = 'name@lab.invalid' },
    @{ Server = 'lab.invalid:3389' },
    @{ Server = 'lab..invalid' },
    @{ Server = '127.1' },
    @{ Server = '0x7f000001' },
    @{ Server = 'lab.invalid'; Panel = $true },
    @{ Server = 'lab.invalid'; Port = 65536 }
)) {
    $failed = $false
    try { $null = & $script @bad -Probe } catch { $failed = $true }
    if (!$failed) { throw 'An invalid target was accepted.' }
}

# Repeat in one apartment to catch stale controls, duplicate type loads and leaked windows.
Add-Type -AssemblyName System.Windows.Forms
$before = [Windows.Forms.Application]::OpenForms.Count
foreach ($number in 1..4) {
    $server = "host-$number.invalid"
    $port = 3388 + $number
    $result = & $script -Server $server -Port $port -Probe
    if (!$result.Created -or !$result.Resized -or !$result.Disposed -or !$result.PreviewLocked -or $result.Visible -or
        $result.Connected -ne 0 -or $result.Redirecting -or $result.Server -ne $server -or
        $result.Port -ne $port -or $result.Control -ne $expected -or !$result.Version -or
        [Windows.Forms.Application]::OpenForms.Count -ne $before) {
        throw "Offline RDP lifecycle failed. $($result | ConvertTo-Json -Compress)"
    }
}
Write-Output "PASS: four hidden RDP control lifecycles, disconnected, $($result.Control) $($result.Version)"
