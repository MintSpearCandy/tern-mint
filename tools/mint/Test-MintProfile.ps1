#Requires -Version 7.2
# Exercise real Windows session daemons, never the user's default profile.
[CmdletBinding()]
param([string] $Executable = (Join-Path $PSScriptRoot '../../target/debug/tern.exe'))

$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$beforeConfig = $env:TERN_CONFIG_DIR
$beforeSocket = $env:TERN_DAEMON_SOCKET
$run = [guid]::NewGuid().ToString('N')
$profiles = @()
$processes = @()
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'

function Invoke-MintCli([int] $Index, [string[]] $Command) {
    & $launcher -Executable $Executable -Profile $profiles[$Index].Profile -TernArgs $Command -Capture
}

function Get-MintSessions([int] $Index) {
    $listing = Invoke-MintCli $Index @('ls', '--json') | ConvertFrom-Json
    if ($null -eq $listing.sessions) { throw 'Missing session list.' }
    foreach ($session in $listing.sessions) { $session.name }
}

try {
    foreach ($suffix in 'a', 'b') {
        $name = "qa-$run-$suffix"
        $desc = & $launcher -Profile $name -Describe
        if ((Test-Path -LiteralPath $desc.Config) -or
            $desc.Config -ne (Join-Path $base "$($desc.Level)-$name") -or
            $desc.Socket -notlike "\\.\pipe\ternmint-*-$name") {
            throw 'Expected unused, isolated test paths.'
        }
        $profiles += $desc
        $child = & $launcher -Executable $Executable -Profile $name -TernArgs @('daemon') -PassThru
        $processes += $child
        $index = $profiles.Count - 1
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ($true) {
            if ($child.HasExited) { throw "Daemon exited with $($child.ExitCode)." }
            try {
                $sessions = @(Get-MintSessions $index)
                break
            } catch {
                if ([DateTime]::UtcNow -ge $deadline) { throw }
                Start-Sleep -Milliseconds 200
            }
        }
        if ($sessions.Count) { throw 'New profile inherited sessions.' }
        $null = Invoke-MintCli $index @('new', 'session', "only-$suffix", '--keep-open',
            '--', 'cmd.exe', '/d', '/c', 'echo ready')
    }

    if ((@(Get-MintSessions 0) -join ',') -ne 'only-a' -or
        (@(Get-MintSessions 1) -join ',') -ne 'only-b') {
        throw 'A session appeared in the wrong profile.'
    }
    $null = Invoke-MintCli 0 @('daemon', 'stop')
    if (-not $processes[0].WaitForExit(10000) -or
        (@(Get-MintSessions 1) -join ',') -ne 'only-b') {
        throw 'Stopping the first daemon affected the second.'
    }
    if ($env:TERN_CONFIG_DIR -ne $beforeConfig -or $env:TERN_DAEMON_SOCKET -ne $beforeSocket) {
        throw 'Parent environment changed.'
    }
    foreach ($desc in $profiles) {
        $file = [IO.Path]::GetFileName($desc.Socket) + '.state'
        if (-not (Test-Path -LiteralPath (Join-Path $desc.Config $file))) {
            throw 'No state file in the expected profile.'
        }
    }
    Write-Output "PASS: two isolated profiles, sessions and state files ($($profiles[0].Level))"
} finally {
    for ($i = 0; $i -lt $processes.Count; $i++) {
        $process = $processes[$i]
        if (-not $process.HasExited) {
            try { $null = Invoke-MintCli $i @('daemon', 'stop') }
            catch { Write-Warning 'Test daemon did not accept the stop command.' }
            if (-not $process.WaitForExit(10000)) {
                $process.Kill()
                $process.WaitForExit()
            }
        }
        $process.Dispose()
        $path = $profiles[$i].Config
        $expected = Join-Path $base "$($profiles[$i].Level)-qa-$run-$(@('a', 'b')[$i])"
        if ((Test-Path -LiteralPath $path) -and
            (Resolve-Path -LiteralPath $path).ProviderPath -eq $expected -and
            -not (Get-Item -LiteralPath $path).LinkType) {
            Remove-Item -LiteralPath $path -Recurse -Force
        }
    }
}
