#Requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('debug','release')][string] $Flavor='debug')
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath "$PSScriptRoot/../../..").Path
$csc=Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$out=Join-Path $root "target/$Flavor"
# Shell integration uses the adjacent console launcher to wait for interactive
# commands. Invoking the GUI executable directly lets PSReadLine resume early.
Push-Location -LiteralPath $root
try {
    $buildArgs = @('build', '--locked', '-p', 'tern-console', '--bin', 'tern-console')
    if ($Flavor -eq 'release') { $buildArgs += '--release' }
    & cargo @buildArgs
    if ($LASTEXITCODE) { throw 'Console launcher build failed.' }
    Copy-Item -LiteralPath "$out/tern-console.exe" -Destination "$out/tern.com" -Force
} finally { Pop-Location }
$flags=@('/nologo','/noconfig','/target:winexe','/platform:x64','/codepage:65001','/optimize+','/warnaserror+',
    '/r:System.dll','/r:System.Core.dll','/r:System.Windows.Forms.dll','/r:System.Drawing.dll',
    "/win32icon:$root\app\tern\assets\icon\tern.ico")
if ($Flavor -eq 'release') { $flags+='/define:MINT_RELEASE' }
& $csc @flags "/out:$out\TernMint.exe" "$PSScriptRoot\Launcher.cs"
if ($LASTEXITCODE) {throw 'Launcher build failed.'}
Get-FileHash -LiteralPath "$out\TernMint.exe" -Algorithm SHA256
