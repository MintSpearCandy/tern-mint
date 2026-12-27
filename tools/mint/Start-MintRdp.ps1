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
    [switch] $Probe
)

$ErrorActionPreference = 'Stop'
if ($PSEdition -ne 'Desktop' -or ![Environment]::Is64BitProcess -or
    [Threading.Thread]::CurrentThread.GetApartmentState() -ne 'STA') {
    throw 'Run with 64-bit Windows PowerShell 5.1 using powershell.exe -NoProfile -STA -File.'
}
foreach ($label in $Server.Split('.')) {
    if ($label -cnotmatch '\A[A-Za-z0-9](?:[A-Za-z0-9-]{0,61}[A-Za-z0-9])?\z') {
        throw 'Specify a DNS host name or IPv4 address, without a user, port or path.'
    }
}
if ($Server -match '\A[0-9.]+\z' -and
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
    $connect = [Windows.Forms.ToolStripButton]::new('&Connect')
    $disconnect = [Windows.Forms.ToolStripButton]::new('&Disconnect')
    $disconnect.Enabled = $false
    $status = [Windows.Forms.ToolStripLabel]::new('Disconnected')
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
    $client.DisconnectedText = "Ready for $Server on port $Port"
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
        # Register the only network action exclusively on the interactive path.
        $connect.Add_Click({
            if (!$form.Visible -or $client.Connected -ne 0) { return }
            $connect.Enabled = $false
            $status.Text = 'Connecting'
            try { $client.Connect() }
            catch { $status.Text = "Connection failed. $($_.Exception.Message)" }
        })
        $disconnect.Add_Click({
            if ($client.Connected -eq 0) { return }
            try { $client.Disconnect() }
            catch { $status.Text = "Disconnect failed. $($_.Exception.Message)" }
        })
        $timer.Interval = 300
        $timer.Add_Tick({
            $state = $client.Connected
            $connect.Enabled = $state -eq 0
            $disconnect.Enabled = $state -ne 0
            if ($state -eq 1) { $status.Text = 'Connected' }
            elseif ($state -eq 2) { $status.Text = 'Connecting' }
            elseif ($status.Text -in 'Connected','Connecting') { $status.Text = 'Disconnected' }
        })
        $form.Add_FormClosing({
            $timer.Stop()
            if ($client.Connected -ne 0) {
                try { $client.Disconnect() } catch { Write-Warning $_.Exception.Message }
            }
        })
        $timer.Start()
        $null = $form.ShowDialog()
    }
} finally {
    $timer.Dispose()
    $form.Dispose()
}
if ($Probe) {
    $report.Disposed = $form.IsDisposed -and $viewer.IsDisposed -and
        !$form.IsHandleCreated -and !$viewer.IsHandleCreated
    $report
}
