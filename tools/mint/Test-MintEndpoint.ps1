#Requires -Version 5.1
# Controlled native Tern window with a private WebView2 store, a loopback
# fixture, and a read-only SQLite block. No external browser is driven.
[CmdletBinding()]
param([string] $Executable)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$open = Join-Path $PSScriptRoot 'Open-MintEndpoint.ps1'
$name = 'qa-' + [guid]::NewGuid().ToString('N')
$options = @{ Profile = $name }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$root = Join-Path $base "$($info.Level)-$name"
if ($info.Config -ne $root -or (Test-Path -LiteralPath $root) -or
    $info.Socket -notlike "\\.\pipe\ternmint-*-$name") { throw 'Expected an unused test profile.' }
$catalog = Join-Path $root 'catalog.json'
$db = Join-Path $root ('test ' + [char]0x4e2d + '.sqlite')
$store = Join-Path $root 'WebView2'
$server = $null
$window = $null
$ready = $false
$site = $null

function Invoke-TestCli([string[]] $Command) {
    & $launcher @options -Capture -TernArgs $Command | ConvertFrom-Json
}
function Assert-Refused([scriptblock] $Action, [string] $Pattern) {
    try { $null = & $Action }
    catch {
        if ($_.Exception.Message -match $Pattern) { return }
        throw
    }
    throw "Expected rejection matching $Pattern"
}
function Save-Catalog {
    ConvertTo-Json -InputObject $entries -Depth 4 | Set-Content -LiteralPath $catalog -Encoding UTF8
}

