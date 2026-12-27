#Requires -Version 5.1
# Exercise live CLI routing with a fresh, disposable daemon and project.
[CmdletBinding()]
param([string] $Executable, [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9._-]*$')][string] $WslDistribution)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$open = Join-Path $PSScriptRoot 'Open-MintProject.ps1'
$profileName = 'qa-' + [guid]::NewGuid().ToString('N')
$options = @{ Profile = $profileName }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$expected = Join-Path $base "$($info.Level)-$profileName"
if ($info.Config -ne $expected -or (Test-Path -LiteralPath $expected) -or
    $info.Socket -notlike "\\.\pipe\ternmint-*-$profileName") { throw 'Expected an unused test profile.' }
$project = Join-Path $expected 'project.json'
$folder = 'demo ' + [char]0x4e2d + [char]0x6587
$root = Join-Path $expected $folder
$report = Join-Path $root 'result.json'
$server = $null

function Invoke-TestCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command
}
function Get-Sessions {
    (Invoke-TestCli @('ls', '--json') | ConvertFrom-Json).sessions
}
function Assert-Refused([scriptblock] $Action, [string] $Pattern) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -match $Pattern) { return }
        throw
    }
    throw "Expected rejection matching $Pattern"
}
function Save-Project {
    $spec | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $project -Encoding UTF8
}

