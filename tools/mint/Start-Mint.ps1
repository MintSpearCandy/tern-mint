#Requires -Version 7.2
<#
.SYNOPSIS
Launch the Windows development build with Mint-specific settings and a separate daemon.
.EXAMPLE
./tools/mint/Start-Mint.ps1 -Profile dev -TernArgs @('--dir', 'C:\src\demo')
#>
[CmdletBinding(DefaultParameterSetName='Process')]
param(
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_-]{0,39}$')]
    [string] $Profile = 'default',
    [string] $Executable = (Join-Path $PSScriptRoot '../../target/debug/tern.exe'),
    [string[]] $TernArgs = @(),
    [Parameter(ParameterSetName='Describe')][switch] $Describe,
    [Parameter(ParameterSetName='Process')][switch] $PassThru,
    [Parameter(ParameterSetName='CLI', Mandatory)][switch] $Capture
)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This launcher requires Windows.' }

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

$binary = Get-Item -LiteralPath $Executable -ErrorAction Stop
if ($binary.PSIsContainer) { throw 'Expected a Tern executable.' }
$null = [IO.Directory]::CreateDirectory($config)
$info = [Diagnostics.ProcessStartInfo]::new($binary.FullName)
$info.UseShellExecute = $false
$info.WorkingDirectory = $PWD.ProviderPath
$info.Environment['TERN_CONFIG_DIR'] = $config
$info.Environment['TERN_DAEMON_SOCKET'] = $socket
# A command launched from a Tern pane must not inherit its routing hints.
# Direct window sockets take precedence over the daemon for file and database opens.
foreach ($key in 'TERN_PANE', 'TERN_PANE_SOCKET', 'TERN_WINDOW_KEY', 'TERN_IDENTITY',
                 'TERN_WINDOW_SOCKET', 'TERN_WINDOW_PANE') {
    $null = $info.Environment.Remove($key)
}
foreach ($arg in $TernArgs) { $info.ArgumentList.Add($arg) }
if ($Capture) {
    if (-not $TernArgs.Count) { throw 'Capture requires a CLI command.' }
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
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
