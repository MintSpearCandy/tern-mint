# Mint Remote Desktop host for Windows

This prototype hosts the [Microsoft Remote Desktop ActiveX control](https://learn.microsoft.com/en-us/windows/win32/termserv/msrdpclient9notsafeforscripting)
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
module and connection settings, resizes the parent and releases both handles.
It never registers the Connect action. The test repeats the lifecycle four
times in the same process. A passing test confirms offline behavior only.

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
