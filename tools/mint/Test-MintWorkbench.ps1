#Requires -Version 5.1
# Exercise real Tern Surface clicks against a temporary profile and local-only fixtures.
[CmdletBinding()]
param([string] $Executable, [string] $Screenshots)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$desk = Join-Path $PSScriptRoot 'Start-MintWorkbench.ps1'
$service = Join-Path $PSScriptRoot 'Manage-MintService.ps1'
$name = 'qa-' + [guid]::NewGuid().ToString('N')
if (!$Executable) { $Executable = Join-Path $PSScriptRoot '../../target/debug/tern.exe' }
$options = @{ Profile = $name; Executable = (Get-Item -LiteralPath $Executable).FullName }
$info = & $launcher @options -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$root = Join-Path $base "$($info.Level)-$name"
if ($info.Config -ne $root -or (Test-Path -LiteralPath $root) -or
    $info.Socket -notlike "\\.\pipe\ternmint-*-$name") { throw 'Expected an unused temporary profile.' }
if (!$Screenshots) { $Screenshots = Join-Path $root 'shots' }
$server = $null
$window = $null
$ready = $false
$config = Join-Path $root 'desk.json'
$serviceFile = Join-Path $root 'service.json'
$marker = Join-Path $root 'ran'
function Invoke-TestCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command | ConvertFrom-Json
}
function Invoke-TestControl([string] $Command) {
    try { Invoke-TestCli @('ctl','--control',$port,$Command) }
    catch { throw "Control failed for $Command. $($_.Exception.Message)" }
}
function Wait-Workbench([string] $Role) {
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        $snapshot = Invoke-TestControl "tree [data-role='desk.$Role']"
        if ($snapshot.count -and !(Invoke-TestControl "tree [data-role='desk.progress']").count) {
            return $snapshot.nodes[-1]
        }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    Save-Workbench failure
    $capture = & $launcher @options -Capture -TernArgs @('capture',$opened.BlockId,'--scrollback')
    throw "No $Role in Surface. $capture"
}
function Select-Workbench([string] $Role) {
    $null = Wait-Workbench $Role
    $null = Invoke-TestControl "click [data-role='desk.$Role']"
    Start-Sleep -Milliseconds 200
}
function Save-Workbench([string] $Title) {
    $null = Invoke-TestControl "shot $Title"
    Write-Verbose "Captured $Title"
}
try {
    $null = New-Item -ItemType Directory -Path $root
    $shots = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Screenshots))
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    try { $listener.Start(); $port = $listener.LocalEndpoint.Port }
    finally { $listener.Stop() }
    $server = & $launcher @options -TernArgs @('daemon') -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ($true) {
        if ($server.HasExited) { throw 'Test daemon exited.' }
        try {
            $initial = Invoke-TestCli @('ls', '--json')
            break
        } catch {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
    if ($initial.sessions.Count) { throw 'Unexpected initial sessions.' }
    $window = & $launcher @options -TernArgs @('--control',$port,'--dir',$root,'--out',$shots.FullName) -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(60)
    while ($true) {
        if ($window.HasExited) { throw 'Window exited.' }
        try {
            $state = Invoke-TestControl 'state'
            if ($state.focused.cwd.Contains($name)) { $ready = $true; break }
        } catch {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
        }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Window was not ready.' }
        Start-Sleep -Milliseconds 300
    }
    $null = Invoke-TestControl 'resize 970 620'
    $null = Invoke-TestControl 'appearance dark'
    $opened = & $desk @options
    Write-Verbose "Started workbench $($opened.BlockId)"
    $null = Wait-Workbench 'refresh'
    Start-Sleep -Seconds 2
    Save-Workbench home
    $null = Invoke-TestControl 'appearance light'
    $null = Invoke-TestControl 'resize 420 680'
    Start-Sleep -Milliseconds 500
    Save-Workbench narrow
    $null = Invoke-TestControl 'resize 970 620'
    Select-Workbench close

    $db = Join-Path $root 'demo.sqlite'
    uv run --offline --no-project --no-config --no-python-downloads python -I -B -c "import sqlite3,sys; c=sqlite3.connect(sys.argv[1]); c.execute('create table pilot(id integer)'); c.close()" $db
    if ($LASTEXITCODE) { throw 'Failed to create SQLite fixture.' }
    $project = @{ root='.'; session='demo'; tasks=@(@{ name='probe'; program='powershell.exe'; args=@(
        '-NoProfile', '-NonInteractive', '-Command', 'Set-Content -LiteralPath ran -Value done') }) }
    $project | ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $root 'project.json') -Encoding UTF8
    @{ name='demo'; cwd='.'; program='powershell.exe'; args=@('-NoProfile','-Command','Start-Sleep -Seconds 90'); log='fixture' } |
        ConvertTo-Json | Set-Content -LiteralPath $serviceFile -Encoding UTF8
    ConvertTo-Json -InputObject @(@{ id='sample'; group='dev/local'; type='sqlite'; path='demo.sqlite' }) |
        Set-Content -LiteralPath (Join-Path $root 'links.json') -Encoding UTF8
    @{ endpoints='links.json' } | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $root 'catalog.json') -Encoding UTF8
    @{ version=1; title='QA'; fields=@(); actions=@(@{label='version'; command='git.exe'; args=@('--version')}) } |
        ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $root 'tool.json') -Encoding UTF8
    ConvertTo-Json -Depth 6 -InputObject @(@{ name='QA'; steps=@(@{op='send';text='echo mint-ui-check';enter=$true}) }) |
        Set-Content -LiteralPath (Join-Path $root 'snippets.json') -Encoding UTF8
    @{ projects=@('project.json'); services=@('service.json'); endpoints='links.json'; connections='catalog.json'
        tools=@(@{scope='global';group='Local';file='tool.json'}); snippets='snippets.json' } |
        ConvertTo-Json -Depth 6 | Set-Content -LiteralPath $config -Encoding UTF8
    $opened = & $desk @options -Config $config
    $null = Wait-Workbench 'task-0'
    Start-Sleep -Seconds 2
    Select-Workbench 'task-0'
    $null = Wait-Workbench run
    Save-Workbench review
    if ((Test-Path -LiteralPath $marker) -or (Test-Path -LiteralPath (Join-Path $root 'services'))) {
        throw 'Preview triggered an operation.'
    }
    Select-Workbench services
    Select-Workbench start
    $result = Wait-Workbench result
    if ($result.text -notmatch 'Running') { throw "Service did not start. $($result.text)" }
    Save-Workbench running
    Select-Workbench stop
    $result = Wait-Workbench result
    if ($result.text -notmatch 'Stopped') { throw "Service did not stop. $($result.text)" }
    Select-Workbench tools
    Select-Workbench toolbox-item-0
    $null = Wait-Workbench toolbox-open
    Save-Workbench tools
    Select-Workbench toolbox-open
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    while (!(Invoke-TestControl "tree [data-role='mint.close']").count) {
        if ([DateTime]::UtcNow -ge $deadline) { Save-Workbench tool-error; throw 'Tool did not open.' }
        Start-Sleep -Milliseconds 200
    }
    Save-Workbench tool
    $null = Invoke-TestControl "click [data-role='mint.close']"
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    Select-Workbench terminals
    $null = Wait-Workbench transfer-source-0
    Select-Workbench transfer-source-0
    Select-Workbench transfer-retain
    $null = Wait-Workbench transfer-confirm
    Save-Workbench retain
    Select-Workbench transfer-confirm
    $result = Wait-Workbench result
    if ($result.text -notmatch 'Mint-Retained') { throw "Retention failed. $($result.text)" }
    $one = Invoke-TestCli @('new','session','pair','--json','--direct','--','cmd.exe','/d','/q')
    $two = Invoke-TestCli @('new','tab',$one.session,'--json','--direct','--','cmd.exe','/d','/q')
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    Select-Workbench snippets
    Select-Workbench snippet-item-0
    foreach ($id in @($one.block,$two.block)) { Select-Workbench "snippet-target-$id" }
    Select-Workbench snippet-preview
    $null = Wait-Workbench snippet-apply
    Save-Workbench send
    foreach ($id in @($one.block,$two.block)) {
        if ((Invoke-TestCli @('capture',$id,'--json')).text -match 'mint-ui-check') {throw 'Preview wrote input.'}
    }
    Select-Workbench snippet-apply
    $result = Wait-Workbench result
    foreach ($id in @($one.block,$two.block)) {
        if ((Invoke-TestCli @('capture',$id,'--json')).text -notmatch 'mint-ui-check') {throw "No synchronized output. $($result.text)"}
    }
    Select-Workbench endpoints
    $null = Wait-Workbench connect
    Select-Workbench connections
    Select-Workbench catalog-group-0
    Select-Workbench catalog-item-0
    $null = Wait-Workbench catalog-open-0
    Save-Workbench endpoint
    Select-Workbench catalog-open-0
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        Start-Sleep -Milliseconds 250
        $view = (Invoke-TestControl 'state').sqlite_blocks.blocks | Where-Object path -EQ $db
    } while (!$view.read_only -and [DateTime]::UtcNow -lt $deadline)
    if (!$view.read_only) { throw 'Missing read-only database block.' }
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    Select-Workbench projects
    Select-Workbench 'task-0'
    Select-Workbench run
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while (!(Test-Path -LiteralPath $marker)) {
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Selected task did not run.' }
        Start-Sleep -Milliseconds 200
    }
    if ((Get-Content -LiteralPath $marker) -ne 'done') { throw 'Incorrect task output.' }
} finally {
    if (Test-Path -LiteralPath (Join-Path $root 'services/svc-demo/current.json')) {
        $null = & $service -Profile $name -Name demo -Action Stop
    }
    if ($window -and !$window.HasExited) {
        if ($ready) {
            try { $null = Invoke-TestControl quit }
            catch { Write-Warning 'No quit reply from test window.' }
        }
        if (!$window.WaitForExit(10000)) { $window.Kill(); $window.WaitForExit() }
    }
    if ($server -and !$server.HasExited) {
        try { $null = & $launcher @options -Capture -TernArgs @('daemon','stop') }
        catch { Write-Warning 'No stop reply from test daemon.' }
        if (!$server.WaitForExit(10000)) { $server.Kill(); $server.WaitForExit() }
    }
    foreach ($process in $window, $server) { if ($process) { $process.Dispose() } }
    for ($i=0; Test-Path -LiteralPath $root; $i++) {
        if ((Resolve-Path -LiteralPath $root).ProviderPath -ne $root -or
            ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unsafe test directory.'
        }
        try { Remove-Item -LiteralPath $root -Recurse -Force }
        catch {
            if ($i -ge 30) { throw }
            Start-Sleep -Milliseconds 300
        }
    }
}
"PASS: Workbench Surface, preview, tools, retain, synchronized input, service start and stop, SQLite endpoint and project task (PowerShell $($PSVersionTable.PSVersion))"
