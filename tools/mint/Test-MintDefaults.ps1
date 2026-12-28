#Requires -Version 5.1
# Uses a fresh profile and real terminal scrollback. No desktop window is opened.
[CmdletBinding()]
param([string] $Executable)

$ErrorActionPreference = 'Stop'
if (-not $PSBoundParameters.ContainsKey('Executable')) {
    $Executable = Join-Path $PSScriptRoot '../../target/debug/tern.exe'
}
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$importer = Join-Path $PSScriptRoot 'Import-MintDefaults.ps1'
$name = 'seed-' + [guid]::NewGuid().ToString('N')
$desc = & $launcher -Profile $name -Describe
$local = [Environment]::GetFolderPath('LocalApplicationData')
$root = Join-Path $local "TernMint/Profiles/$($desc.Level)-$name"
if ($desc.Config -ne $root -or (Test-Path -LiteralPath $root) -or
    $desc.Socket -notlike "\\.\pipe\ternmint-*-$name") {
    throw 'Expected an unused isolated profile.'
}
$path = Join-Path $root 'defaults file.json'
$settings = Join-Path $root 'settings.json'

function Invoke-MintCommand([string[]] $Command) {
    & $launcher -Profile $name -Executable $Executable -TernArgs $Command -Capture
}

function Test-MintScrollback([string] $Session, [bool] $KeepFirst) {
    $daemon = & $launcher -Profile $name -Executable $Executable -TernArgs @('daemon') -PassThru
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(30)
        while ($true) {
            if ($daemon.HasExited) { throw 'Test daemon exited before serving requests.' }
            try { $null = Invoke-MintCommand @('ls', '--json'); break }
            catch {
                if ([DateTime]::UtcNow -ge $deadline) { throw }
                Start-Sleep -Milliseconds 200
            }
        }
        $pane = Invoke-MintCommand @('new', 'session', $Session, '--json', '--keep-open',
            '--', 'cmd.exe', '/d', '/c', 'for /l %i in (1,1,1500) do @echo line-%i-end') | ConvertFrom-Json
        $id = [string] $pane.block
        $null = Invoke-MintCommand @('wait', $id, '--timeout', '10')
        $text = Invoke-MintCommand @('capture', $id, '--scrollback')
        if (-not $text.Contains('line-1500-end') -or $text.Contains('line-1-end') -ne $KeepFirst) {
            throw "Unexpected scrollback in $Session."
        }
    } finally {
        if (-not $daemon.HasExited) {
            try { $null = Invoke-MintCommand @('daemon', 'stop') }
            finally {
                if (-not $daemon.WaitForExit(10000)) {
                    $daemon.Kill()
                    $daemon.WaitForExit()
                    throw 'Test daemon did not stop cleanly.'
                }
            }
        }
        $daemon.Dispose()
    }
}

try {
    $null = [IO.Directory]::CreateDirectory($root)
    foreach ($bad in @(
        '{',
        '{"revision":1,"font_size":16,"scrollback_lines":1000,"command":"ignored"}',
        '{"revision":1,"font_size":16,"font_size":17}',
        '{"revision":1,"font_size":"16","scrollback_lines":1000}',
        '{"revision":1,"font_size":33,"scrollback_lines":1000}',
        '{"revision":1,"font_size":16,"scrollback_lines":999}'
    )) {
        [IO.File]::WriteAllText($path, $bad)
        $rejected = $false
        try { $null = & $importer -Path $path -Profile $name } catch { $rejected = $true }
        if (-not $rejected -or (Test-Path -LiteralPath $settings)) { throw 'Unsafe defaults accepted.' }
    }
    [IO.File]::WriteAllText($path, '{"revision":1,"font_size":16,"scrollback_lines":1000}')
    # An occupied destination forces the final rename to fail.
    $null = [IO.Directory]::CreateDirectory($settings)
    $rejected = $false
    try { $null = & $importer -Path $path -Profile $name } catch { $rejected = $true }
    if (-not $rejected -or @(Get-ChildItem -LiteralPath $root -Force).Count -ne 2) {
        throw 'Failed publication left a partial file.'
    }
    [IO.Directory]::Delete($settings)
    $first = & $importer -Path $path -Profile $name
    $saved = [IO.File]::ReadAllText($settings) | ConvertFrom-Json
    if (-not $first.Created -or $first.ImportedRevision -ne 1 -or $saved.font_size -ne 16 -or
        $saved.scrollback_lines -ne 1000 -or @($saved.PSObject.Properties).Count -ne 2) {
        throw 'Wrong initial preferences.'
    }
    Test-MintScrollback 'seeded' $false

    # Simulate a personal edit including an unrelated setting. Import a new revision.
    $personal = '{"scrollback_lines":2000,"command_lenses":false}'
    [IO.File]::WriteAllText($settings, $personal)
    [IO.File]::WriteAllText($path, '{"revision":2,"font_size":18,"scrollback_lines":1100}')
    $again = & $importer -Path $path -Profile $name
    if ($again.Created -or $again.ImportedRevision -or [IO.File]::ReadAllText($settings) -cne $personal) {
        throw 'Personal preferences changed.'
    }
    Test-MintScrollback 'personal' $true
    # The optional team layer must never rewrite or infer personal choices.
    $team = & $importer -Path $path -Profile $name -Team
    if ($team.ImportedRevision -ne 2 -or [IO.File]::ReadAllText($settings) -cne $personal) {
        throw 'Team deployment touched personal preferences.'
    }
    Test-MintScrollback 'override' $true
    $published = [IO.File]::ReadAllText($team.Settings)
    [IO.File]::WriteAllText($path, '{"revision":3,"font_size":22,"scrollback_lines":3000,"shell":"invalid"}')
    $rejected = $false
    try { $null = & $importer -Path $path -Profile $name -Team } catch { $rejected = $true }
    if (-not $rejected -or [IO.File]::ReadAllText($team.Settings) -cne $published) {
        throw 'Invalid team values replaced a valid revision.'
    }
    [IO.File]::WriteAllText($settings, '{"font_size":13,"command_lenses":false}')
    Test-MintScrollback 'inherited' $false
    [IO.File]::WriteAllText($path, '{"revision":3,"font_size":17,"scrollback_lines":3000}')
    $null = & $importer -Path $path -Profile $name -Team
    Test-MintScrollback 'updated' $true
    [IO.File]::WriteAllText($team.Settings, '{"revision":4,"font_size":26,"scrollback_lines":3000,"shell":"invalid"}')
    Test-MintScrollback 'previous' $false
    $null = & $importer -Path $path -Profile $name -Team
    $backup = Join-Path $root 'mint-team-defaults.previous.json'
    if (([IO.File]::ReadAllText($backup) | ConvertFrom-Json).revision -ne 2) {
        throw 'Repair replaced the valid fallback with corrupt data.'
    }
    $saved = [IO.File]::ReadAllText($settings) | ConvertFrom-Json
    if ($saved.font_size -ne 13 -or $saved.command_lenses -ne $false -or
        $null -ne $saved.scrollback_lines) { throw 'Unrelated save materialized inherited values.' }
    Write-Output "PASS: seed, personal overrides, team upgrade and fallback after restart (PowerShell $($PSVersionTable.PSVersion))"
} finally {
    if ((Test-Path -LiteralPath $root) -and (Resolve-Path -LiteralPath $root).ProviderPath -eq $root -and
        -not (Get-Item -LiteralPath $root).LinkType) {
        Remove-Item -LiteralPath $root -Recurse -Force
    }
}
