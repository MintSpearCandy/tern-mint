#Requires -Version 5.1
<#
.SYNOPSIS
Start a fresh Mint window with a WebView2 data directory inside its profile.
.EXAMPLE
./tools/mint/Start-MintWebWindow.ps1 -Profile dev
#>
[CmdletBinding()]
param(
    [string] $Profile = 'default',
    [string] $Executable,
    [switch] $PassThru,
    [Parameter(DontShow)][ValidateRange(1, 65535)][int] $FixturePort
)
$ErrorActionPreference = 'Stop'
$launcher = Join-Path $PSScriptRoot 'Start-Mint.ps1'
$options = @{ Profile = $Profile }
if ($PSBoundParameters.ContainsKey('Executable')) { $options.Executable = $Executable }
$info = & $launcher @options -Describe
if ($FixturePort -and $info.Profile -cnotmatch '\Aqa-[0-9a-f]{32}\z') {
    throw 'The test control endpoint requires an isolated fixture profile.'
}
$store = Join-Path $info.Config 'WebView2'
foreach ($path in $info.Config, $store) {
    if ((Test-Path -LiteralPath $path) -and
        ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        throw 'Refusing a linked WebView2 profile.'
    }
}
# Environment options apply at process launch only. A running window cannot
# be switched to a different data store by forwarding another launch to it.
$existing = $null
try { $existing = & $launcher @options -TernArgs @('inspect', '--json') -Capture | ConvertFrom-Json }
catch { Write-Verbose 'No running daemon answered the profile query.' }
if ($existing.clients | Where-Object kind -EQ 'window') {
    throw 'This profile already has a window. Choose another profile or use the existing window.'
}
$oldEngine = $env:STENCIL_WEBKIT
$oldData = $env:WEBVIEW2_USER_DATA_FOLDER
$oldFlags = $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS
try {
    $env:STENCIL_WEBKIT = 'webview2'
    $env:WEBVIEW2_USER_DATA_FOLDER = $store
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $null
    if ($FixturePort) {
        # The local regression uses Tern's control protocol, never a Chromium
        # debugging socket. Deny network resolution outside the loopback site.
        $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = '--disable-background-networking --disable-component-update --disable-sync --disable-breakpad --proxy-server=http://127.0.0.1:1 --proxy-bypass-list=127.0.0.1 --host-resolver-rules="MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"'
        $options.TernArgs = @('--control', $FixturePort, '--dir', $info.Config)
    }
    & $launcher @options -PassThru:$PassThru
} finally {
    $env:STENCIL_WEBKIT = $oldEngine
    $env:WEBVIEW2_USER_DATA_FOLDER = $oldData
    $env:WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS = $oldFlags
}
