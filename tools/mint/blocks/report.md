# Send one local test report to Mint

Use this for a short Windows test run or to share just the totals when a
long run finishes. The IDE or test runner stays in charge of its process.
The client uses Windows CPython 3.11 or later with the built-in `_winapi`
and `ctypes` modules. It needs only [mint_report.py](mint_report.py).
Importing it leaves standard input, output and error alone.

## Try the demo

1. Select **Receive a Python test report** in the native Mint tool chooser
   or open [report.json](report.json) as a local definition. Review the
   local Python script and allow it to run. The receiver runs with your
   user permissions. Only open a copy you trust.
2. In a separate Windows terminal under the same login and elevation,
   run this command from the folder containing the client.

   ```powershell
   uv run --offline --no-project python -I -B mint_report.py --demo
   ```

3. Note the **PID** printed by the demo. Click **Run** in Mint, then
   type the displayed pairing code at the demo prompt. Keep the hyphens.
   The first number in the pairing code identifies the receiver.
4. In Mint, compare the requesting PID with the **demo PID**, and check
   the last four characters of the code. Accept only the request you
   started. The demo reports seven passes, one failure and two skips.

The receiver has **60 seconds from Run**, including pairing and approval.
For longer suites, start the receiver when the totals are ready. Decline,
cancel, timeout and disconnection end this pairing only. They do not stop
your external tests. A pending approval prompt can remain until you answer
or the receiver times out. An old approval cannot reconnect a client.

## Use the client from an IDE or pytest

Make the trusted client file importable in your test environment. From
an IDE console or a test runner hook, call one function on the reporting
thread. Supply the code from your own interactive prompt. Keep it out of
test logs, command-line arguments, environment variables and source files.

```python
import os
import mint_report

def publish(code, passed, failed, skipped):
    print("Reporting PID", os.getpid(), flush=True)
    try:
        with mint_report.attach(code) as report:
            report.progress(100)  # optional
            report.summary(passed=passed, failed=failed, skipped=skipped)
    except mint_report.ReportError:
        print("No confirmation from Mint. Keep the local test results.")
```

For example, a local pytest hook can call `publish` at the end of the
session with the three counts collected by the runner. Prompt outside
captured test input. Keep pytest's own exit status. A successful receiver
exit only means it finished handling the request. **Read the report** to
distinguish submitted counts, a declined request or no report. A client
that loses its acknowledgement cannot tell whether the totals arrived.
The final acknowledgement means the tool host accepted the totals.
Cancelling or closing the tool may still clear its display. There is no
automatic retry.

## Limits and trust

- One client per run, with a new code each time. Up to 32 progress
  updates from 0 to 100 and one final set of counts from 0 to 999,999
  each. All values are integers. The client waits for approval and each
  acknowledgement, so avoid calling it on an IDE's UI thread.
- The local message pipe accepts only version 1 and fixed JSON fields,
  at most 256 bytes per message. The receiver issues a fresh ticket for
  each permitted message after approval. No names, paths, logs, questions,
  commands, snippet references or terminal input are accepted.
- Both sides check Windows process identity, user, login, session and
  elevation. The client pins the server process before opening the pipe
  and disables impersonation. The receiver rejects remote pipe clients.
  Nothing connects to the network or the Mint daemon.
- A PID identifies a process. It cannot establish code trust or verify test
  results. Pair only with your own local program. Someone who can see
  a code could consume its one connection. Decline unexpected requests
  and start a new run. The receiver and SDK do not save codes.
