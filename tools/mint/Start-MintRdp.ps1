#Requires -Version 5.1
<#
.SYNOPSIS
Host the Windows Remote Desktop control in a standalone Windows PowerShell window.
.EXAMPLE
powershell.exe -NoProfile -STA -File ./tools/mint/Start-MintRdp.ps1 -Server lab.invalid -Probe
.NOTES
Only the visible Connect button initiates a connection. See README-MintRdp.md.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateLength(1,253)][string] $Server,
    [ValidateRange(1,65535)][int] $Port = 3389,
    [switch] $Probe,
    [switch] $Panel,
    [ValidateSet("en", "zh-Hans", "zh-Hant")][string] $Locale = "en"
)

$ErrorActionPreference = 'Stop'
if ($Panel -and $Probe) { throw 'Choose either the terminal controller or the offline probe.' }
if ($Panel -and ([Console]::IsInputRedirected -or [Console]::IsOutputRedirected)) {
    throw 'The RDP controller requires an interactive terminal.'
}
if ($PSEdition -ne 'Desktop' -or ![Environment]::Is64BitProcess -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Run with 64-bit Windows PowerShell 5.1 using powershell.exe -NoProfile -STA -File.'
}
foreach ($label in $Server.Split('.')) {
    if ($label -cnotmatch '\A[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\z') {
        throw 'Specify a DNS host name or IPv4 address, without a user, port or path.'
    }
}
if ($Server -match '\A(?:[0-9]+|0x[0-9a-f]+)(?:\.(?:[0-9]+|0x[0-9a-f]+))*\z' -and
    ([Uri]::CheckHostName($Server) -ne 'IPv4' -or [Net.IPAddress]::Parse($Server).ToString() -cne $Server)) {
    throw 'Use a dotted decimal IPv4 address.'
}

# Microsoft MsRdpClient9NotSafeForScripting, hosted locally via WinForms.
$clsid = '{8B918B82-7985-4C24-89DF-C33AD2BBFBCD}'
$key = "CLSID\$clsid\InprocServer32"
$dll = Join-Path ([Environment]::SystemDirectory) 'mstscax.dll'
if ([Microsoft.Win32.Registry]::GetValue("HKEY_CLASSES_ROOT\$key", '', $null) -ne $dll -or
    ![IO.File]::Exists($dll)) {
    throw 'The Windows Remote Desktop control is unavailable or registered outside System32.'
}
Add-Type -AssemblyName System.Windows.Forms
if (!('Mint.RdpHost' -as [type])) {
    Add-Type -ReferencedAssemblies System.Windows.Forms -TypeDefinition @'
namespace Mint {
    public sealed class RdpHost : System.Windows.Forms.AxHost {
        public RdpHost(string clsid) : base(clsid) {}
        public object Client { get { return GetOcx(); } }
    }
}
'@
}

$labels = switch ($Locale) {
    'zh-Hans' {
        @('连接', '断开', '未连接', '已连接', '连接中', '独立窗口', 'F  打开窗口', 'F  聚焦窗口',
          'Q  结束并关闭窗口', '仅在窗口内点击“连接”才会联网。', '已关闭', '已请求聚焦窗口', '连接失败', '断开失败')
    }
    'zh-Hant' {
        @('連線', '中斷', '未連線', '已連線', '連線中', '獨立視窗', 'F  開啟視窗', 'F  聚焦視窗',
          'Q  結束並關閉視窗', '僅在視窗內按下「連線」才會連網。', '已關閉', '已請求聚焦視窗', '連線失敗', '中斷失敗')
    }
    default {
        @('Connect', 'Disconnect', 'Disconnected', 'Connected', 'Connecting', 'Separate window',
          'F  Open window', 'F  Focus window', 'Q  End and close window', 'Only Connect in that window starts a connection.',
          'Closed', 'Window focus requested', 'Connection failed', 'Disconnect failed')
    }
}

