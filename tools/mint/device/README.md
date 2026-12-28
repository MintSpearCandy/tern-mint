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
& $device tcp 127.0.0.1 8023 --receive-ms 3000
& $device serial COM3 115200 --frame 8N1 --receive-ms 500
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

## Receive only

Use a complete endpoint and end the command with `--receive-ms` and a
duration of 10–60000 ms. The timer starts after connecting. The helper
disconnects when time runs out, the peer closes or the capture reaches
1 MiB or 4096 reads. Output uses hex and printable ASCII even when piped.
This mode ignores stdin and has no debug channel, flow control, echo,
keyboard mapping or reconnect prompt. Serial accepts an optional frame
before the duration and requires the driver to allow a read-only handle.

## Interactive terminal

Both protocols accept `--enter cr|lf|crlf` (default CR),
`--backspace bs|del` (serial BS, TCP DEL) and optional `--echo` for local
echo. The terminal displays UTF-8 and ANSI output. Ctrl+C goes to the
device. Ctrl+] disconnects locally. A full send queue exceeding 64 KiB
also disconnects with a warning. If a connection fails or ends, the
terminal retains previous output. Press Enter to connect again or Esc to
exit. Unsent bytes are discarded and never replayed.

### Windows desktop input copying

Keep `../sync_input.rs` with the source tree. The local daemon can request
a private pipe for manual input copies. Only connected interactive sessions
accept them. Opening local byte tools, initiating a send in the desktop
debug panel or disconnecting ends the selection. Reconnecting needs a new
selection. Copies use each endpoint's Enter and Backspace settings. Stop
before entering credentials, since device prompts can be ambiguous.

## Local byte tools

Press **Ctrl+\\** in a connected terminal to enter the local command line.
Press it again to return to typing on the device. Commands use Enter.
While the prompt is active, input stays local, Ctrl+C cancels a send,
and Ctrl+] still disconnects. Incoming data continues on the same handle.
Use `--no-debug` to pass Ctrl+\\ through normally. Redirected stdin always
passes this key through. To send it from the prompt, use `send 1C` then `go`.

| Command | Effect |
| --- | --- |
| `help`, `status` | Show commands or inspect the target, RX byte count and active transfers. |
| `hex`, `text` | Show new RX bytes as 16-byte rows with offset and printable ASCII, or resume UTF-8 and ANSI. Offsets start at zero on connect. |
| `time abs`, `time rel`, `time off` | Show UTC or the interval since the previous receive batch in milliseconds, or hide timestamps. Batches may split or combine device frames. |
| `send 00 1B FF` | Preview hex bytes. Each group must contain complete byte pairs. |
| `txt hello`, `cr hello`, `lf hello`, `crlf hello` | Preview UTF-8 text with no suffix, CR, LF or CRLF respectively. |
| `save poll send 00 01`, `save ping crlf PING` | Store up to 32 named shortcuts for this connection. Use `list` or `remove poll` to manage them. |
| `run poll`, `run ping 5 200` | Preview one send or a series. Specify 1–1000 copies and 50–60000 ms between completed writes and the next copy. |
| `file C:\Data\packet.bin` | Preview a binary file. Its bytes are sent unchanged without a terminator. |
| `go`, `cancel` | Confirm the immediately preceding preview, or stop a send. Any other command discards the preview. |
| `record C:\Data\capture.bin`, `stop` | Start recording incoming bytes to a new file, or finish writing it. No timestamps, local echo or TX bytes are inserted. |

Use ordinary absolute file paths, including spaces without quotes. On
Windows, device names, UNC paths, streams and reparse points are rejected.
Existing recordings are never overwritten. Wait for the start message
before sending data to capture. On disconnect the helper attempts to finish
the recording and reports incomplete writes. A slow file open or final
drain times out after three seconds. Check the file after a timeout.

Commands are limited to 4096 UTF-8 bytes. Check the displayed target and
payload before confirming. Local input and previews are visible in terminal
scrollback. Only use these commands with trusted devices and data. While
transmitting, the prompt stays local until the send completes or is
cancelled. TX progress counts bytes accepted by the transport. Cancellation
cannot recall bytes already accepted. Disconnect clears shortcuts, timers,
the pending preview and the unsent suffix.

## Data flow and checks

Windows desktop launches can add `--debug-channel <id>:<gui-pid>` at the
end of the arguments. The ID is 32 random lowercase hex digits, followed
by the decimal GUI process ID. This enables one local, same-user named pipe
for the inspector. The server checks the GUI process, account and elevation
and refuses remote clients. There is no additional TCP listener. The
desktop subscribes only while its inspector is open.

The inspector shows the last 512 received bytes with the latest batch's
UTC timestamp and gap. It accepts HEX or UTF-8 payloads and optional
line endings. Choose Preview before Send. Save locally stores a named draft
as plain text in this Mint profile. Keep secrets out. Choosing a saved item
only fills the editor. It never sends automatically, including on reconnect.
Closing the inspector cancels pending sends. While the inspector is sending,
ordinary terminal input is rejected and Ctrl+] remains available. Exit
the local command prompt before starting an inspector send.

The newline-delimited JSON channel sends a version 1 `ready` event and
`rx` events with raw hex bytes, offset, UTC milliseconds and interval.
The receiver reports gaps after 32 queued batches. The only requests are
`send` (increasing positive id, format, data, count, delay in milliseconds)
and `cancel` (matching id). File paths and terminal commands are unsupported.
Run `uv run --no-project python -B -X utf8 check_debug.py target/debug/mint-device.exe`
to check this interface on Windows with a private loopback session.

The session captures raw batches in `view::Receiver::capture` before any
decoding. The display and recorder share each immutable byte slice, with
independent queues of 32 and 64 batches (up to 16 KiB each). Slow terminal
output reports skipped byte counts. Piped stdout applies backpressure.
Recording stops at the first full queue and reports the saved prefix.
The command parser and transfer state live in `command.rs` and `transfer.rs`.
Any additional view should subscribe at capture and submit sends through
the same session writer. Never reopen a serial device for a second view.

Run `cargo test --locked` for parser, DCB, encoding and TCP loopback
checks. On Windows, run
`uv run --no-project python -B -X utf8 check.py target/debug/mint-device.exe`
after building for a private ConPTY and TCP loopback check, including
file transfer, cancellation and reconnect. No physical serial port is
opened. A DCB test checks configuration in memory. Verify actual serial
traffic and control lines with a suitable loopback adapter before relying
on a particular device or driver.
