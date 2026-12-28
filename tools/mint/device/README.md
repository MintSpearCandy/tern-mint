# Mint device terminal

Build this standalone Windows helper from this directory with
`cargo build --locked`. The desktop starts one process per device terminal.
It does not need Python or PowerShell to operate the connection.

~~~powershell
$device = './target/debug/mint-device.exe'
& $device tcp
& $device serial
& $device tcp 127.0.0.1 8023 --enter crlf --backspace del
& $device serial COM3 115200 --frame 8N1 --flow rtscts --echo
~~~

With only a protocol, enter the target and confirm with Enter. A blank
field or Esc at confirmation exits. Supplying the endpoint opens it
immediately. TCP accepts literal IPv4 or IPv6 addresses and ports 1–65535.
It is a plain byte stream without TLS, Telnet negotiation or authentication.
Use a trusted endpoint and network.

Serial accepts COM1–COM9999, 50–4000000 baud, 5–8 data bits, N/E/O/M/S
parity and one or two stop bits. The default is 8N1 without flow control.
Use `--flow rtscts` for hardware or `--flow xonxoff` for software control.
Drivers may reject unsupported combinations. The client opens the port
exclusively once per session and preserves DTR and static RTS levels unless
RTS handshaking is requested. Drivers can change signal levels on open.

Both protocols accept `--enter cr|lf|crlf` (default CR),
`--backspace bs|del` (serial BS, TCP DEL) and optional `--echo` for local
echo. The terminal displays UTF-8 and ANSI output. Ctrl+C goes to the
device. Ctrl+] disconnects locally. A full send queue exceeding 64 KiB
also disconnects with a warning. If a connection fails or ends, the
terminal retains previous output. Press Enter to connect again or Esc to
exit. Unsent bytes are discarded and never replayed.

Run `cargo test --locked` for parser, DCB, encoding and TCP loopback
checks. A DCB test checks configuration in memory. Verify actual serial
traffic and control lines with a suitable loopback adapter before relying
on a particular device or driver.
