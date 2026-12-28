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
using System.IO;
using System.Threading;
using System.Runtime.InteropServices;

// Independent byte readers: neither stream waits for a newline, the other
// stream or a PowerShell runspace. The two bounded buffers are the only queue.
public sealed class MintLogPump {
    const int Segment = 1024 * 1024;
    readonly Thread thread;
    volatile bool failed;
    public bool Failed { get { return failed; } }

    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern bool MoveFileEx(string from, string to, int flags);

    public MintLogPump(Stream input, string path) {
        thread = new Thread(new ThreadStart(delegate {
            try { Drain(input, path); }
            catch (Exception) { failed = true; }
        }));
        thread.IsBackground = true;
        thread.Start();
    }

    public bool Finish() { return thread.Join(1000); }

    static FileStream Open(string path) {
        // Never truncate a pre-existing file or follow one installed during rotation.
        return new FileStream(path, FileMode.CreateNew, FileAccess.Write,
                              FileShare.Read | FileShare.Delete, 1);
    }

    static void Rotate(string path) {
        // Concurrent tail readers or a scanner may still hold a short-lived
        // handle. Bound retries on this reader thread, never grow the file.
        for (int retry = 0; ; retry++) {
            if (MoveFileEx(path, path + ".1", 1)) return; // MOVEFILE_REPLACE_EXISTING
            int error = Marshal.GetLastWin32Error();
            if (retry == 6 || (error != 5 && error != 32)) throw new Win32Exception(error);
            Thread.Sleep(40);
        }
    }

    static void Drain(Stream input, string path) {
        byte[] buffer = new byte[32768];
        FileStream log = Open(path);
        int remaining = Segment;
        try {
            int count;
            while ((count = input.Read(buffer, 0, buffer.Length)) != 0) {
                for (int pos = 0; pos < count;) {
                    if (remaining == 0) {
                        log.Dispose();
                        Rotate(path);
                        log = Open(path);
                        remaining = Segment;
                    }
                    int n = Math.Min(count - pos, remaining);
                    log.Write(buffer, pos, n);
                    pos += n;
                    remaining -= n;
                }
            }
        } finally { log.Dispose(); }
    }
}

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
    $launch = [Diagnostics.ProcessStartInfo]::new($request.Program)
    $launch.WorkingDirectory = $request.Cwd
    $launch.UseShellExecute = $false
    $launch.CreateNoWindow = $true
    $launch.WindowStyle = 'Hidden'
    $launch.RedirectStandardInput = $true
    $launch.RedirectStandardOutput = $true
    $launch.RedirectStandardError = $true
    # Windows PowerShell has no ProcessStartInfo.ArgumentList.
    # Quote Windows argv explicitly, including empty words and trailing slashes.
    $quoted = foreach ($word in $request.Arguments) {
        if ($word -and $word -notmatch '[\s"]') { $word }
        else { '"' + ($word -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1') + '"' }
    }
    $launch.Arguments = $quoted -join ' '
    $child = [Diagnostics.Process]::Start($launch)
    $child.StandardInput.Close()
    $prefix = Join-Path $RunDirectory "service-$($request.Log)"
    $outPump = [MintLogPump]::new($child.StandardOutput.BaseStream, "$prefix.out.log")
    $errPump = [MintLogPump]::new($child.StandardError.BaseStream, "$prefix.err.log")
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
        if ($outPump.Failed -or $errPump.Failed) { throw 'Service log write failed.' }
        if ([IO.File]::Exists($stop)) { return }
        if (!$accepted) {
            $accepted = [IO.File]::Exists($ack)
            if (!$accepted -and [DateTime]::UtcNow -gt $deadline) { throw 'Controller disconnected.' }
        }
    }
    # A descendant can keep an inherited pipe open even after the main
    # program exits. Preserve its exit code and never wait forever for EOF.
    $drained = $outPump.Finish()
    $drained = $errPump.Finish() -and $drained
    if (!$drained -or $outPump.Failed -or $errPump.Failed) {
        [IO.File]::WriteAllText((Join-Path $RunDirectory 'incomplete'), '')
    }
    $pending = Join-Path $RunDirectory 'exit.tmp'
    [IO.File]::WriteAllText($pending, [string][MintServiceJob]::ExitCode($processHandle))
    [IO.File]::Move($pending, (Join-Path $RunDirectory 'exit'))
} catch {
    [IO.File]::WriteAllText((Join-Path $RunDirectory 'failure'), $_.Exception.Message)
    exit 1
}
