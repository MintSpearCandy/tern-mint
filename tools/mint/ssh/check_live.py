# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Exercise the SSH shell's isolated forwarding channel in a hidden Windows ConPTY."""

import asyncio
from contextlib import AsyncExitStack, closing
import json
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

from check_channel import attach
from check_routes import Endpoint, LOCAL, echo, released, reserved, round_trip
from conpty_fixture import console


async def check(binary, root, stack):
    target = Endpoint("one", root)
    done, active = asyncio.Event(), asyncio.Event()
    errors = []

    async def process(proc):
        try:
            active.set()
            await done.wait()
            proc.stdout.write(b"READY\r\n")
            assert await proc.stdin.readuntil(b"\r") == b"hello\r", "unexpected PTY input"
            proc.stdout.write(b"pty hello\r\n")
            proc.exit(0)
        except Exception as error:
            errors.append(error)
            proc.exit(1)

    host = await target.start(stack, process_factory=process, line_editor=False, encoding=None)
    service = await stack.enter_async_context(await asyncio.start_server(echo, LOCAL, 0))
    target.allowed = service.sockets[0].getsockname()[1]
    busy = stack.enter_context(closing(reserved()))
    busy.listen()
    with closing(reserved()) as a, closing(reserved()) as b, closing(reserved()) as c:
        saved, live, moved = [s.getsockname()[1] for s in (a, b, c)]
    catalog = root / "fixture.json"
    host["forwards"] = [dict(direction="local", listen=saved, host=LOCAL, port=target.allowed)]
    initial = json.dumps([host]).encode()
    catalog.write_bytes(initial)
    nonce, pids = secrets.token_hex(16), []
    path = rf"\\.\pipe\tern-mint-forward-{nonce}"
    files = rf"\\.\pipe\tern-mint-files-{nonce}"
    shell = asyncio.create_task(console(binary, catalog, [], True, started=pids.append,
                                        files_channel=nonce, checked=True, timeout=25))
    try:
        await asyncio.wait_for(active.wait(), 6)
        # Even a process running under the same account cannot borrow this launch.
        await asyncio.to_thread(subprocess.run, [sys.executable, "-B",
                    str(Path(__file__).with_name("check_channel.py")), path, str(pids[0])],
                    check=True, timeout=6, creationflags=subprocess.CREATE_NO_WINDOW)
        async with attach(files, pids[0]) as (_, file_reader):
            assert json.loads(await asyncio.to_thread(file_reader.readline))["event"] == "ready"
            async with attach(path, pids[0]) as (pipe, reader):
                async def read():
                    return json.loads(await asyncio.to_thread(reader.readline))

                async def send(op, revision, expected=None, **options):
                    line = json.dumps(dict(op=op, revision=revision, **options)).encode() + b"\n"
                    await asyncio.to_thread(pipe.write, line)
                    reply = await read()
                    assert reply["error"] == expected, reply
                    assert reply["revision"] == (revision + 1 if not expected else current)
                    return reply

                snapshot = await read()
                current = snapshot["revision"]
                assert snapshot["rules"] == [{"rule": host["forwards"][0], "temporary": False}]
                await round_trip(saved)
                fields = dict(host=LOCAL, port=target.allowed)
                reply = await send("set", current, listen=live, **fields)
                stale = current
                current = reply["revision"]
                assert reply["rules"][1]["temporary"]
                await round_trip(live)
                await send("stop", stale, "stale", listen=live)
                await send("set", current, "invalid", listen=live, host="bad\nname", port=80)
                await send("set", current, "busy", listen=saved, previous=live, **fields)
                await send("set", current, "busy", listen=busy.getsockname()[1], previous=live, **fields)
                await round_trip(live)
                rx, tx = await asyncio.open_connection(LOCAL, live)
                tx.write(b"first")
                assert await rx.readexactly(5) == b"first"
                await send("set", current, "same", previous=live, listen=live, **fields)
                tx.write(b"still")
                assert await rx.readexactly(5) == b"still"
                current = (await send("set", current, previous=live, listen=moved, **fields))["revision"]
                assert not await asyncio.wait_for(rx.read(), 2)
                tx.close()
                await tx.wait_closed()
                await released(live)
                await round_trip(moved)
                await round_trip(saved)
                print("PASS add, stale and busy rejection, atomic move and relay teardown")
            async with attach(path, pids[0]) as (pipe, reader):
                assert (await read())["revision"] == current
                await send("stop", stale, "stale", listen=moved)
                current = (await send("stop", current, listen=moved))["revision"]
                await released(moved)
                second = await stack.enter_async_context(await asyncio.start_server(echo, LOCAL, 0))
                target.allowed = second.sockets[0].getsockname()[1]
                reply = await send("set", current, previous=saved, listen=saved,
                                   host=LOCAL, port=target.allowed)
                assert reply["rules"][0]["temporary"]
                await round_trip(saved)
                assert target.destinations[-1] == (LOCAL, target.allowed)
                print("PASS reconnect, stop, edit configured rule, independent file lease")
        assert target.logins == 1 and catalog.read_bytes() == initial
    finally:
        done.set()
        await shell
    assert not errors
    await released(saved)
    print("PASS one authentication, unchanged catalog, clean PTY and shell release")


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint live ") as tmp:
        async with asyncio.timeout(40), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
