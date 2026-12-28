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
using System.Diagnostics;
using System.Security.AccessControl;
using System.Security.Principal;
using System.Text;
using Microsoft.Win32.SafeHandles;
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

// One private, local operation per connection. Never forward a prefix until
// the whole frame, its sequence and the caller's process have been checked.
// No payload, command or persistent write permission goes into the profile.
public sealed class MintManualInput {
    [StructLayout(LayoutKind.Sequential)]
    struct Security { public int Size; public IntPtr Descriptor; public int Inherit; }
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern SafeFileHandle CreateNamedPipe(string name, uint mode, uint flags,
        int instances, int outbound, int inbound, int timeout, ref Security security);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool ConnectNamedPipe(SafeFileHandle pipe, IntPtr overlapped);
    [DllImport("kernel32.dll")]
    static extern bool DisconnectNamedPipe(SafeFileHandle pipe);
    [DllImport("kernel32.dll")]
    static extern bool PeekNamedPipe(SafeFileHandle pipe, IntPtr data, int size, IntPtr read,
        out int available, IntPtr left);
    [DllImport("kernel32.dll")]
    static extern bool GetNamedPipeClientProcessId(SafeFileHandle pipe, out int pid);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool SetNamedPipeHandleState(SafeFileHandle pipe, ref int mode, IntPtr a, IntPtr b);
    [DllImport("kernel32.dll")]
    static extern bool WriteFile(SafeFileHandle pipe, byte[] bytes, int size, out int n, IntPtr o);
    [DllImport("kernel32.dll")]
    static extern bool ReadFile(SafeFileHandle pipe, byte[] bytes, int size, out int n, IntPtr o);
    [DllImport("kernel32.dll")]
    static extern uint WaitForSingleObject(IntPtr handle, uint timeout);
    [DllImport("advapi32.dll")]
    static extern bool OpenProcessToken(IntPtr process, int access, out IntPtr token);
    [DllImport("advapi32.dll", SetLastError=true)]
    static extern bool GetTokenInformation(IntPtr token, int kind, IntPtr data, int cap, out int size);
    [DllImport("kernel32.dll")]
    static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)]
    static extern bool MoveFileEx(string source, string target, int flags);

    readonly string run, dir, image, sid, rights;
    readonly Process worker;
    readonly IntPtr process;
    readonly int child;
    readonly long created;
    readonly FileStream input;
    readonly SafeFileHandle server;
    long sequence;
    bool closed;

    static string Rights(IntPtr token) {
        const int TokenElevation = 20, TokenIntegrityLevel = 25;
        IntPtr value = Marshal.AllocHGlobal(512);
        try {
            int size;
            if (!GetTokenInformation(token, TokenElevation, value, 4, out size)) throw new Win32Exception(Marshal.GetLastWin32Error());
            int elevated = Marshal.ReadInt32(value);
            if (!GetTokenInformation(token, TokenIntegrityLevel, value, 512, out size)) throw new IOException("integrity");
            return elevated + ":" + new SecurityIdentifier(Marshal.ReadIntPtr(value)).Value;
        } finally { Marshal.FreeHGlobal(value); }
    }

    public MintManualInput(Process service, string directory, string id, string client) {
        run = id;
        dir = directory;
        image = client;
        worker = Process.GetCurrentProcess();
        child = service.Id;
        process = service.Handle;
        created = service.StartTime.ToUniversalTime().Ticks;
        input = (FileStream)service.StandardInput.BaseStream;
        // The child still has a blocking reader. Only the worker's private
        // writer becomes nonblocking, so stopping never waits on a full pipe.
        int nowait = 1;
        if (!SetNamedPipeHandleState(input.SafeFileHandle, ref nowait, IntPtr.Zero, IntPtr.Zero))
            throw new Win32Exception(Marshal.GetLastWin32Error());
        using (WindowsIdentity me = WindowsIdentity.GetCurrent()) {
            sid = me.User.Value;
            rights = Rights(me.Token);
        }
        var acl = new RawSecurityDescriptor("D:P(A;;GA;;;" + sid + ")");
        byte[] data = new byte[acl.BinaryLength];
        acl.GetBinaryForm(data, 0);
        var pin = GCHandle.Alloc(data, GCHandleType.Pinned);
        try {
            Security s = new Security { Size=Marshal.SizeOf(typeof(Security)), Descriptor=pin.AddrOfPinnedObject() };
            // DUPLEX | FIRST_PIPE_INSTANCE, REJECT_REMOTE_CLIENTS, one instance.
            server = CreateNamedPipe(@"\\.\pipe\tern-mint-stdin-" + run,
                0x80003, 8, 1, 512, 66048, 0, ref s);
            if (server.IsInvalid) throw new Win32Exception(Marshal.GetLastWin32Error());
        } finally { pin.Free(); }
        Publish("ready", 0);
        var listener = new Thread(new ThreadStart(Listen));
        listener.IsBackground = true;
        listener.Start();
    }

    void Publish(string state, int count) {
        string target = Path.Combine(dir, "input-state");
        string temp = target + ".tmp";
        byte[] bytes = Encoding.ASCII.GetBytes(state + " " + sequence + " " + count);
        using (var file = new FileStream(temp, FileMode.CreateNew, FileAccess.Write))
            file.Write(bytes, 0, bytes.Length);
        if (!MoveFileEx(temp, target, 1)) throw new IOException("publish");
    }

    bool Trusted(Process peer) {
        IntPtr token;
        if (peer.SessionId != worker.SessionId ||
            !String.Equals(peer.MainModule.FileName, image, StringComparison.OrdinalIgnoreCase) ||
            !OpenProcessToken(peer.Handle, 8, out token)) return false;
        try {
            using (var who = new WindowsIdentity(token))
                return who.User.Value == sid && Rights(token) == rights;
        } finally { CloseHandle(token); }
    }

    int Available() {
        int n;
        return PeekNamedPipe(server, IntPtr.Zero, 0, IntPtr.Zero, out n, IntPtr.Zero) ? n : -1;
    }

    byte[] Receive(int size, Stopwatch timer) {
        byte[] data = new byte[size];
        while (Available() < size) {
            if (timer.ElapsedMilliseconds > 1500 || Available() < 0) throw new IOException();
            Thread.Sleep(5);
        }
        int n;
        if (!ReadFile(server, data, size, out n, IntPtr.Zero) || n != size) throw new IOException();
        return data;
    }

    void Reply(byte code, int count) {
        byte[] bytes = new byte[5];
        bytes[0] = code;
        BitConverter.GetBytes(count).CopyTo(bytes, 1);
        int n;
        if (!WriteFile(server, bytes, bytes.Length, out n, IntPtr.Zero)) return;
        Stopwatch timer = Stopwatch.StartNew();
        // DisconnectNamedPipe discards unread data. Wait for the client's
        // close, bounded even if it disappears without reading the receipt.
        while (Available() >= 0 && timer.ElapsedMilliseconds < 1000) Thread.Sleep(5);
    }

    bool Live(Process peer) {
        return WaitForSingleObject(process, 0) == 258 && !peer.HasExited &&
            Available() == 0 && !File.Exists(Path.Combine(dir, "stop")) &&
            File.Exists(Path.Combine(dir, "accepted"));
    }

    void Exchange(Process peer) {
        if (!Trusted(peer)) return;
        Stopwatch timer = Stopwatch.StartNew();
        // TSI1 + run[32] + three (pid, UTC ticks) pairs + sequence + length.
        byte[] h = Receive(84, timer);
        int length = BitConverter.ToInt32(h, 80);
        if (Encoding.ASCII.GetString(h, 0, 36) != "TSI1" + run ||
            BitConverter.ToInt32(h, 36) != worker.Id ||
            BitConverter.ToInt64(h, 40) != worker.StartTime.ToUniversalTime().Ticks ||
            BitConverter.ToInt32(h, 48) != child || BitConverter.ToInt64(h, 52) != created ||
            BitConverter.ToInt32(h, 60) != peer.Id ||
            BitConverter.ToInt64(h, 64) != peer.StartTime.ToUniversalTime().Ticks ||
            BitConverter.ToInt64(h, 72) != sequence ||
            (length != -1 && (length <= 0 || length > 65536))) {
            Reply(1, 0);
            return;
        }
        byte[] bytes = length == -1 ? null : Receive(length, timer);
        if (!Live(peer)) return;
        sequence++;
        int count = 0;
        try {
            Publish("busy", 0);
            if (length == -1) {
                if (!Live(peer)) throw new IOException();
                input.Close();
                closed = true;
                Publish("eof", 0);
                Reply(0, 0);
                return;
            }
            byte[] chunk = new byte[4096];
            timer.Restart();
            while (count < length && Live(peer) && timer.ElapsedMilliseconds < 1500) {
                int size = Math.Min(length - count, chunk.Length);
                Buffer.BlockCopy(bytes, count, chunk, 0, size);
                int n;
                if (!WriteFile(input.SafeFileHandle, chunk, size, out n, IntPtr.Zero)) throw new IOException();
                if (n == 0) Thread.Sleep(10);
                count += n;
            }
            bool done = count == length;
            Publish(done ? "ready" : "partial", count);
            Reply((byte)(done ? 0 : 2), count);
        } catch (Exception) {
            closed = true;
            try { Publish("failed", count); } catch (Exception) {}
            Reply(3, count);
        } finally {
            if (bytes != null) Array.Clear(bytes, 0, bytes.Length);
        }
    }

    void Listen() {
        try {
            while (!closed) {
                if (!ConnectNamedPipe(server, IntPtr.Zero) && Marshal.GetLastWin32Error() != 535) {
                    DisconnectNamedPipe(server);
                    Thread.Sleep(25);
                    continue;
                }
                try {
                    int pid;
                    if (GetNamedPipeClientProcessId(server, out pid))
                        using (Process peer = Process.GetProcessById(pid)) Exchange(peer);
                } catch (Exception) {
                    // Invalid, incomplete or disconnected callers cannot stop the service.
                } finally { DisconnectNamedPipe(server); }
            }
        } finally { server.Dispose(); }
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
    if (!$request.InputClient) { $child.StandardInput.Close() }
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
    if ($request.InputClient) {
        $manual = [MintManualInput]::new($child, $RunDirectory, $request.Run, $request.InputClient)
        $state.Manual = $true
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
