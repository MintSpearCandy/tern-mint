#Requires -Version 5.1
<#
.SYNOPSIS
Preview selected checkout revisions locally. Nothing is sent.
.EXAMPLE
./tools/mint/New-MintHandoff.ps1 -Root ./demo -Repository 'lib=Libs/core','app=Components/core'
.EXAMPLE
./tools/mint/New-MintHandoff.ps1 -Root ./demo -Repository 'app=.' -OutFile ./review.json
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string] $Root,
    [Parameter(Mandatory)][ValidateCount(1,64)][string[]] $Repository,
    [ValidateLength(1,1000)][string] $Note,
    [string] $OutFile
)
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'Windows required.' }

function Get-LocalPath([string] $Path) {
    $full = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Path)
    if ($full -notmatch '\A[A-Za-z]:[\\/]' -or $full.Substring(2).Contains(':') -or
        [IO.DriveInfo]::new($full.Substring(0,3)).DriveType -ne [IO.DriveType]::Fixed) {
        throw 'Use a local fixed drive.'
    }
    return [IO.Path]::GetFullPath($full)
}

function Assert-PlainPath([string] $Path) {
    while ($Path) {
        $item = Get-Item -LiteralPath $Path -Force
        if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw 'Linked paths are not supported.'
        }
        $Path = [IO.Path]::GetDirectoryName($Path)
    }
}

function Test-InProject([string] $Path) {
    return $Path -eq $project -or $Path.StartsWith($prefix, [StringComparison]::OrdinalIgnoreCase)
}

function Read-Pointer([string] $File, [string] $Base, [string] $Leader) {
    Assert-PlainPath $File
    if ((Get-Item -LiteralPath $File -Force).Length -gt 4096) { throw 'Invalid Git pointer.' }
    $line = [IO.File]::ReadAllText($File).TrimEnd([char]13,[char]10)
    if (!$line.StartsWith($Leader, [StringComparison]::Ordinal) -or $line.Length -eq $Leader.Length) {
        throw 'Invalid Git pointer.'
    }
    $dir = Get-LocalPath ([IO.Path]::Combine($Base, $line.Substring($Leader.Length)))
    if (!(Test-InProject $dir) -or ![IO.Directory]::Exists($dir)) {
        throw 'Git metadata must stay inside the project.'
    }
    Assert-PlainPath $dir
    return $dir
}

function Read-Git([string] $Checkout, [string] $Metadata, [string] $Command) {
    $info = [Diagnostics.ProcessStartInfo]::new($git)
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.WorkingDirectory = $Checkout
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Arguments = '--no-optional-locks -c core.fsmonitor=false -c core.hooksPath=NUL -c protocol.allow=never ' + $Command
    # Ignore inherited Git routing, alternate indexes, config overrides and tracing.
    foreach ($key in @($info.EnvironmentVariables.Keys)) {
        if ($key -like 'GIT_*') { $info.EnvironmentVariables.Remove($key) }
    }
    $info.EnvironmentVariables['GIT_DIR'] = $Metadata
    $info.EnvironmentVariables['GIT_WORK_TREE'] = $Checkout
    $info.EnvironmentVariables['GIT_NO_LAZY_FETCH'] = '1'
    $info.EnvironmentVariables['GIT_TERMINAL_PROMPT'] = '0'
    $info.EnvironmentVariables['GIT_CONFIG_NOSYSTEM'] = '1'
    $info.EnvironmentVariables['GIT_CONFIG_GLOBAL'] = 'NUL'
    $process = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $null = $process.StandardError.ReadToEndAsync()
        if (!$process.WaitForExit(30000)) {
            $process.Kill()
            throw 'Git inspection timed out.'
        }
        if ($process.ExitCode) { throw 'Cannot read the selected Git checkout.' }
        return $stdout.GetAwaiter().GetResult()
    } finally { $process.Dispose() }
}

