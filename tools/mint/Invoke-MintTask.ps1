#Requires -Version 5.1
# Run inside a new Tern block. The payload is JSON data, never shell source.
[CmdletBinding()]
param([Parameter(Mandatory)][string] $Payload)
$ErrorActionPreference = 'Stop'
$job = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String($Payload)) | ConvertFrom-Json
if ($PWD.ProviderPath -ne $job.root -or !(Test-Path -LiteralPath $job.root -PathType Container)) {
    throw 'Project directory changed or disappeared.'
}
$info = [Diagnostics.ProcessStartInfo]::new($job.program)
$info.WorkingDirectory = $job.root
$info.UseShellExecute = $false
# Windows PowerShell 5.1 has no ProcessStartInfo.ArgumentList. Preserve empty
# strings, embedded quotes and backslashes before a closing quote.
$quoted = foreach ($word in $job.args) {
    if ($word -and $word -notmatch '[\s"]') { $word }
    else { '"' + ($word -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
}
$info.Arguments = $quoted -join ' '
$child = [Diagnostics.Process]::Start($info)
try {
    $child.WaitForExit()
    exit $child.ExitCode
} finally {
    $child.Dispose()
}