try {
    $null = New-Item -ItemType Directory -Path $root
    $probe = Join-Path $root 'show arguments.ps1'
    Set-Content -LiteralPath $probe -Encoding ASCII -Value @'
$words = [Environment]::GetCommandLineArgs()
@{ cwd = $PWD.ProviderPath; words = $words[5..($words.Length - 1)] } |
    ConvertTo-Json -Compress | Set-Content -LiteralPath 'result.json' -Encoding UTF8
'@
    $words = @('a b', 'q"v', '', 'x y\', 'a & b', '$(exit 7)', "can't", $folder, '--json')
    $spec = @{
        root = $folder
        session = 'demo-dev'
        tasks = @(@{
            name = 'probe'
            program = 'powershell.exe'
            args = @('-NoProfile', '-NonInteractive', '-File', $probe) + $words
        })
    }
    Save-Project
    Assert-Refused { & $open @options -Project $project -ExpectedSha256 ('0' * 64) -Describe } 'Definition changed'
    $preview = & $open @options -Project $project -Describe -ExpectedSha256 (Get-FileHash -LiteralPath $project).Hash
    if ($preview.Root -ne $root -or $preview.Tasks -notcontains 'probe') { throw 'Incorrect preview.' }
    $selected = & $open @options -Project $project -Task probe -Describe
    if ($selected.Program -notlike '*\powershell.exe' -or $selected.Arguments[3] -ne $probe -or
        (Test-Path -LiteralPath $report)) { throw 'Task preview did not preserve the launch details.' }
    $spec.tasks += @{ name = 'PROBE'; program = 'cmd.exe' }
    Save-Project
    Assert-Refused { & $open @options -Project $project -Task probe } 'duplicate task'
    $spec.tasks = @($spec.tasks[0])
    Save-Project
    $server = & $launcher @options -TernArgs daemon -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ($true) {
        if ($server.HasExited) { throw 'Test daemon exited.' }
        try {
            $initial = @(Get-Sessions)
            break
        } catch {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
    Assert-Refused { & $open @options -Project $project -Task missing } 'Unknown project task'
    if ($initial.Count -or @(Get-Sessions).Count) { throw 'Unexpected sessions before opening.' }
    $first = & $open @options -Project $project
    $second = & $open @options -Project $project
    $sessions = @(Get-Sessions)
    if (!$first.Created -or $second.Created -or $first.BlockId -ne $second.BlockId -or
        $sessions.Count -ne 1 -or $sessions[0].id -ne $first.SessionId -or
        $sessions[0].tabs.Count -ne 1 -or $sessions[0].tabs[0].blocks[0].cwd -ne $root -or
        (Test-Path -LiteralPath $report)) { throw 'Opening did not reuse the original project terminal.' }

    $spec.root = '.'
    Save-Project
    Assert-Refused { & $open @options -Project $project -Task probe } 'does not match'
    $spec.root = 'missing'
    Save-Project
    Assert-Refused { & $open @options -Project $project -Task probe } 'does not exist|cannot find|missing'
    $spec.root = $folder
    Save-Project
    $otherFile = Join-Path $expected 'other.json'
    Copy-Item -LiteralPath $project -Destination $otherFile
    Assert-Refused { & $open @options -Project $otherFile -Task probe } 'does not match'
    $run = & $open @options -Project $project -Task probe
    if ($run.SessionId -ne $first.SessionId -or $run.BlockId -eq $first.BlockId) { throw 'Wrong task block.' }
    $null = Invoke-TestCli @('wait', $run.BlockId, '--until', 'exit', '--timeout', '15')
    if (!(Test-Path -LiteralPath $report)) {
        throw (Invoke-TestCli @('capture', $run.BlockId, '--scrollback'))
    }
    $actual = [IO.File]::ReadAllText($report) | ConvertFrom-Json
    if ($actual.cwd -ne $root -or $actual.words.Count -ne $words.Count) { throw 'Wrong task directory or argv count.' }
    for ($i = 0; $i -lt $words.Count; $i++) {
        if ($words[$i] -cne $actual.words[$i]) { throw "Argument $i changed." }
    }
    $reopened = & $open @options -Project $project
    $session = Get-Sessions
    if ($session.tabs.Count -ne 2 -or $reopened.BlockId -ne $first.BlockId -or
        !$session.tabs[0].shown) { throw 'Reopening did not focus the original terminal.' }
    if ($WslDistribution) {
        # Read the shared working copy in an existing distribution. No Linux install.
        $module = Join-Path $root 'Components/Example'
        $null = New-Item -ItemType Directory -Path $module
        'from pathlib import Path
source = Path("Components/Example/draft.py").read_bytes()
compile(source, "draft.py", "exec")
assert source.strip() == b"answer = 42"
print("MINT-WSL-OK")' | Set-Content -LiteralPath (Join-Path $root 'check.py') -Encoding ASCII
        'answer = 42' | Set-Content -LiteralPath (Join-Path $module 'draft.py') -Encoding ASCII
        $spec.tasks += @{name='linux'; program=(Join-Path $env:SystemRoot 'System32/wsl.exe')
            args=@('-d', $WslDistribution, '--exec', '/usr/bin/python3','-I','-B','check.py')}
        Save-Project
        $linux = & $open @options -Project $project -Task linux
        if ($linux.SessionId -ne $first.SessionId) { throw 'Wrong WSL task session.' }
        $null = Invoke-TestCli @('wait', $linux.BlockId, '--until', 'exit', '--timeout', '15')
        $output = Invoke-TestCli @('capture', $linux.BlockId, '--scrollback')
        if ($output -notmatch 'MINT-WSL-OK') { throw "WSL did not compile the shared source. $output" }
        "PASS: WSL project task read and compiled an uncommitted file from a nested component."
    }
    # One direct task should cost one child. An idle stdin reader stays alive
    # long enough to inspect the actual ConPTY child without relying on timing.
    $spec.tasks += @{name='reader'; program=(Join-Path $env:SystemRoot 'System32/findstr.exe'); args=@('probe')}
    Save-Project
    $reader = & $open @options -Project $project -Task reader
    $child = (Invoke-TestCli @('process', $reader.BlockId, '--json') | ConvertFrom-Json).child
    if (!$child.pid -or $child.name -notmatch '^findstr(\.exe)?$') {
        throw "Expected findstr as the direct child, got $($child.name)"
    }
    $null = Invoke-TestCli @('close', $reader.BlockId)
    $null = Invoke-TestCli @('new', 'session', 'unmanaged', '--cwd', $root)
    $spec.session = 'Unmanaged'
    Save-Project
    Assert-Refused { & $open @options -Project $project -Task probe } 'unmanaged session'
    if (@(Get-Sessions)[1].tabs.Count -ne 1) { throw 'Unmanaged session changed.' }
    $spec = @{ root = $root; session = 'demo-debug' }
    Save-Project
    $debugSession = & $open @options -Project $project
    if (!$debugSession.Created -or $debugSession.SessionId -eq $first.SessionId -or $debugSession.Tasks.Count) {
        throw 'A second session without tasks did not open independently.'
    }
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
"PASS: project root, session reuse, task opt-in, literal argv and name collisions (PowerShell $($PSVersionTable.PSVersion))"
