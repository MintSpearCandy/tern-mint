#Requires -Version 5.1
# Verify extracted kits without executing a launcher or touching a profile.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
$check = Join-Path $PSScriptRoot 'Test-MintPackage.ps1'
$parent = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../target'))
$folder = Join-Path $parent ("upgrade-" + [guid]::NewGuid().ToString('N'))
$manifest = Join-Path $folder 'mint-package.json'
$kit = @{
    format = 1; profile = 'dev'; target = 'x86_64-pc-windows-msvc'
    commit = 'a' * 40; tree = 'b' * 40; files = @{}
}
function Add-FixtureFile([string] $Name) {
    $path = Join-Path $folder $Name
    $null = [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($path))
    [IO.File]::WriteAllText($path, 'fixture')
    $kit.files[$Name] = (Get-FileHash -LiteralPath $path).Hash
}
function Test-RejectedKit([string] $Reason) {
    $kit | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding UTF8
    try { & $check -Directory $folder }
    catch {
        if ($_.Exception.Message -notlike $Reason) { throw }
        return
    }
    throw "Unexpectedly accepted kit: $Reason"
}
$null = New-Item -Path $folder -ItemType Directory
try {
    foreach ($name in 'target/debug/tern.exe', 'target/debug/tern.com', 'tools/mint/Start-Mint.ps1',
            'tools/mint/Test-MintPackage.ps1', 'tools/mint/PILOT.md', 'LICENSE', 'THIRD-PARTY-NOTICES.txt',
            'tools/mint/Start-MintPanel.ps1', 'tools/mint/blocks/mint_panel.py', 'tools/mint/blocks/mint_runtime.py',
            'examples/workbench.json', 'examples/workbench.py') {
        Add-FixtureFile $name
    }
    $kit | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding UTF8
    if ((& $check -Directory $folder).Commit -ne $kit.commit) { throw 'Current kit rejected.' }
    Add-FixtureFile 'Start-TernMint.ps1'
    $kit.files.Remove('Start-TernMint.ps1')
    Test-RejectedKit '*Start-TernMint.ps1*'
    Remove-Item -LiteralPath (Join-Path $folder 'Start-TernMint.ps1')
    foreach ($name in 'tools/mint/blocks/workbench.py', 'tools/mint/workbench.md', 'tools/mint/Start-MintWorkbench.ps1') {
        Add-FixtureFile $name
        Test-RejectedKit "*$name*"
        if ($name -eq 'tools/mint/Start-MintWorkbench.ps1') {
            $kit.profile = 'release'
            $kit.version = '0.1.0'
            Test-RejectedKit '*0.1.0*'
        }
        if ((Get-FileHash -LiteralPath (Join-Path $folder $name)).Hash -ne $kit.files[$name]) {
            throw 'Package verification modified a legacy file.'
        }
        Remove-Item -LiteralPath (Join-Path $folder $name)
        $kit.files.Remove($name)
    }
} finally {
    if ([IO.Path]::GetDirectoryName($folder) -eq $parent) {
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}
