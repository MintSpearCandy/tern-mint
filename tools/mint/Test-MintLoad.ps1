#Requires -Version 5.1
# Measure CLI round trips, not keystroke-to-paint latency.
[CmdletBinding()]
param([ValidateRange(1,32)][int]$Count=16,[ValidateRange(1,10)][int]$Rounds=2,[string]$Executable)
$ErrorActionPreference='Stop'
$name = 'load-' + [guid]::NewGuid().ToString('N')
$launch = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$options = @{Profile=$name}
if ($Executable) { $options.Executable=$Executable }
$desc = & $launch @options -Describe
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'TernMint/Profiles'
$folder = Join-Path $base "$($desc.Level)-$name"
if ($desc.Config -ne $folder -or (Test-Path -LiteralPath $folder)) { throw 'Expected a clean test profile.' }
function Invoke-LoadCli([string[]]$Words) { & $launch @options -Capture -TernArgs $Words }
function Get-LoadSessions { (Invoke-LoadCli @('ls','--json') | ConvertFrom-Json).sessions }
$daemon = $null
try {
    $daemon = & $launch @options -PassThru -TernArgs daemon
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    while ($true) {
        try { $existing = @(Get-LoadSessions); break }
        catch { if ($daemon.HasExited -or [DateTime]::UtcNow -ge $deadline) { throw } }
        Start-Sleep -Milliseconds 200
    }
    if ($existing.Count) { throw 'Unexpected sessions.' }
    # Leave an idle session so closing the last workload does not open a replacement terminal.
    $idle = Invoke-LoadCli @('new','session','idle','--json') | ConvertFrom-Json
    for ($round=1; $round -le $Rounds; $round++) {
        $timer = [Diagnostics.Stopwatch]::StartNew()
        $blocks = foreach ($n in 1..$Count) {
            $resp = Invoke-LoadCli @('new','session',"load-$round-$n",'--json','--','cmd.exe','/D','/Q') | ConvertFrom-Json
            if (!$resp.block -or !$resp.session) { throw 'Missing launch result.' }
            $resp
        }
        $createMs = $timer.ElapsedMilliseconds
        if (@(Get-LoadSessions).Count -ne ($Count+1)) { throw 'Session count mismatch.' }
        $samples = foreach ($block in $blocks) {
            $watch = [Diagnostics.Stopwatch]::StartNew()
            $tag = [guid]::NewGuid().ToString('N').Substring(0,12)
            $null = Invoke-LoadCli @('send',$block.block,'text',"for /L %i in (1,1,256) do @echo $tag-%i")
            $null = Invoke-LoadCli @('send',$block.block,'keys','Enter')
            do {
                if ($watch.Elapsed.TotalSeconds -gt 20) { throw "Timeout at $($block.block)" }
                $text = Invoke-LoadCli @('capture',$block.block,'--scrollback')
            } until ($text.Contains("$tag-256"))
            $frames = [regex]::Matches($text, "$tag-(\d+)") | ForEach-Object { [int]$_.Groups[1].Value }
            if (($frames -join ',') -ne ((1..256) -join ',')) { throw 'Missing or reordered output.' }
            $watch.ElapsedMilliseconds
        }
        $daemon.Refresh()
        $rss = [Math]::Round($daemon.WorkingSet64 / 1MB, 1)
        $handles = $daemon.HandleCount
        foreach ($block in $blocks) { $null = Invoke-LoadCli @('kill','session',$block.session) }
        $until = [DateTime]::UtcNow.AddSeconds(10)
        while (@(Get-LoadSessions | Where-Object id -ne $idle.session).Count) {
            if ([DateTime]::UtcNow -gt $until) { throw 'Session cleanup failed.' }
            Start-Sleep -Milliseconds 100
        }
        if ($daemon.HasExited) { throw 'Daemon exited unexpectedly.' }
        $samples = @($samples | Sort-Object)
        $p95 = $samples[[Math]::Ceiling(0.95*$Count)-1]
        "PASS: round=$round sessions=$Count framesPerSession=256 createMs=$createMs sendCaptureP95ms=$p95 daemonMiB=$rss handles=$handles"
    }
} finally {
    if ($daemon -and !$daemon.HasExited) {
        try { $null = Invoke-LoadCli @('daemon','stop') } catch { Write-Warning 'Daemon stop failed.' }
        if (!$daemon.WaitForExit(10000)) { $daemon.Kill(); $daemon.WaitForExit() }
    }
    if ($daemon) { $daemon.Dispose() }
    if ((Test-Path -LiteralPath $folder) -and (Resolve-Path -LiteralPath $folder).ProviderPath -eq $folder -and
        !((Get-Item -LiteralPath $folder).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}
