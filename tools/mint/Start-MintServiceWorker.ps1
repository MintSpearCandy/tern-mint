#Requires -Version 5.1
# One hidden worker per live service. Only this process owns the job handle.
[CmdletBinding()]
param([Parameter(Mandatory)][string] $RunDirectory)
$ErrorActionPreference = 'Stop'
try {
    $request = [IO.File]::ReadAllText((Join-Path $RunDirectory 'request.json')) | ConvertFrom-Json
    # Join before spawning so even immediate descendants inherit the job.
    # Windows closes the sole, non-inheritable handle when this worker exits,
    # including after a crash. No subsequent controller needs to kill by PID.
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;

public static class MintServiceJob {
    [StructLayout(LayoutKind.Sequential)]
    struct Limits {
        public long ProcessTime, JobTime;
        public uint Flags;
        public UIntPtr MinSet, MaxSet;
        public uint MaxProcesses;
        public UIntPtr Affinity;
        public uint Priority, Scheduling;
        public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
        public UIntPtr ProcessMemory, JobMemory, PeakProcess, PeakJob;
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr CreateJobObject(IntPtr security, string name);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool SetInformationJobObject(IntPtr job, int type, ref Limits limits, int size);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
    [DllImport("kernel32.dll")]
    static extern IntPtr GetCurrentProcess();
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetExitCodeProcess(IntPtr process, out int code);

    public static int ExitCode(IntPtr process) {
        int code;
        if (!GetExitCodeProcess(process, out code))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        return code;
    }

    public static void Join() {
        var job = CreateJobObject(IntPtr.Zero, null);
        var limits = new Limits { Flags = 0x2000 }; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        const int ExtendedLimits = 9;
        if (job == IntPtr.Zero ||
            !SetInformationJobObject(job, ExtendedLimits, ref limits, Marshal.SizeOf(limits)) ||
            !AssignProcessToJobObject(job, GetCurrentProcess()))
            throw new Win32Exception(Marshal.GetLastWin32Error());
    }
}
'@
    [MintServiceJob]::Join()
    $launch = @{
        FilePath = $request.Program
        WorkingDirectory = $request.Cwd
        RedirectStandardOutput = Join-Path $RunDirectory "service-$($request.Log).out.log"
        RedirectStandardError = Join-Path $RunDirectory "service-$($request.Log).err.log"
        WindowStyle = 'Hidden'
        PassThru = $true
    }
    # Start-Process joins its argument list with spaces on Windows PowerShell.
    # Quote Windows argv explicitly, including empty words and trailing slashes.
    $quoted = foreach ($word in $request.Arguments) {
        if ($word -and $word -notmatch '[\s"]') { $word }
        else { '"' + ($word -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
    }
    if ($quoted) { $launch.ArgumentList = $quoted -join ' ' }
    $child = Start-Process @launch
    # Windows PowerShell can return a null ExitCode after WaitForExit.
    # Keep the original handle so the OS can supply the real exit status.
    $processHandle = $child.Handle
    $state = @{
        Worker = $PID
        WorkerTime = [Diagnostics.Process]::GetCurrentProcess().StartTime.ToUniversalTime().Ticks
        ProcessId = $child.Id
        ProcessTime = $child.StartTime.ToUniversalTime().Ticks
    }
    $pending = Join-Path $RunDirectory 'started.tmp'
    [IO.File]::WriteAllText($pending, ($state | ConvertTo-Json))
    [IO.File]::Move($pending, (Join-Path $RunDirectory 'started.json'))
    $stop = Join-Path $RunDirectory 'stop'
    $ack = Join-Path $RunDirectory 'accepted'
    $deadline = [DateTime]::UtcNow.AddSeconds(30)
    $accepted = $false
    while (!$child.WaitForExit(150)) {
        if ([IO.File]::Exists($stop)) { return }
        if (!$accepted) {
            $accepted = [IO.File]::Exists($ack)
            if (!$accepted -and [DateTime]::UtcNow -gt $deadline) { throw 'Controller disconnected.' }
        }
    }
    $pending = Join-Path $RunDirectory 'exit.tmp'
    [IO.File]::WriteAllText($pending, [string][MintServiceJob]::ExitCode($processHandle))
    [IO.File]::Move($pending, (Join-Path $RunDirectory 'exit'))
} catch {
    [IO.File]::WriteAllText((Join-Path $RunDirectory 'failure'), $_.Exception.Message)
    exit 1
}
