# Mint device client on Windows

Run from the checkout root in Windows PowerShell 5.1 or PowerShell 7.
Use a device you control. Opening a serial port may change hardware control
lines even in receive-only mode. Use `-Describe` to validate options and inspect
the endpoint and byte count without opening a port, connecting or creating
a capture. A file payload is read during preview.

~~~powershell
./tools/mint/Invoke-MintDevice.ps1 -SerialPort COM7 -BaudRate 115200 -ReceiveMs 5000 -Describe
./tools/mint/Invoke-MintDevice.ps1 -TcpAddress 127.0.0.1 -TcpPort 7000 -ReceiveMs 3000 -RawPath ./reply.bin
~~~

The default is receive-only. To transmit, provide `-Send` and exactly one
payload. ASCII is literal, without any appended line ending. HEX accepts
hexadecimal byte pairs with optional whitespace. Files go out byte for byte.
Remove `-Describe` from a reviewed command to run it.

~~~powershell
$target = @{ TcpAddress = '127.0.0.1'; TcpPort = 7000 }
./tools/mint/Invoke-MintDevice.ps1 @target -Send -Ascii 'status' -Count 3 -IntervalMs 500 -Describe
./tools/mint/Invoke-MintDevice.ps1 @target -Send -Hex '41 0D 0A' -Describe
./tools/mint/Invoke-MintDevice.ps1 @target -Send -FilePath './sample data.bin' -Describe
~~~

## Run as a project task

In a checkout with the Mint project launcher, save the following as
`device.json` in the checkout root. This sample listens for three seconds
on a connection to an existing local TCP service. Change the target for
your own setup. Review the executable and arguments before running a task.

~~~json
{
  "root": ".",
  "session": "device-lab",
  "tasks": [{
    "name": "observe",
    "program": "powershell.exe",
    "args": ["-NoProfile", "-NonInteractive", "-File", "./tools/mint/Invoke-MintDevice.ps1",
             "-TcpAddress", "127.0.0.1", "-TcpPort", "7000", "-ReceiveMs", "3000"]
  }]
}
~~~

~~~powershell
./tools/mint/Open-MintProject.ps1 -Project ./device.json -Profile lab -Task observe -Describe
# With the lab profile running, start a separate terminal tab explicitly.
./tools/mint/Open-MintProject.ps1 -Project ./device.json -Profile lab -Task observe
~~~

Opening the project without selecting a task does not start the client.
Each task owns one connection. There is no reconnect, background retry,
shared writer or protocol-level acknowledgement. TCP is plain text or raw
binary over a numeric IPv4 or IPv6 endpoint. Keep sensitive data out of
command arguments, terminal history and captures.

## Timing and limits

- Serial defaults to 115200 baud, 8 data bits, no parity, one stop bit and
  no flow control. Set `-BaudRate`, `-DataBits`, `-Parity` and `-StopBits` as needed.
- `-Count` is 1–100. The gap after each completed send is 50–60000 ms
  (default 1000). Late cycles never trigger a burst. Receive continues
  between sends and for `-ReceiveMs` after the final send, or from open
  in receive-only mode (10–60000 ms, default 1000). EOF can end the run early.
- `-TimeoutMs` bounds TCP connect, individual reads and writes, and the
  final serial queue drain (50–30000 ms, default 5000). The requested
  schedule is limited to 120 seconds. The transfer loop checks a 150-second
  deadline between operations. Driver open, close and blocked output may
  take longer. Ctrl+C stops further sends. Already transmitted bytes cannot
  be recalled.
- Total transmission is capped at 1 MiB across all repetitions. ASCII and
  HEX arguments are limited to 65536 characters and the shell's command-line
  limit. Larger payloads should use a local file.
- RX rows show UTC time, a byte count, HEX and printable ASCII. Each row is
  one read of up to 256 bytes. Message boundaries may span rows. A new local
  `-RawPath` file records the received bytes only, without timestamps.
  Existing files are never overwritten. The run fails on exceeding 4096 reads
  or 1 MiB received. A partial capture remains on failure.

Run `./tools/mint/Test-MintDevice.ps1` for real loopback transfers and offline
serial configuration checks. Hardware behavior requires a separate device test.