function Get-Snapshot([string] $Checkout, [string] $Alias) {
    Assert-PlainPath $Checkout
    $marker = Join-Path $Checkout '.git'
    if (![IO.Directory]::Exists($Checkout) -or !(Test-Path -LiteralPath $marker)) {
        throw 'Select a checkout root with its own Git marker.'
    }
    Assert-PlainPath $marker
    $metadata = if ([IO.File]::Exists($marker)) {
        Read-Pointer $marker $Checkout 'gitdir: '
    } else { $marker }
    $pointer = Join-Path $metadata 'commondir'
    $common = if ([IO.File]::Exists($pointer)) { Read-Pointer $pointer $metadata '' } else { $metadata }
    foreach ($file in (Join-Path $metadata 'HEAD'), (Join-Path $common 'config')) {
        Assert-PlainPath $file
    }
    # Do not run checkout-defined clean filters or follow config includes.
    $config = Read-Git $Checkout $metadata 'config --local --no-includes --name-only --list'
    if ($config -match '(?im)^(filter\.|include(if)?\.|extensions\.worktreeconfig\r?$)') {
        throw 'Unsupported checkout filters, config includes or worktree settings.'
    }
    $status = Read-Git $Checkout $metadata 'status --porcelain=v2 --branch --no-ahead-behind --no-renames --untracked-files=normal --ignore-submodules=dirty'
    if ($status -cnotmatch '\A# branch\.oid ([0-9a-f]{40}|[0-9a-f]{64}|\(initial\))\r?\n') {
        throw 'Missing Git revision.'
    }
    $head = $null
    if ($Matches[1] -ne '(initial)') { $head = $Matches[1] }
    [pscustomobject]@{
        alias = $Alias
        head = $head
        dirty = $status -cmatch '(?m)^[12u?] '
    }
}

$git = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
$project = Get-LocalPath $Root
Assert-PlainPath $project
if (![IO.Directory]::Exists($project)) { throw 'Expected a project directory.' }
$prefix = $project.TrimEnd('\') + '\'
$names = @{}
$roots = @{}
$rows = foreach ($selection in $Repository) {
    $alias, $relative = $selection -split '=', 2
    if ($alias -cnotmatch '\A[A-Za-z][A-Za-z0-9_-]{0,47}\z' -or $names.ContainsKey($alias)) {
        throw 'Use unique aliases starting with a letter.'
    }
    if ([string]::IsNullOrWhiteSpace($relative) -or [IO.Path]::IsPathRooted($relative) -or
        $relative.Contains(':') -or ($relative -split '[\\/]') -contains '..') {
        throw 'Use relative checkout paths inside the project.'
    }
    $path = Get-LocalPath ([IO.Path]::Combine($project, $relative))
    if (!(Test-InProject $path) -or $roots.ContainsKey($path.TrimEnd('\'))) {
        throw 'Select each checkout inside the project only once.'
    }
    $names[$alias] = $true
    $roots[$path.TrimEnd('\')] = $true
    Get-Snapshot $path $alias
}
$result = [ordered]@{
    format = 1
    capturedAtUtc = [DateTime]::UtcNow.ToString('o')
    repositories = @($rows)
}
if ($PSBoundParameters.ContainsKey('Note')) { $result.note = $Note }
$json = ConvertTo-Json -InputObject $result -Depth 4
if ($PSBoundParameters.ContainsKey('OutFile')) {
    $output = Get-LocalPath $OutFile
    if ((Test-InProject $output) -or [IO.Path]::GetExtension($output) -ne '.json' -or
        $output -match '[\\/]\.git[\\/]|[\\/](CON|PRN|AUX|NUL|COM\d|LPT\d)\.') {
        throw 'Choose a new JSON file outside the project.'
    }
    Assert-PlainPath ([IO.Path]::GetDirectoryName($output))
    $bytes = [Text.UTF8Encoding]::new($false).GetBytes($json)
    $stream = [IO.File]::Open($output, 'CreateNew', 'Write', 'None')
    try { $stream.Write($bytes, 0, $bytes.Length) } finally { $stream.Dispose() }
}
$json
