# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Exercise session-only SOCKS5 management with an isolated ConPTY and loopback SSH."""
import asyncio
from contextlib import AsyncExitStack, closing
import json
from pathlib import Path
import secrets
import sys
import tempfile

import asyncssh

from check_channel import attach
from check_routes import Endpoint, LOCAL, echo, reserved, released, round_trip
from check_socks import socks
from conpty_fixture import console


async def closed(pair):
    reader, writer = pair
    try:
        assert not await asyncio.wait_for(reader.read(), 2), "relay survived rule removal"
    finally:
        writer.close()
        await writer.wait_closed()


async def check(binary, root, stack, mode):
    endpoint = Endpoint("one", root)
    active, done = asyncio.Event(), asyncio.Event()
    incoming = bytearray()

    async def process(proc):
        active.set()
        while not done.is_set():
            try:
                data = await asyncio.wait_for(proc.stdin.read(256), .1)
            except (TimeoutError, asyncssh.TerminalSizeChanged):
                continue
            if not data:
                break
            incoming.extend(data)
        proc.exit(0)

    host = await endpoint.start(stack, process_factory=process, line_editor=False, encoding=None)
    service = await stack.enter_async_context(await asyncio.start_server(echo, LOCAL, 0))
    target = endpoint.allowed = service.sockets[0].getsockname()[1]
    async with AsyncExitStack() as ports:
        fixed, saved, moved, added = [
            ports.enter_context(closing(reserved())).getsockname()[1] for _ in range(4)
        ]
    host["forwards"] = [dict(direction="local", listen=fixed, host=LOCAL, port=target)]
    enabled = mode in ("enable", "busy")
    password = secrets.token_hex(12) if enabled else ""
    steps = []
    if mode != "unconfigured":
        listen = target if mode == "busy" else saved
        host["forwards"].append(dict(direction="dynamic", listen=listen, host="", port=0))
        steps.append(("留空跳过".encode(), password.encode() + b"\r"))
    initial = json.dumps([host]).encode()
    catalog = root / "fixture.json"
    catalog.write_bytes(initial)
    nonce, pids = secrets.token_hex(16), []
    path = rf"\\.\pipe\tern-mint-forward-{nonce}"
    shell = asyncio.create_task(console(
        binary, catalog, [], True, checked=True, files_channel=nonce, started=pids.append,
        steps=steps, absent=[password] if enabled else [], timeout=35))
    try:
        await asyncio.wait_for(active.wait(), 8)
        async with attach(path, pids[0]) as (pipe, reader):
            async def read():
                raw = await asyncio.to_thread(reader.readline)
                assert not password or password.encode() not in raw
                reply = json.loads(raw)
                assert reply["dynamic_ready"] is enabled
                return reply

            snapshot = await read()

            async def change(op, listen, error=None, revision=None, **fields):
                nonlocal snapshot
                current = snapshot["revision"]
                request = dict(op=op, revision=revision or current, listen=listen, **fields)
                await asyncio.to_thread(pipe.write, json.dumps(request).encode() + b"\n")
                snapshot = await read()
                assert snapshot["error"] == error, snapshot
                assert snapshot["revision"] == current + int(error is None)
                return snapshot["rules"]

            if not enabled:
                await change("socks", added, "noauth")
                await released(added)
                await round_trip(fixed)
                assert len(snapshot["rules"]) == 1
            elif mode == "busy":
                assert len(snapshot["rules"]) == 1
                assert len(await change("socks", added)) == 2
                stream = await socks(added, password, target)
                await round_trip(fixed)
            else:
                stream = await socks(saved, password, target)
                await change("stopsocks", fixed, "stale")
                await change("stop", saved, "stale")
                await change("socks", moved, "stale", previous=fixed)
                await change("set", moved, "stale", previous=saved, host=LOCAL, port=target)
                await change("socks", fixed, "busy", previous=saved)
                await change("socks", target, "busy", previous=saved)
                stream[1].write(b"still")
                assert await stream[0].readexactly(5) == b"still"
                old = snapshot["revision"]
                rules = await change("socks", moved, previous=saved)
                assert rules[1] == dict(temporary=True, rule=dict(
                    direction="dynamic", listen=moved, host="", port=0))
                await closed(stream)
                await released(saved)
                await change("stopsocks", moved, "stale", revision=old)
                await socks(moved, secrets.token_hex(12), target, reject=True)
                stream = await socks(moved, password, target)
                handshake = await asyncio.open_connection(LOCAL, moved)
                handshake[1].write(bytes([5, 1, 2]))
                assert await handshake[0].readexactly(2) == bytes([5, 2])
                assert len(await change("stopsocks", moved)) == 1
                await closed(stream)
                await closed(handshake)
                await released(moved)
                assert len(await change("socks", added)) == 2
                stream = await socks(added, password, target)
                await round_trip(fixed)
                assert endpoint.destinations == [(LOCAL, target)] * 4
    finally:
        done.set()
        await shell
    if enabled:
        await closed(stream)
        await released(added)
    assert not incoming and catalog.read_bytes() == initial and endpoint.logins == 1
    print(f"PASS {mode} · unchanged settings, one login, isolated PTY")


async def main(binary):
    for mode in ("enable", "busy", "skip", "unconfigured"):
        with tempfile.TemporaryDirectory(prefix="mint dynamic ") as tmp:
            async with asyncio.timeout(42), AsyncExitStack() as stack:
                await check(binary, Path(tmp), stack, mode)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