$form = [Windows.Forms.Form]::new()
$timer = [Windows.Forms.Timer]::new()
$viewer = $null
$client = $null
try {
    $form.Text = "Mint Remote Desktop - $Server - port $Port"
    $form.StartPosition = 'CenterScreen'
    $form.MinimumSize = [Drawing.Size]::new(640, 480)
    $form.ClientSize = [Drawing.Size]::new(1280, 800)

    $bar = [Windows.Forms.ToolStrip]::new()
    $bar.GripStyle = 'Hidden'
    $connect = [Windows.Forms.ToolStripButton]::new($labels[0])
    $disconnect = [Windows.Forms.ToolStripButton]::new($labels[1])
    $disconnect.Enabled = $false
    $status = [Windows.Forms.ToolStripLabel]::new($labels[2])
    $bar.Items.AddRange([Windows.Forms.ToolStripItem[]]@(
        $connect, $disconnect, [Windows.Forms.ToolStripSeparator]::new(), $status
    ))

    $viewer = [Mint.RdpHost]::new($clsid)
    $viewer.BeginInit()
    $viewer.Dock = 'Fill'
    $form.Controls.Add($viewer)
    $form.Controls.Add($bar)
    $viewer.EndInit()
    # Create real HWNDs and activate the control without showing the parent.
    $null = $form.Handle
    $null = $viewer.Handle
    $client = $viewer.Client
    if (!$client -or $client.Connected -ne 0) { throw 'Expected an idle RDP control.' }
    $client.StartConnected = 0
    $client.Server = $Server
    $client.DesktopWidth = 1280
    $client.DesktopHeight = 800
    $client.DisconnectedText = "$Server · $Port · $($labels[2])"
    $advanced = $client.AdvancedSettings9
    $advanced.RDPPort = $Port
    $advanced.SmartSizing = $true
    $advanced.EnableAutoReconnect = $false
    $advanced.EnableCredSspSupport = $true
    $advanced.AuthenticationLevel = 1
    $advanced.RedirectClipboard = $false
    $advanced.RedirectDrives = $false
    $advanced.RedirectPorts = $false
    $advanced.RedirectPrinters = $false
    $advanced.RedirectSmartCards = $false
    $advanced.RedirectDevices = $false
    $advanced.RedirectPOSDevices = $false
    $advanced.AudioCaptureRedirectionMode = $false
    if ($client.StartConnected -ne 0 -or $advanced.EnableAutoReconnect -or
        $advanced.AuthenticationLevel -ne 1 -or !$advanced.EnableCredSspSupport -or
        $client.Server -ne $Server -or $advanced.RDPPort -ne $Port) {
        throw 'The RDP control did not accept the requested connection settings.'
    }

    $process = [Diagnostics.Process]::GetCurrentProcess()
    $loaded = @($process.Modules | Where-Object { $_.ModuleName -eq 'mstscax.dll' })
    if ($loaded.Count -ne 1 -or $loaded[0].FileName -ne $dll) {
        throw 'The expected Windows Remote Desktop module is not loaded.'
    }
    if ($Probe) {
        $width = $viewer.Width
        $form.ClientSize = [Drawing.Size]::new(960, 640)
        $report = [pscustomobject]@{
            Server = $client.Server
            Port = $advanced.RDPPort
            HostPath = $process.MainModule.FileName
            Control = $loaded[0].FileName
            Version = $client.Version
            Connected = $client.Connected
            Visible = $form.Visible
            Created = $form.IsHandleCreated -and $viewer.IsHandleCreated
            Resized = $viewer.Width -lt $width -and $viewer.Width -eq $form.ClientSize.Width
            Redirecting = $advanced.RedirectClipboard -or $advanced.RedirectDrives -or
                $advanced.RedirectPorts -or $advanced.RedirectPrinters -or $advanced.RedirectSmartCards -or
                $advanced.RedirectDevices -or $advanced.RedirectPOSDevices -or $advanced.AudioCaptureRedirectionMode
            Disposed = $false
        }
    } else {
        if ($Panel) {
            # The PTY and the window share this STA process. Never turn PTY
            # input into a remote keystroke or a call to Connect.
            [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
            [Console]::WriteLine("RDP  $($Server):$Port")
            [Console]::WriteLine("$($labels[5])  ·  $($labels[2])")
            [Console]::WriteLine($labels[9])
            [Console]::WriteLine("$($labels[6])    $($labels[8])")
            do {
                $key = [Console]::ReadKey($true)
                if ($key.Key -eq 'Q') { return }
            } until ($key.Key -eq 'F')
            $bar.Tag = $status.Text
            $form.Add_Shown({
                [Console]::WriteLine("$($labels[7])    $($labels[8])")
            })
        }
        # Register the only network action exclusively on the interactive path.
        $connect.Add_Click({
            if (!$form.Visible -or $client.Connected -ne 0) { return }
            $connect.Enabled = $false
            $status.Text = $labels[4]
            try { $client.Connect() }
            catch { $status.Text = $labels[12] }
        })
        $disconnect.Add_Click({
            if ($client.Connected -eq 0) { return }
            try { $client.Disconnect() }
            catch { $status.Text = $labels[13] }
        })
        $timer.Interval = 300
        $timer.Add_Tick({
            $state = $client.Connected
            $connect.Enabled = $state -eq 0
            $disconnect.Enabled = $state -ne 0
            if ($state -eq 1) { $status.Text = $labels[3] }
            elseif ($state -eq 2) { $status.Text = $labels[4] }
            elseif ($status.Text -in $labels[3], $labels[4]) { $status.Text = $labels[2] }
            if ($Panel) {
                try {
                    if ($bar.Tag -ne $status.Text) {
                        $bar.Tag = $status.Text
                        [Console]::WriteLine($status.Text)
                    }
                    # Bound work on the STA even if a large paste reaches the pane.
                    for ($i = 0; $i -lt 32 -and [Console]::KeyAvailable; $i++) {
                        $key = [Console]::ReadKey($true)
                        if ($key.Key -eq 'Q') { $form.Close(); return }
                        if ($key.Key -eq 'F') {
                            if ($form.WindowState -eq 'Minimized') { $form.WindowState = 'Normal' }
                            $form.Activate()
                            [Console]::WriteLine($labels[11])
                            break
                        }
                    }
                } catch { $form.Close() }
            }
        })
        $form.Add_FormClosing({
            $timer.Stop()
            if ($client.Connected -ne 0) {
                try { $client.Disconnect() } catch { Write-Warning $labels[13] }
            }
        })
        $timer.Start()
        $null = $form.ShowDialog()
    }
} finally {
    $timer.Dispose()
    $form.Dispose()
    if ($Panel) { [Console]::WriteLine($labels[10]) }
}
if ($Probe) {
    $report.Disposed = $form.IsDisposed -and $viewer.IsDisposed -and
        !$form.IsHandleCreated -and !$viewer.IsHandleCreated
    $report
}
