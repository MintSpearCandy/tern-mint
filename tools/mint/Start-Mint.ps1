#Requires -Version 5.1
<#
.SYNOPSIS
Launch a Windows desktop build with Mint-specific settings and a separate daemon.
.EXAMPLE
./tools/mint/Start-Mint.ps1 -Profile dev -TernArgs @('--dir', 'C:\src\demo')
#>
[CmdletBinding(DefaultParameterSetName='Process')]
param(
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_-]{0,39}$')]
    [string] $Profile = 'default',
    [string] $Executable,
    [string[]] $TernArgs = @(),
    [Parameter(ParameterSetName='Describe')][switch] $Describe,
    [Parameter(ParameterSetName='Process')][switch] $PassThru,
    [Parameter(ParameterSetName='CLI', Mandatory)][switch] $Capture
)

$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) {
    throw 'This launcher requires Windows.'
}

$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
$level = if ($principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    'admin'
} else {
    'user'
}
$name = $Profile.ToLowerInvariant()
$local = [Environment]::GetFolderPath('LocalApplicationData')
if (-not $local) { throw 'Cannot resolve the local application data folder.' }
$config = Join-Path $local "TernMint/Profiles/$level-$name"
$socket = "\\.\pipe\ternmint-$($identity.User.Value)-$level-$name"
if ($Describe) {
    return [pscustomobject]@{ Profile = $name; Level = $level; Config = $config; Socket = $socket }
}

# Windows PowerShell -File may not set PSScriptRoot until after parameter binding.
if (-not $PSBoundParameters.ContainsKey('Executable')) {
    $package = Join-Path $PSScriptRoot '../../mint-package.json'
    $flavor = 'debug'
    if (Test-Path -LiteralPath $package -PathType Leaf) {
        $record = Get-Content -LiteralPath $package -Raw -Encoding UTF8 | ConvertFrom-Json
        if ($record.profile -ceq 'release') { $flavor = 'release' }
        elseif ($record.profile -cne 'dev') { throw 'Unrecognized Mint package profile.' }
    }
    $Executable = Join-Path $PSScriptRoot "../../target/$flavor/tern.exe"
}
if ($Capture -and -not $TernArgs.Count) { throw 'Capture requires a CLI command.' }
if (-not (Test-Path -LiteralPath $Executable -PathType Leaf)) {
    throw "Cannot find $Executable. Build from the checkout root with: cargo build --locked -p tern --bin tern"
}
$binary = Get-Item -LiteralPath $Executable -ErrorAction Stop
$null = [IO.Directory]::CreateDirectory($config)
$info = [Diagnostics.ProcessStartInfo]::new($binary.FullName)
$info.UseShellExecute = $false
$info.EnvironmentVariables['TERN_MINT'] = '1'
$info.WorkingDirectory = $PWD.ProviderPath
$info.EnvironmentVariables['TERN_CONFIG_DIR'] = $config
$info.EnvironmentVariables['TERN_DAEMON_SOCKET'] = $socket
# A command launched from a Tern pane must not inherit its routing hints.
# Direct window sockets take precedence over the daemon for file and database opens.
foreach ($key in 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY',
                 'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE') {
    $null = $info.EnvironmentVariables.Remove($key)
}
if ($info.PSObject.Properties['ArgumentList']) {
    foreach ($arg in $TernArgs) { $info.ArgumentList.Add($arg) }
} else {
    # .NET Framework has only a command line string. Quote each Windows
    # argument, doubling backslashes before embedded and closing quotes.
    $quoted = foreach ($arg in $TernArgs) {
        '"' + ($arg -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"'
    }
    $info.Arguments = $quoted -join ' '
}
if ($Capture) {
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.StandardErrorEncoding = [Text.Encoding]::UTF8
    $info.CreateNoWindow = $true
}
$child = [Diagnostics.Process]::Start($info)
if ($PassThru) { return $child }
try {
    if ($Capture) {
        $stdout = $child.StandardOutput.ReadToEndAsync()
        $stderr = $child.StandardError.ReadToEndAsync()
        if (-not $child.WaitForExit(20000)) {
            $child.Kill()
            throw 'CLI command timed out.'
        }
        if ($child.ExitCode -ne 0) { throw $stderr.GetAwaiter().GetResult() }
        return $stdout.GetAwaiter().GetResult()
    }
} finally {
    $child.Dispose()
}
