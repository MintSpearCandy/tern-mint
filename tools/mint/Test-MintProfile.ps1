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

function Test-MintRouting([string] $Name) {
    # Simulate a parent pane in a separate shell so the caller's environment stays intact.
    & "$PSHOME/pwsh.exe" -NoProfile -NonInteractive -Command {
        param($launcher, $name)
        $ErrorActionPreference = 'Stop'
        $hints = 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY',
                 'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE'
        foreach ($key in $hints) { [Environment]::SetEnvironmentVariable($key, 'sentinel') }
        $probe = @('-NoProfile', '-NonInteractive', '-Command', 'Get-ChildItem Env:TERN_* -Name')
        $output = & $launcher -Profile $name -Executable "$PSHOME/pwsh.exe" -TernArgs $probe -Capture
        $keys = $output -split '\r?\n'
        if ('TERN_DAEMON_SOCKET' -notin $keys -or 'TERN_CONFIG_DIR' -notin $keys) {
            throw 'Missing profile environment.'
        }
        foreach ($key in $hints) {
            if ($key -in $keys) { throw "Child inherited $key from the parent pane." }
        }
    } -Args $launcher, $Name
    if ($LASTEXITCODE -ne 0) { throw 'Profile routing test failed.' }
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
        if ($suffix -eq 'a') { Test-MintRouting $name }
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
    # Both daemons must finish saving state before the file checks.
    $null = Invoke-MintCli 1 @('daemon', 'stop')
    if (-not $processes[1].WaitForExit(10000)) { throw 'Second daemon did not stop.' }
    if ($env:TERN_CONFIG_DIR -ne $beforeConfig -or $env:TERN_DAEMON_SOCKET -ne $beforeSocket) {
        throw 'Parent environment changed.'
    }
    foreach ($desc in $profiles) {
        $file = [IO.Path]::GetFileName($desc.Socket) + '.state'
        if (-not (Test-Path -LiteralPath (Join-Path $desc.Config $file))) {
            throw 'No state file in the expected profile.'
        }
    }
    Write-Output "PASS: child routing, two isolated profiles, sessions and state files ($($profiles[0].Level))"
} finally {
    for ($i = 0; $i -lt $profiles.Count; $i++) {
        $process = if ($i -lt $processes.Count) { $processes[$i] }
        if ($process -and -not $process.HasExited) {
            try { $null = Invoke-MintCli $i @('daemon', 'stop') }
            catch { Write-Warning 'Test daemon did not accept the stop command.' }
            if (-not $process.WaitForExit(10000)) {
                $process.Kill()
                $process.WaitForExit()
            }
        }
        if ($process) { $process.Dispose() }
        $path = $profiles[$i].Config
        $expected = Join-Path $base "$($profiles[$i].Level)-qa-$run-$(@('a', 'b')[$i])"
        if ((Test-Path -LiteralPath $path) -and
            (Resolve-Path -LiteralPath $path).ProviderPath -eq $expected -and
            -not (Get-Item -LiteralPath $path).LinkType) {
            Remove-Item -LiteralPath $path -Recurse -Force
        }
    }
}
