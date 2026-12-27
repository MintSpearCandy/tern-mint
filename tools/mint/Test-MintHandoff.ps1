#Requires -Version 5.1
# Only write Git data inside fresh test checkouts.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
foreach ($key in 'GIT_DIR','GIT_WORK_TREE','GIT_COMMON_DIR','GIT_INDEX_FILE','GIT_OBJECT_DIRECTORY','GIT_CONFIG') {
    if ([Environment]::GetEnvironmentVariable($key)) { throw "Run fixture tests without $key." }
}
$handoff = Join-Path $PSScriptRoot 'New-MintHandoff.ps1'
$base = [IO.Path]::GetTempPath()
$name = 'mint handoff ' + [guid]::NewGuid().ToString('N')
$temp = Join-Path $base $name
if (Test-Path -LiteralPath $temp) { throw 'Expected a new test folder.' }
$root = Join-Path $temp 'private project'
$lib = Join-Path $root 'Libs/core'
$app = Join-Path $root 'Components/core'
$empty = Join-Path $root 'empty'
$outside = Join-Path $temp 'private project sibling'
$output = Join-Path $temp 'report file.json'
$selection = @('lib=Libs/core', 'app=Components/core', 'blank=empty')

function Invoke-FixtureGit([string] $Folder, [string[]] $Words) {
    git.exe -C $Folder -c core.autocrlf=false -c core.hooksPath=NUL -c commit.gpgSign=false -c user.name=Fixture -c user.email=fixture@example.invalid @Words
    if ($LASTEXITCODE) { throw 'Fixture Git command failed.' }
}
function Assert-Refused([scriptblock] $Operation) {
    try { $null = & $Operation }
    catch { return }
    throw 'Expected the operation to fail.'
}
try {
    foreach ($dir in $root, $lib, $app, $empty, $outside) {
        $null = [IO.Directory]::CreateDirectory($dir)
        Invoke-FixtureGit $dir @('init','--quiet','--template=','--initial-branch=private-branch')
    }
    foreach ($dir in $lib, $app) {
        [IO.File]::WriteAllText((Join-Path $dir 'confidential.txt'), 'private body ' + (Split-Path (Split-Path $dir) -Leaf))
        Invoke-FixtureGit $dir @('add','confidential.txt')
        Invoke-FixtureGit $dir @('commit','-qm','private subject')
        Invoke-FixtureGit $dir @('remote','add','origin','https://secret.example.invalid/project')
    }
    $first = Invoke-FixtureGit $lib @('rev-parse','HEAD')
    $second = Invoke-FixtureGit $app @('rev-parse','HEAD')
    [IO.File]::AppendAllText((Join-Path $app 'confidential.txt'), 'local change')
    $index = Join-Path $app '.git/index'
    $before = (Get-FileHash -LiteralPath $index).Hash
    $preview = & $handoff -Root $root -Repository $selection
    if ($preview -match 'private|core|Libs|Components|confidential|secret|example.invalid|https|local change' -or
        $preview.Contains($temp)) { throw 'Unexpected source information in handoff.' }
    $report = $preview | ConvertFrom-Json
    $repos = $report.repositories
    if ($repos.Count -ne 3 -or ($repos.alias -join ',') -ne 'lib,app,blank' -or
        $repos[0].head -ne $first -or $repos[0].dirty -or $repos[1].head -ne $second -or !$repos[1].dirty -or
        $null -ne $repos[2].head -or $repos[2].dirty -or !$report.capturedAtUtc -or $report.PSObject.Properties['note']) {
        throw "Incorrect selection or checkout state. $preview"
    }
    if ($before -ne (Get-FileHash -LiteralPath $index).Hash -or (Test-Path -LiteralPath $output)) {
        throw 'Preview modified the Git index or created an export.'
    }
    Invoke-FixtureGit $app @('add','confidential.txt')
    [IO.File]::WriteAllText((Join-Path $empty 'private.txt'), 'untracked')
    $note = 'Review the local changes ' + [char]0x4e2d
    $saved = & $handoff -Root $root -Repository $selection -Note $note -OutFile $output
    $rows = $saved | ConvertFrom-Json
    if ($saved -cne [IO.File]::ReadAllText($output) -or $rows.note -cne $note -or
        !$rows.repositories[1].dirty -or !$rows.repositories[2].dirty) { throw 'Wrong export.' }
    Assert-Refused { & $handoff -Root $root -Repository $selection -OutFile $output }
    if ($saved -cne [IO.File]::ReadAllText($output)) { throw 'Existing report was overwritten.' }
    Assert-Refused { & $handoff -Root $root -Repository 'lib=Libs/core' -OutFile (Join-Path $root 'report.json') }
    Assert-Refused { & $handoff -Root $root -Repository 'bad=../private project sibling' }
    Assert-Refused { & $handoff -Root $root -Repository "bad=$outside" }
    Assert-Refused { & $handoff -Root $root -Repository 'bad=Libs' }
    Assert-Refused { & $handoff -Root $root -Repository 'lib=Libs/core','LIB=Components/core' }
    Assert-Refused { & $handoff -Root $root -Repository 'lib=Libs/core','same=Libs/./core' }
    $redirect = Join-Path $root 'redirect'
    $null = [IO.Directory]::CreateDirectory($redirect)
    [IO.File]::WriteAllText((Join-Path $redirect '.git'), "gitdir: $outside/.git")
    Assert-Refused { & $handoff -Root $root -Repository 'bad=redirect' }
    Invoke-FixtureGit $lib @('config','filter.local.clean','false')
    Assert-Refused { & $handoff -Root $root -Repository 'bad=Libs/core' }
    "PASS: separate roots, HEAD, staged, unstaged, untracked, unborn, redaction, export and boundaries (PowerShell $($PSVersionTable.PSVersion))"
} finally {
    if ((Test-Path -LiteralPath $temp) -and
        (Resolve-Path -LiteralPath $temp).ProviderPath -eq [IO.Path]::GetFullPath((Join-Path $base $name)) -and
        !((Get-Item -LiteralPath $temp -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
        Remove-Item -LiteralPath $temp -Recurse -Force
    }
}
