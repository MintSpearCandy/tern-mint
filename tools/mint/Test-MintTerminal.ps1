#Requires -Version 5.1
# A live PTY survives source session removal and moves without replaying its command.
[CmdletBinding()]
param([string] $Executable)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$manage = Join-Path $PSScriptRoot 'Manage-MintTerminal.ps1'
$name = 'qa-' + [guid]::NewGuid().ToString('N')
$options = @{ Profile = $name }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$expected = Join-Path $base "$($info.Level)-$name"
if ($info.Config -ne $expected -or (Test-Path -LiteralPath $expected) -or
    $info.Socket -notlike "\\.\pipe\ternmint-*-$name") { throw 'Expected an unused test profile.' }
$root = Join-Path $expected ('test ' + [char]0x4e2d)
$server = $null

function Invoke-TestCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command
}
function Wait-Output([string] $Text) {
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        $capture = Invoke-TestCli @('capture', $block, '--scrollback')
        if ($capture.Contains($Text)) { return $capture }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    throw "No '$Text' in '$capture'"
}
function Assert-Refused([scriptblock] $Action, [string] $Pattern) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -match $Pattern) { return }
        throw
    }
    throw "Expected rejection matching $Pattern"
}

try {
    $null = New-Item -ItemType Directory -Path $root
    $probe = Join-Path $root 'live probe.ps1'
    Set-Content -LiteralPath $probe -Encoding ASCII -Value @'
$token = [guid]::NewGuid().ToString('N')
$identity = "$PID-$token"
Add-Content -LiteralPath 'starts' -Value $identity -Encoding ASCII
[Console]::WriteLine("before-$identity")
foreach ($step in 'held', 'moved') {
    $deadline = [DateTime]::UtcNow.AddSeconds(90)
    while (!(Test-Path -LiteralPath $step)) {
        if ([DateTime]::UtcNow -gt $deadline) { exit 2 }
        Start-Sleep -Milliseconds 100
    }
    [Console]::WriteLine("$step-$identity")
}
Start-Sleep -Seconds 60
'@
    $server = & $launcher @options -TernArgs daemon -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ($true) {
        if ($server.HasExited) { throw 'Test daemon exited.' }
        try {
            $initial = Invoke-TestCli @('ls', '--json') | ConvertFrom-Json
            break
        } catch {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
    if ($initial.sessions.Count) { throw 'Unexpected initial sessions.' }
    $source = Invoke-TestCli @('new', 'session', 'source', '--cwd', $root, '--json', '--',
        'powershell.exe', '-NoProfile', '-NonInteractive', '-File', $probe) | ConvertFrom-Json
    $block = $source.block
    $target = Invoke-TestCli @('new', 'session', 'target', '--cwd', $expected, '--json') | ConvertFrom-Json
    $null = Wait-Output 'before-'
    $identity = Get-Content -LiteralPath (Join-Path $root 'starts')
    $before = (Invoke-TestCli @('process', $block, '--json') | ConvertFrom-Json).child.pid
    $holding = & $manage @options -Action Retain -BlockId $block
    if (!$holding.Retained -or $holding.BlockId -ne $block -or $holding.SessionId -eq $source.session) {
        throw 'Terminal was not retained.'
    }
    $again = & $manage @options -Action Retain -BlockId $block
    if ($again.SessionId -ne $holding.SessionId) { throw 'Retain was not idempotent.' }
    $null = Invoke-TestCli @('kill', 'session', $source.session)
    Set-Content -LiteralPath (Join-Path $root 'held') -Value 'continue'
    $null = Wait-Output "held-$identity"
    Assert-Refused { & $manage @options -Action Move -BlockId $block -Session missing } 'Missing destination'
    $moved = & $manage @options -Action Move -BlockId $block -Session target
    Set-Content -LiteralPath (Join-Path $root 'moved') -Value 'continue'
    $screen = Wait-Output "moved-$identity"
    if (!$screen.Contains("before-$identity") -or !$screen.Contains("held-$identity") -or
        @(Get-Content -LiteralPath (Join-Path $root 'starts')).Count -ne 1) { throw 'Output or process continuity lost.' }
    $after = (Invoke-TestCli @('process', $block, '--json') | ConvertFrom-Json).child.pid
    $listing = @(& $manage @options -Action List | Where-Object BlockId -EQ $block)
    if (!$before -or $before -ne $after -or $moved.Cwd -ne $root -or $moved.Retained -or
        $listing.Count -ne 1 -or $listing[0].SessionId -ne $target.session) {
        throw 'Moved terminal changed identity, working directory or destination.'
    }
    $null = Invoke-TestCli @('rename', 'session', $holding.SessionId, 'other')
    $null = Invoke-TestCli @('new', 'session', 'Mint-Retained', '--cwd', $expected)
    Assert-Refused { & $manage @options -Action Retain -BlockId $block } 'Unmanaged'
} finally {
    if ($server -and !$server.HasExited) {
        try { $null = Invoke-TestCli @('daemon', 'stop') }
        catch { Write-Warning 'Test daemon did not accept the stop command.' }
        if (!$server.WaitForExit(10000)) {
            $server.Kill()
            $server.WaitForExit()
        }
    }
    if ($server) { $server.Dispose() }
    if ((Test-Path -LiteralPath $expected) -and
        (Resolve-Path -LiteralPath $expected).ProviderPath -eq $expected -and
        !((Get-Item -LiteralPath $expected).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $expected -Recurse -Force
    }
}
"PASS: retained terminal survived source session removal, preserved PID, cwd and output across sessions (PowerShell $($PSVersionTable.PSVersion))"