if (!('MintEndpointFixture' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading.Tasks;

public sealed class MintEndpointFixture : IDisposable {
    readonly TcpListener listener = new TcpListener(IPAddress.Loopback, 0);
    public int Port { get { return ((IPEndPoint) listener.LocalEndpoint).Port; } }
    public volatile bool Requested;
    public MintEndpointFixture() {
        listener.Start();
        Task.Run((Func<Task>) Serve);
    }
    async Task Serve() {
        try {
            while (true) {
                using (var client = await listener.AcceptTcpClientAsync()) {
                    var stream = client.GetStream();
                    var buffer = new byte[4096];
                    int n = await stream.ReadAsync(buffer, 0, buffer.Length);
                    if (Encoding.ASCII.GetString(buffer, 0, n).StartsWith("GET /test ")) Requested = true;
                    string body = "<title>MintFixture</title><p>Only loopback</p>";
                    var bytes = Encoding.ASCII.GetBytes("HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: text/html\r\nContent-Length: " + body.Length + "\r\n\r\n" + body);
                    await stream.WriteAsync(bytes, 0, bytes.Length);
                }
            }
        } catch (Exception) { }
    }
    public void Dispose() { listener.Stop(); }
    [DllImport("winsqlite3.dll", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern int sqlite3_open16(string path, out IntPtr db);
    [DllImport("winsqlite3.dll")]
    static extern int sqlite3_exec(IntPtr db, string sql, IntPtr callback, IntPtr arg, IntPtr error);
    [DllImport("winsqlite3.dll")]
    static extern int sqlite3_close(IntPtr db);
    public static void CreateDatabase(string path) {
        IntPtr db;
        if (sqlite3_open16(path, out db) != 0) throw new Exception("SQLite open failed");
        try {
            if (sqlite3_exec(db, "CREATE TABLE fixture(id INTEGER);", IntPtr.Zero, IntPtr.Zero, IntPtr.Zero) != 0)
                throw new Exception("SQLite create table failed");
        } finally { sqlite3_close(db); }
    }
}
'@
}

try {
    $null = New-Item -ItemType Directory -Path $root
    [MintEndpointFixture]::CreateDatabase($db)
    $hash = (Get-FileHash -LiteralPath $db).Hash
    $site = [MintEndpointFixture]::new()
    $url = "http://127.0.0.1:$($site.Port)/test"
    $entries = @(
        @{ id = 'page'; type = 'web'; group = 'dev/web'; url = $url }
        @{ id = 'data'; type = 'sqlite'; group = 'dev/db'; path = (Split-Path -Leaf $db) }
    )
    Save-Catalog
    if (@(& $open @options -Catalog $catalog -Group dev).Count -ne 2 -or
        (& $open @options -Catalog $catalog -Group dev/web).Id -ne 'page') { throw 'Incorrect catalog filter.' }
    Assert-Refused { & $open @options -Catalog $catalog -Id page -Group dev/db } 'No endpoint'
    $entries[0].url = 'https://user:secret@127.0.0.1/'
    Save-Catalog
    Assert-Refused { & $open @options -Catalog $catalog -Id page } 'without credentials'
    $entries[0].url = $url
    $entries[1].password = 'invalid'
    Save-Catalog
    Assert-Refused { & $open @options -Catalog $catalog -Id data } 'Unexpected endpoint field'
    $entries[1].Remove('password')
    $entries[1].id = 'PAGE'
    Save-Catalog
    Assert-Refused { & $open @options -Catalog $catalog -Id page -Describe } 'duplicate endpoint'
    $entries[1].id = 'data'
    $entries[1].path = '\\invalid\share\test.sqlite'
    Save-Catalog
    Assert-Refused { & $open @options -Catalog $catalog -Id data -Describe } 'local drive'
    $entries[1].path = Split-Path -Leaf $db
    Save-Catalog
    if ((& $open @options -Catalog $catalog -Id data -Describe).Target -ne $db -or $site.Requested) {
        throw 'Preview had an unexpected result.'
    }
    $listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, 0)
    try {
        $listener.Start()
        $port = $listener.LocalEndpoint.Port
    } finally { $listener.Stop() }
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
    $webLauncher = Join-Path $PSScriptRoot 'Start-MintWebWindow.ps1'
    $window = & $webLauncher @options -FixturePort $port -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(75)
    while ($true) {
        if ($window.HasExited) { throw 'Test window exited.' }
        try {
            $state = Invoke-TestCli @('ctl', '--control', $port, 'state')
            if ($state.focused.id -and $state.focused.cwd.Contains($name)) { $ready = $true; break }
        } catch {
            if ([DateTime]::UtcNow -ge $deadline) { throw }
        }
        if ([DateTime]::UtcNow -ge $deadline) { throw 'Window was not ready.' }
        Start-Sleep -Milliseconds 300
    }
    Write-Verbose 'Native window ready'
    Assert-Refused { & $webLauncher @options } 'already has a window'
    $data = & $open @options -Catalog $catalog -Id data
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        $state = Invoke-TestCli @('ctl', '--control', $port, 'state')
        $row = $state.sqlite_blocks.blocks | Where-Object id -EQ $data.BlockId
        if ($row.phase -eq 'open' -and $row.read_only -and !$row.busy) { break }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    if ($row.phase -ne 'open' -or $row.path -ne $db -or !$row.read_only -or $row.busy -or $row.dirty -or
        (Get-FileHash -LiteralPath $db).Hash -ne $hash) {
        throw "Read-only database did not settle. $($row | ConvertTo-Json -Depth 2 -Compress)"
    }
    Write-Verbose "SQLite block $($data.BlockId) is read-only"
    $page = & $open @options -Catalog $catalog -Id page
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    do {
        $web = Invoke-TestCli @('browser', '{"op":"blocks"}')
        $view = $web.ok.blocks | Where-Object block -EQ $page.BlockId
        if ($site.Requested -and $view.title -eq 'MintFixture' -and !$view.driven) { break }
        Start-Sleep -Milliseconds 200
    } while ([DateTime]::UtcNow -lt $deadline)
    if (!$site.Requested -or $view.title -ne 'MintFixture' -or $view.driven -or !(Test-Path -LiteralPath $store)) {
        throw "Unexpected WebView2 result. $($view | ConvertTo-Json -Compress)"
    }
    Write-Verbose "Browser block $($page.BlockId) loaded the local fixture"
} finally {
    if ($window -and !$window.HasExited) {
        if ($ready) {
            try { $null = Invoke-TestCli @('ctl', '--control', $port, 'quit') }
            catch { Write-Warning 'No quit reply from test window.' }
        }
        if (!$window.WaitForExit(10000)) { $window.Kill(); $window.WaitForExit() }
    }
    if ($server -and !$server.HasExited) {
        try { $null = & $launcher @options -Capture -TernArgs @('daemon', 'stop') }
        catch { Write-Warning 'No stop reply from test daemon.' }
        if (!$server.WaitForExit(10000)) { $server.Kill(); $server.WaitForExit() }
    }
    if ($site) { $site.Dispose() }
    foreach ($process in $window, $server) { if ($process) { $process.Dispose() } }
    for ($i = 0; Test-Path -LiteralPath $root; $i++) {
        if ((Resolve-Path -LiteralPath $root).ProviderPath -ne $root -or
            ((Get-Item -LiteralPath $root).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unsafe test directory.'
        }
        try { Remove-Item -LiteralPath $root -Recurse -Force }
        catch {
            if ($i -ge 50) { throw }
            Start-Sleep -Milliseconds 300
        }
    }
}
"PASS: local catalog, SQLite read-only block and native WebView2 loopback (PowerShell $($PSVersionTable.PSVersion))"
