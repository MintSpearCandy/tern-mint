#Requires -Version 5.1
param([Parameter(Mandatory)]$Desktop, [Parameter(Mandatory)]$Binary, [Parameter(Mandatory)]$Catalog, [ValidateRange(1,32)][int]$Count=16)
$ErrorActionPreference = 'Stop'
$tools = Join-Path $Desktop 'tools/mint'
$launch = Join-Path $tools 'Start-Mint.ps1'
$open = Join-Path $tools 'Open-MintProject.ps1'
$id = 'flow-' + [guid]::NewGuid().ToString('N')
$desc = & $launch -Describe -Profile $id
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$folder = Join-Path $base "$($desc.Level)-$id"
if ($folder -ne $desc.Config -or (Test-Path -LiteralPath $folder)) { throw 'Expected a fresh test profile.' }
$project = Join-Path $folder 'test.json'
$root = Join-Path $folder 'local checkout'
$daemon = $null
function Invoke-FlowCli([string[]]$Words) { & $launch -Capture -Profile $id -TernArgs $Words }
function Invoke-FlowTask($Name, $Marker) {
    $result = & $open -Project $project -Profile $id -Task $Name
    if ($result.SessionId -ne $session.SessionId -or $result.BlockId -eq $session.BlockId) {
        throw 'Unexpected task target.'
    }
    $until = [DateTime]::UtcNow.AddSeconds(35)
    do {
        Start-Sleep -Milliseconds 250
        $lines = Invoke-FlowCli @('capture', $result.BlockId, '--scrollback')
        if ($lines.Contains($Marker)) { return }
    } while ([DateTime]::UtcNow -lt $until)
    throw "Missing $Name task output. $lines"
}
try {
    $null = New-Item -ItemType Directory -Path $root
    $defaults = Join-Path $folder 'seed.json'
    '{"revision":1,"font_size":15,"scrollback_lines":3000}' | Set-Content $defaults -Encoding ASCII
    $seed = & "$tools/Import-MintDefaults.ps1" -Path $defaults -Profile $id
    if (!$seed.Created) { throw 'Profile was not seeded.' }
    foreach ($part in '.', 'Libs/driver', 'Components/app') {
        git init -q (Join-Path $root $part)
        if ($LASTEXITCODE) { throw 'Cannot prepare test repository.' }
    }
    $sample = Join-Path $root 'Components/app/sample.py'
    [IO.File]::WriteAllText($sample, "result = 6 * 7`n", [Text.Encoding]::ASCII)
    $header = Join-Path $root 'Libs/driver/device.h'
    [IO.File]::WriteAllText($header, "#define LED 1`n", [Text.Encoding]::ASCII)
    $plan = Join-Path $folder 'selection.json'
    @{root=$root; directory='project-build'; task='check'; files=@('Components/app/sample.py','Libs/driver/device.h')} |
        ConvertTo-Json | Set-Content -LiteralPath $plan -Encoding UTF8
    $preview = & $Binary $Catalog one put-tree $plan | ConvertFrom-Json
    if ($LASTEXITCODE -or $preview.files.Count -ne 2 -or $preview.approval -notmatch '^[0-9a-f]{64}$') {
        throw 'Cannot preview the fixture upload.'
    }
    $fleet = foreach ($i in 0..($Count-1)) {
        @{name="watch-$i"; program=$Binary; args=@($Catalog,"node-$i",'run','stream')}
    }
    @{root=$root; session='lab'; tasks=@($fleet) + @(
        @{name='upload'; program=$Binary; args=@($Catalog,'one','put',$sample,'sample.py')},
        @{name='compile'; program=$Binary; args=@($Catalog,'one','run','verify')},
        @{name='sync'; program=$Binary; args=@($Catalog,'one','put-tree',$plan,'--apply',$preview.approval)}
    )} | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 $project
    $daemon = & $launch -Profile $id -TernArgs daemon -PassThru
    $until = [DateTime]::UtcNow.AddSeconds(25)
    while ($true) {
        try { $null = Invoke-FlowCli @('ls','--json'); break }
        catch { if ($daemon.HasExited -or [DateTime]::UtcNow -gt $until) { throw } }
        Start-Sleep -Milliseconds 200
    }
    $session = & $open -Project $project -Profile $id
    Invoke-FlowTask 'upload' 'Uploaded 15 bytes'
    Invoke-FlowTask 'compile' 'MINT-COMPILE-PASSED'
    Invoke-FlowTask 'sync' 'TREE-COMPILE-PASSED'
    "PASS: project task synced two repositories before remote syntax check"
    "PASS: profile, local project, SFTP of uncommitted source, remote syntax check, block capture"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $blocks = foreach ($i in 0..($Count-1)) {
        $started = & $open -Project $project -Profile $id -Task "watch-$i"
        if ($started.SessionId -ne $session.SessionId) { throw 'Wrong SSH task session.' }
        $started.BlockId
    }
    if (@($blocks | Sort-Object -Unique).Count -ne $Count) { throw 'Block reuse during SSH burst.' }
    $until = [DateTime]::UtcNow.AddSeconds(45)
    foreach ($block in $blocks) {
        do {
            if ([DateTime]::UtcNow -ge $until) { throw "Missing SSH task output on $block" }
            $lines = Invoke-FlowCli @('capture', $block, '--scrollback')
            if ($lines.Contains('frame-0511')) { break }
            Start-Sleep -Milliseconds 200
        } while ($true)
        $frames = [regex]::Matches($lines, 'frame-(\d{4})') | ForEach-Object { [int]$_.Groups[1].Value }
        if (($frames -join ',') -ne ((0..511) -join ',')) { throw "Dropped or reordered frames on $block" }
    }
    $daemon.Refresh()
    "PASS: $Count concurrent SSH blocks x 512 frames, launch and capture $($timer.ElapsedMilliseconds)ms, daemon $([math]::Round($daemon.WorkingSet64/1MB,1)) MiB"
} finally {
    if ($daemon -and !$daemon.HasExited) {
        try { $null = Invoke-FlowCli @('daemon','stop') } catch { Write-Warning 'Daemon stop failed.' }
        if (!$daemon.WaitForExit(10000)) { $daemon.Kill(); $daemon.WaitForExit() }
    }
    if ($daemon) { $daemon.Dispose() }
    if ((Test-Path -LiteralPath $folder) -and (Resolve-Path -LiteralPath $folder).ProviderPath -eq $folder -and
        !((Get-Item -LiteralPath $folder).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}
