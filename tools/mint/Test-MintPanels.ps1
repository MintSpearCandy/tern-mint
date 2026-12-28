#Requires -Version 5.1
# Exercise real Tern Surface clicks against a temporary profile and local-only fixtures.
[CmdletBinding()]
param([string] $Executable, [string] $Screenshots)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$desk = Join-Path $PSScriptRoot 'Start-MintPanel.ps1'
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
function Wait-Panel([string] $Role) {
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    do {
        $snapshot = Invoke-TestControl "tree [data-role='desk.$Role']"
        if ($snapshot.count -and !(Invoke-TestControl "tree [data-role='desk.progress']").count) {
            return $snapshot.nodes[-1]
        }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    Save-Panel failure
    $capture = & $launcher @options -Capture -TernArgs @('capture',$opened.BlockId,'--scrollback')
    throw "No $Role in Surface. $capture"
}
function Select-Panel([string] $Role) {
    $null = Wait-Panel $Role
    $null = Invoke-TestControl "click [data-role='desk.$Role']"
    Start-Sleep -Milliseconds 200
}
function Switch-TestPanel([string] $View) {
    Select-Panel close
    $next = & $desk @options -View $View -Config $config
    if (!$next.BlockId -or $next.BlockId -eq $opened.BlockId -or $next.View -ne $View) {
        throw "Failed to create independent panel for $View."
    }
    $null = Wait-Panel close
    if ((Invoke-TestControl "tree [data-role='desk.projects']").count) { throw 'Unexpected aggregate navigation.' }
    return $next
}
function Save-Panel([string] $Title) {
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
    $opened = & $desk @options -View terminals
    Write-Verbose "Started panel $($opened.BlockId)"
    $null = Wait-Panel 'refresh'
    Start-Sleep -Seconds 2
    Save-Panel home
    $null = Invoke-TestControl 'appearance light'
    $null = Invoke-TestControl 'resize 420 680'
    Start-Sleep -Milliseconds 500
    Save-Panel narrow
    $null = Invoke-TestControl 'resize 970 620'
    Select-Panel close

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
    $opened = & $desk @options -View projects -Config $config
    $null = Wait-Panel 'task-0'
    Start-Sleep -Seconds 2
    Select-Panel 'task-0'
    $null = Wait-Panel run
    Save-Panel review
    if ((Test-Path -LiteralPath $marker) -or (Test-Path -LiteralPath (Join-Path $root 'services'))) {
        throw 'Preview triggered an operation.'
    }
    $opened = Switch-TestPanel services
    Select-Panel start
    $result = Wait-Panel result
    if ($result.text -notmatch 'Running') { throw "Service did not start. $($result.text)" }
    Save-Panel running
    Select-Panel stop
    $result = Wait-Panel result
    if ($result.text -notmatch 'Stopped') { throw "Service did not stop. $($result.text)" }
    $opened = Switch-TestPanel tools
    Select-Panel toolbox-item-0
    $null = Wait-Panel toolbox-open
    Save-Panel tools
    Select-Panel toolbox-open
    $deadline = [DateTime]::UtcNow.AddSeconds(20)
    while (!(Invoke-TestControl "tree [data-role='mint.close']").count) {
        if ([DateTime]::UtcNow -ge $deadline) { Save-Panel tool-error; throw 'Tool did not open.' }
        Start-Sleep -Milliseconds 200
    }
    Save-Panel tool
    $null = Invoke-TestControl "click [data-role='mint.close']"
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    $opened = Switch-TestPanel terminals
    $null = Wait-Panel transfer-source-0
    Select-Panel transfer-source-0
    Select-Panel transfer-retain
    $null = Wait-Panel transfer-confirm
    Save-Panel retain
    Select-Panel transfer-confirm
    $result = Wait-Panel result
    if ($result.text -notmatch 'Mint-Retained') { throw "Retention failed. $($result.text)" }
    $one = Invoke-TestCli @('new','session','pair','--json','--direct','--','cmd.exe','/d','/q')
    $two = Invoke-TestCli @('new','tab',$one.session,'--json','--direct','--','cmd.exe','/d','/q')
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    $opened = Switch-TestPanel snippets
    Select-Panel snippet-item-0
    foreach ($id in @($one.block,$two.block)) { Select-Panel "snippet-target-$id" }
    Select-Panel snippet-preview
    $null = Wait-Panel snippet-apply
    Save-Panel send
    foreach ($id in @($one.block,$two.block)) {
        if ((Invoke-TestCli @('capture',$id,'--json')).text -match 'mint-ui-check') {throw 'Preview wrote input.'}
    }
    Select-Panel snippet-apply
    $result = Wait-Panel result
    foreach ($id in @($one.block,$two.block)) {
        if ((Invoke-TestCli @('capture',$id,'--json')).text -notmatch 'mint-ui-check') {throw "No synchronized output. $($result.text)"}
    }
    $opened = Switch-TestPanel endpoints
    $null = Wait-Panel connect
    $opened = Switch-TestPanel connections
    Select-Panel catalog-group-0
    Select-Panel catalog-item-0
    $null = Wait-Panel catalog-open-0
    Save-Panel endpoint
    Select-Panel catalog-open-0
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        Start-Sleep -Milliseconds 250
        $view = (Invoke-TestControl 'state').sqlite_blocks.blocks | Where-Object path -EQ $db
    } while (!$view.read_only -and [DateTime]::UtcNow -lt $deadline)
    if (!$view.read_only) { throw 'Missing read-only database block.' }
    $null = Invoke-TestCli @('focus',$opened.BlockId,'--json')
    $opened = Switch-TestPanel projects
    Select-Panel 'task-0'
    Select-Panel run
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
"PASS: Panel Surface, preview, tools, retain, synchronized input, service start and stop, SQLite endpoint and project task (PowerShell $($PSVersionTable.PSVersion))"
