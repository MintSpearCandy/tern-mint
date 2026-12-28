# Read live output from an open Mint terminal

## Read a connected device or SSH shell

On Windows open an interactive TCP, serial or SSH terminal through Mint.
Use `tern ls --json` in the same profile to find its numeric block ID. Run
the script below in a **different local shell**. Supply an absolute path to
the trusted matching `tern.exe`. The script inherits the daemon socket
and window of the calling shell. For an external process, use the socket
and config directory reported by `Start-Mint.ps1 -Profile NAME -Describe`
as `TERN_DAEMON_SOCKET` and `TERN_CONFIG_DIR`.

The Python 3.11+ adapter is next to this document. For example, save this
as `count_rx.py` alongside `mint_raw.py` in your own working copy.

~~~python
import sys
from mint_raw import subscribe

with subscribe(sys.argv[1], int(sys.argv[2])) as events:
    for item in events:
        if item.event == "data":
            # Read item.data as bytes. Never evaluate terminal escape sequences.
            print(item.lane, item.seq, len(item.data), flush=True)
        elif item.event == "gap":
            print("Missed", item.end - item.start, "bytes", flush=True)
            # Reset any partial frame or incremental decoder here.
        else:
            print(item.event, item.generation, item.start, flush=True)
~~~

~~~powershell
uv run --offline --no-project python -B count_rx.py C:\Mint\target\debug\tern.exe 42
~~~

Each call starts `tern observe ID --raw --json` with standard output piped
to the script. Use a pipe, never a terminal or direct file redirection.
Plain `tern observe ID` still observes PTY lines. Raw mode requires a
level-102 or newer local daemon and matching helpers. There is no PTY
fallback, filter, history, input forwarding or automatic reconnection.

- Read one JSON object per line. All include `pane`, helper `pid`, a
  decimal `generation` string, zero-based `seq`, a half-open byte range
  `[from,to)` and `us` (local monotonic microseconds since opening the
  stream). The Python adapter calls these offsets `start` and `end`.
- `start` is the cursor at subscription. `data` carries `base64`
  (decoded to `bytes` in Python) and `lane`. Device bytes precede local
  decoding and echo. SSH bytes follow decryption and demultiplexing,
  before terminal rendering. Normal output is `rx`, extended channel data
  is `extended`. Both use one observed sequence. One batch need not be
  one message, character or line.
- `gap` reports the missing interval and the next available sequence in
  `next_seq`. A slow reader can fall behind the shared 32-batch ring
  (8 KiB per batch maximum). Up to eight readers can subscribe per
  online stream. Reader registration expires after two seconds. Each
  process must claim its own authorization.
- `end` gives the final observed offset. A broken stream or stalled
  consumer can end with an error instead. Treat the tail as unknown and
  explicitly subscribe again. Close the context manager when finished.
- The tap excludes outbound data, initial authentication and login
  scripts, SFTP transfers and forwarded payloads. Wait until SSH login steps complete. A cancelled login
  script, failed required step or local SFTP prompt prevents observing.
  Entering the SFTP prompt closes any active subscription. **Remote output
  may echo secrets** including commands. Stop before entering sensitive
  data. Nothing is automatically written to a log.

From a checkout with both debug helpers built, run
`uv run --python 3.12 tools/mint/check_raw.py` to exercise private
loopback fixtures.

## Independent Python byte-source experiment

`mint_streams.py` is a Python 3.11 experiment for trusted scripts in one
process. A single reader owns the byte source. Subscribers advance their
own cursors, and the writer needs an unexpired lease for each frame.

## Reproduce on Windows

From the checkout root, run the following with a locally installed Python.

~~~powershell
uv run --offline --no-project --python 3.11 python -B tools/mint/automation/test_mint_streams.py -v
~~~

The test starts a temporary TCP listener on IPv4 loopback. Four subscribers
read all 384 bytes. A fifth falls behind a 48-byte ring, receives a gap for
bytes [0, 336) and reads the remaining 48 bytes. The peer checks the exact
outbound bytes, including the absence of any response to a terminal query.
An in-memory serial stand-in exercises concurrent handoff, timeouts, partial
writes and cleanup. No COM port, external network or Mint daemon is needed.

## Subscribe and inspect

For use with an existing authorized local service, run from this directory.
The example is receive-only. A TCP address must be numeric.

~~~python
from dataclasses import asdict
from mint_streams import Stream

with Stream.tcp("127.0.0.1", 7000) as source:
    reader = source.subscribe(start=0)
    try:
        for _ in range(10):
            event = reader.read(timeout=1)
            print(event.kind, event.generation, event.start, event.stop)
            if event.kind == "data":
                # event.data contains raw bytes. Keep credentials out of shared logs.
                continue
            if event.kind == "gap":
                # Discard incomplete parser state. Do not infer command success.
                break
            if event.kind == "end":
                break
    except TimeoutError:
        print("No data during this interval")
    finally:
        reader.close()
    print(asdict(source.snapshot()))
    print(source.log()[-5:])
~~~

For serial use, pass an already opened, exclusively owned binary port to
`Stream.serial(port)`. The adapter accepts a pySerial-compatible object with
`is_open`, `xonxoff=False`, positive `timeout` and `write_timeout` up to one
second, plus `read(size)`, `write(bytes)` and `close()`. The caller selects
the device, baud rate and control lines. Once attached, use the stream alone.
The adapter closes the port at shutdown. The library does not enumerate
hardware, install a driver or import pySerial.

## Offsets, logs and retention

- Each source opening gets a new opaque generation. All receive ranges are
  half-open byte offsets within that generation. A read boundary is not a
  message boundary. The monotonic timestamp records local receipt time.
- `subscribe()` starts at the current receive offset. `subscribe(start=n)`
  replays retained bytes before continuing live. A gap reports the exact
  evicted interval. Timeouts do not advance a cursor. Retained data or a gap
  precedes the final end record. Further reads raise `StopIteration`.
- Capacity defaults to 64 KiB, configurable from one byte to 1 MiB. At most
  1024 chunks and 32 active subscriptions are retained. Each reader should
  close its subscription when finished. Callers own any returned bytes they
  keep. This is a preview ring and can lose data.
- `snapshot()` is immutable. `log()` returns the last 256 immutable metadata
  records. Neither includes addresses, raw payloads, lease objects or driver
  messages. Attempt and sent ranges use separate transmit offsets. An
  unknown result marks a possibly partial write. The stream stops without
  retrying. A successful send records local transport acceptance only.

## Hand off writes

Call `owner = source.claim(seconds=30)` only after explicit authorization.
Pass the returned object to `source.send(owner, frame)` for a 1–65536 byte
frame and call `source.release(owner)` when finished. Leases last up to
300 seconds. Sending while another frame is in progress fails without
queueing. The read thread never writes a response.

An authorized controller can call `source.claim(takeover=True)`. This
revokes the old lease immediately and waits up to two seconds for the
current frame. If the wait expires there is no replacement lease. Bytes
already submitted cannot be recalled. Context exit revokes control, waits
for the reader to close the transport and reports a timeout after three
seconds if the underlying driver is stuck.

These checks coordinate one shared Python object. They do not control other
processes, independently opened endpoints, Tern panes or physical input.
Raw subscribers must be trusted. Share only metadata snapshots with
read-only observers. The separate `mint_automation.py` client works through
the Tern CLI and uses its own cooperative lock. Neither provides native
daemon arbitration, cross-session ownership or a lossless recorder.
