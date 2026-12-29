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
            'tools/mint/migration.md', 'tools/mint/blocks/mint_review.py', 'tools/mint/blocks/mint_tool.py',
            'examples/Start-MintPanel.ps1', 'examples/mint_panel.py', 'examples/panels.md',
            'examples/workbench.json', 'examples/workbench.py', 'tools/mint/workbench.json',
            'tools/mint/blocks/mint_panel.json', 'tools/mint/blocks/mint_toolbox.json') {
        Add-FixtureFile $name
    }
    $kit | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding UTF8
    if ((& $check -Directory $folder).Commit -ne $kit.commit) { throw 'Current kit rejected.' }
    # A user's unlisted JSON still fails normal package integrity checks.
    # It is neither a retired executable nor a file for the verifier to remove.
    $private = 'private/workbench.json'
    Add-FixtureFile $private
    $digest = $kit.files[$private]
    $kit.files.Remove($private)
    Test-RejectedKit "Unexpected package file $private.*"
    $kit.files[$private] = $digest
    Add-FixtureFile 'Start-TernMint.ps1'
    $kit.files.Remove('Start-TernMint.ps1')
    Test-RejectedKit '*Start-TernMint.ps1*'
    Remove-Item -LiteralPath (Join-Path $folder 'Start-TernMint.ps1')
    foreach ($name in 'tools/mint/Start-MintPanel.ps1', 'tools/mint/panels.md', 'tools/mint/transfer.md',
            'tools/mint/blocks/mint_panel.py', 'tools/mint/blocks/mint_runtime.py', 'tools/mint/blocks/mint_catalog.py',
            'tools/mint/blocks/mint_snippets.py', 'tools/mint/blocks/mint_toolbox.py', 'tools/mint/blocks/mint_transfer.py',
            'tools/mint/blocks/workbench.py', 'tools/mint/workbench.md', 'tools/mint/Start-MintWorkbench.ps1') {
        Add-FixtureFile $name
        Test-RejectedKit "Retired Mint file at $name.*"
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
    # A portable kit uses one build flavor for every executable, including
    # the terminal console launcher and all three transport/script helpers.
    $kit.profile = 'release'
    $kit.version = '0.2.0-rc.1'
    $kit.surface = @{conptyVersion = '1.24.260710001'; nugetSha256 = 'a' * 64}
    Test-RejectedKit 'Mixed development*'
    foreach ($name in 'target/debug/tern.exe','target/debug/tern.com','tools/mint/PILOT.md') {
        Remove-Item -LiteralPath (Join-Path $folder $name)
        $kit.files.Remove($name)
    }
    foreach ($name in 'target/release/tern.exe','target/release/tern.com','TernMint.exe',
            'target/release/OpenConsole.exe','target/release/conpty.dll','tools/mint/PORTABLE.md',
            'tools/mint/ssh/target/release/mint-ssh.exe','tools/mint/luau/target/release/mint-luau.exe',
            'tools/mint/device/target/release/mint-device.exe','tools/mint/blocks/mint_block.py',
            'tools/mint/blocks/mint_job.py','tools/mint/blocks/mint_rpc.py','tools/mint/blocks/mint_display.py','tools/mint/blocks/mint_text.py','tools/mint/blocks/mint_run.py',
            'tools/mint/blocks/mint_report.py', 'tools/mint/blocks/report.json', 'tools/mint/blocks/report.md',
            'tools/mint/blocks/sandbox.json', 'tools/mint/blocks/sandbox.luau',
            'tools/mint/blocks/detail-python.json', 'tools/mint/blocks/detail.py',
            'tools/mint/blocks/detail-luau.json', 'tools/mint/blocks/detail.luau',
            'tools/build/conpty/LICENSE','tools/build/conpty/NOTICE.md','tools/build/conpty/terminal-NOTICE.md',
            'sdk/python/src/tern_sdk/__init__.py') {
        Add-FixtureFile $name
    }
    Test-RejectedKit 'Missing manifest entry for THIRD-PARTY-MINT.txt*'
    Add-FixtureFile 'THIRD-PARTY-MINT.txt'
    $kit | ConvertTo-Json | Set-Content -LiteralPath $manifest -Encoding UTF8
    if ((& $check -Directory $folder).Tree -ne $kit.tree) { throw 'Portable fixture rejected.' }
    $example = 'tools/mint/blocks/detail.luau'
    $exampleDigest = $kit.files[$example]
    $kit.files.Remove($example)
    Test-RejectedKit 'Missing manifest entry for tools/mint/blocks/detail.luau*'
    $kit.files[$example] = $exampleDigest
    $receiver = 'tools/mint/blocks/mint_report.py'
    $receiverDigest = $kit.files[$receiver]
    $kit.files.Remove($receiver)
    Test-RejectedKit 'Missing manifest entry for tools/mint/blocks/mint_report.py*'
    $kit.files[$receiver] = $receiverDigest
    $kit.version = '0.2.0-rc.1/..'
    Test-RejectedKit 'Invalid portable version*'
    $kit.version = '0.2.0-RC.1'
    Test-RejectedKit 'Invalid portable version*'
    $kit.version = '0.2.0'
    $kit.surface.conptyVersion = 'unknown'
    Test-RejectedKit 'Invalid portable version*'
    $kit.surface.conptyVersion = '1.24.260710001'
    $kit.files.Remove('tools/mint/device/target/release/mint-device.exe')
    Test-RejectedKit 'Missing manifest entry for tools/mint/device/*'
    if ((Get-FileHash -LiteralPath (Join-Path $folder $private)).Hash -ne $digest) {
        throw 'Package verification modified a private catalog.'
    }
} finally {
    if ([IO.Path]::GetDirectoryName($folder) -eq $parent) {
        Remove-Item -LiteralPath $folder -Recurse -Force
    }
}
