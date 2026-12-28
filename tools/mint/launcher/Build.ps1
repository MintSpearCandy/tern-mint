#Requires -Version 5.1
[CmdletBinding()]
param([ValidateSet('debug','release')][string] $Flavor='debug')
$ErrorActionPreference='Stop'
$root=(Resolve-Path -LiteralPath "$PSScriptRoot/../../..").Path
$csc=Join-Path $env:WINDIR 'Microsoft.NET/Framework64/v4.0.30319/csc.exe'
$out=Join-Path $root "target/$Flavor"
$null=[IO.Directory]::CreateDirectory($out)
$flags=@('/nologo','/noconfig','/target:winexe','/platform:x64','/codepage:65001','/optimize+','/warnaserror+',
    '/r:System.dll','/r:System.Core.dll','/r:System.Windows.Forms.dll','/r:System.Drawing.dll',
    "/win32icon:$root\app\tern\assets\icon\tern.ico")
if ($Flavor -eq 'release') { $flags+='/define:MINT_RELEASE' }
& $csc @flags "/out:$out\TernMint.exe" "$PSScriptRoot\Launcher.cs"
if ($LASTEXITCODE) {throw 'Launcher build failed.'}
Get-FileHash -LiteralPath "$out\TernMint.exe" -Algorithm SHA256
