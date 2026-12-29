# Mint Remote Desktop host for Windows

Tern Mint hosts the [Microsoft Remote Desktop ActiveX control](https://learn.microsoft.com/en-us/windows/win32/termserv/msrdpclient9notsafeforscripting)
in a standalone WinForms window. It requires 64-bit Windows PowerShell 5.1
with an STA thread and the registered system control. It does not install
or register components, edit policy, or accept credentials on the command line.

## Check locally

From the checkout root, run the following in Windows PowerShell or PowerShell 7.
Both commands use Windows PowerShell for ActiveX.

~~~powershell
powershell.exe -NoProfile -NonInteractive -STA -File ./tools/mint/Start-MintRdp.ps1 -Server lab.invalid -Probe
./tools/mint/Test-MintRdp.ps1
~~~

The probe creates a hidden parent and control, verifies the loaded system
module and settings, checks that preview stays locked without a login,
resizes the parent and releases both handles.
It never registers the Connect action. The test repeats the lifecycle four
times in the same process. A passing test confirms offline behavior only.

## Use a Mint block

Choose **Settings → Connections → New → New connection → Remote Desktop**
or look for **RDP** in the command palette or the new block menu. Enter
a DNS host name or a dotted decimal IPv4 address and the port (default
3389). The picker also accepts `rdp://lab.invalid:3389` for a temporary
block or an editable draft. Do not enter credentials in the picker.

In **Settings → Connections → Import**, review an older connection catalog
or endpoint list and select the RDP rows to copy. Each row has the form
`{"id":"desk","group":"Lab","type":"rdp","host":"lab.invalid","port":3389}`.
The port may be omitted. Import never starts a client.

Opening a profile starts a Windows PowerShell control block with an idle
ActiveX control. The remote desktop appears in a separate window. In the
block, press **F** to show the window or request focus again. Windows may
require you to switch to the window yourself. Choose **Connect** there to
start network access. The block shows connection state changes and never
forwards typed text to the desktop. Press **Q** in the block to close
the window and end the host. Closing the block also ends its host process.
Switching tabs leaves the separate window open. Windows handles sign-in.

## Preview a signed-in desktop in its block

Hide sensitive content on the remote desktop first. In the separate
window, after Windows reports a completed login, select **Read-only block
preview** and switch back to the original Mint window and block. Leave the
RDP window open and restored behind Mint. The preview uses Windows Desktop
Window Manager (DWM) to fit the control's image into the block. Mint
doesn't record frames. Anything visible inside the remote desktop,
including a remote application's sign-in prompts, can appear in the image.

Use **F** to interact with the desktop in its separate window. The block
doesn't forward keyboard or mouse input. Choose **Read-only block preview**
again to stop showing the image. Minimizing the remote window or
disconnecting clears the selection. Each new login requires a new choice.

The host checks the control every 300 ms. After a gap of 1.2 seconds,
Mint withdraws the preview on the next UI update. Select it again in
the separate window once the host responds. This checks the local
window only. A remote session can still be slow or disconnected.
Leaving this block, covering the image with a Mint menu, or switching away
from Mint pauses the preview. It can resume when you return.

Preview applies to a block launched from this window. It needs a local
host at the same Windows integrity level, the control's login events and
DWM support. If the image is unavailable, use the separate window. Opening
the script outside Mint only provides the separate window.

## Open a separate window

For an approved test, replace the placeholder with a DNS name or dotted
decimal IPv4 address. The default port is 3389.

~~~powershell
powershell.exe -NoProfile -STA -File ./tools/mint/Start-MintRdp.ps1 -Server lab.invalid -Port 3389
~~~

Review the target in the window before choosing **Connect**. Windows handles
authentication. **Disconnect** ends the connection. Closing the window
requests a disconnect and disposes the control. The host sends no sign-out
command. Automatic connection and reconnection are off. The host requests
CredSSP and [requires server authentication](https://learn.microsoft.com/en-us/windows/win32/termserv/imsrdpclientadvancedsettings4-authenticationlevel).
It disables clipboard, drive, printer, port, device, smart-card and microphone
redirection. The remote desktop starts at 1280 × 800 with local smart sizing.

In a Mint project rooted at the checkout, use a named task with
`powershell.exe` as its program and the following argument array.

~~~json
["-NoProfile", "-STA", "-File", "./tools/mint/Start-MintRdp.ps1", "-Server", "lab.invalid"]
~~~

## Before team use

The window runs under Windows PowerShell. A loaded Windows DLL does not
establish which process the network audit system will attribute traffic to.
Check the actual executable, signature and audit record on an authorized test
host. Verify sign-in, certificate handling, connection cancellation, keyboard
focus, DPI changes, disconnect and cleanup after an active connection.
The offline probe cannot establish these results or approval for network use.
