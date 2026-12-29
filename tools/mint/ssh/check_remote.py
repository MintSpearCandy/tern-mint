# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Live reverse forwarding on one synthetic loopback SSH connection."""
import asyncio
from contextlib import AsyncExitStack, closing
import json
from pathlib import Path
import secrets
import sys
import tempfile

from check_channel import attach
from check_routes import Endpoint, LOCAL, echo, released, reserved, round_trip
from conpty_fixture import console


class Server(Endpoint):
    reject_cancel = False
    delay_cancel = False
    stop_count = 0

    def connection_made(self, conn):
        super().connection_made(conn)
        # This fixture alone simulates a server refusing cancellation.
        original = conn._process_cancel_tcpip_forward_global_request

        def cancel(packet):
            self.stop_count += 1
            if self.reject_cancel:
                self.reject_cancel = False
                conn._report_global_response(False)
            elif self.delay_cancel:
                self.delay_cancel = False

                async def deferred():
                    await self.cancel_gate.wait()
                    original(packet)

                asyncio.create_task(deferred())
            else:
                original(packet)

        conn._process_cancel_tcpip_forward_global_request = cancel

    async def server_requested(self, host, port):
        self.listeners.append((host, port))
        if host != LOCAL or port not in self.allowed_ports:
            return False
        if port == self.slow:
            self.waiting.set()
            await self.resume.wait()
        return True


async def check(binary, root, stack):
    active, done, typed = asyncio.Event(), asyncio.Event(), asyncio.Event()
    target = Server("one", root)
    target.cancel_gate = asyncio.Event()
    target.waiting, target.resume = asyncio.Event(), asyncio.Event()
    received = []

    async def process(proc):
        active.set()
        await target.waiting.wait()
        proc.stdout.write(b"READY\r\n")
        if await proc.stdin.readuntil(b"\r") == b"hello\r":
            proc.stdout.write(b"pty hello\r\n")
            typed.set()
        await done.wait()
        proc.exit(0)

    async def service(reader, writer):
        received.append(True)
        await echo(reader, writer)

    host = await target.start(stack, process_factory=process, line_editor=False, encoding=None)
    service = await stack.enter_async_context(await asyncio.start_server(service, LOCAL, 0))
    port = service.sockets[0].getsockname()[1]
    async with AsyncExitStack() as ports:
        original, created, slow, denied, again, last = [
            ports.enter_context(closing(reserved())).getsockname()[1] for _ in range(6)
        ]
    target.slow, target.allowed_ports = slow, {original, created, slow, again, last}
    host["forwards"] = [dict(direction="remote", listen=original, host=LOCAL, port=port)]
    catalog = root / "fixture.json"
    initial = json.dumps([host]).encode()
    catalog.write_bytes(initial)
    nonce, pids = secrets.token_hex(16), []
    path = rf"\\.\pipe\tern-mint-forward-{nonce}"
    files = rf"\\.\pipe\tern-mint-files-{nonce}"
    shell = asyncio.create_task(console(binary, catalog, [], True, started=pids.append,
                                        files_channel=nonce, checked=True, timeout=35))
    try:
        await asyncio.wait_for(active.wait(), 6)
        async with attach(files, pids[0]) as (_, file_reader):
            assert json.loads(await asyncio.to_thread(file_reader.readline))["event"] == "ready"
            async with attach(path, pids[0]) as (pipe, reader):
                async def read():
                    return json.loads(await asyncio.to_thread(reader.readline))

                snapshot = await read()
                assert snapshot["remote_control"] and snapshot["rules"][0]["phase"] == "active"

                async def change(op, listen=None, error=None, revision=None):
                    nonlocal snapshot
                    req = dict(op=op)
                    if listen is not None:
                        req.update(listen=listen, revision=revision or snapshot["revision"])
                    if op == "start":
                        req["port"] = port
                    await asyncio.to_thread(pipe.write, json.dumps(req).encode() + b"\n")
                    snapshot = await read()
                    assert snapshot["error"] == error, snapshot
                    return {row["rule"]["listen"]: row["phase"] for row in snapshot["rules"]}

                before = snapshot["revision"]
                await round_trip(original)
                assert await change("start", denied, "refused") == {original:"active"}
                await change("start", created, "stale", before)
                assert await change("start", created) == {original:"active", created:"active"}
                assert snapshot["rules"][1]["temporary"]
                await round_trip(created)
                await change("start", original, "retired")
                print("PASS rejected and stale opens, configured and temporary remote listeners")
                rx, tx = await asyncio.open_connection(LOCAL, created)
                tx.write(b"first")
                assert await rx.readexactly(5) == b"first"
                target.reject_cancel = True
                assert (await change("revoke", created))[created] == "blocked"
                assert not await asyncio.wait_for(rx.read(), 2)
                tx.close()
                await tx.wait_closed()
                count = len(received)
                rx, tx = await asyncio.open_connection(LOCAL, created)
                assert not await asyncio.wait_for(rx.read(), 2)
                tx.close()
                await tx.wait_closed()
                assert len(received) == count
                await round_trip(original)
                assert created not in await change("revoke", created)
                await released(created)
                await change("start", created, "retired")
                print("PASS refused stop cuts existing and subsequent relays, explicit retry and port retirement")

                task = asyncio.create_task(change("start", slow))
                await asyncio.wait_for(typed.wait(), 1.5)
                assert (await task)[slow] == "late"
                await change("revoke", original, "pending")
                count = len(received)
                target.resume.set()
                async with asyncio.timeout(4):
                    while slow in await change("list"):
                        await asyncio.sleep(.05)
                await released(slow)
                assert len(received) == count
                target.delay_cancel = True
                assert (await change("revoke", original))[original] == "unconfirmed"
                target.cancel_gate.set()
                async with asyncio.timeout(4):
                    while original in await change("list"):
                        await asyncio.sleep(.05)
                await released(original)
                print("PASS PTY responsive, late approval revoked without relaying, saved rule stopped")
                assert (await change("start", again))[again] == "active"
                assert (await change("start", last))[last] == "active"
                target.cancel_gate.clear()
                target.delay_cancel = True
                assert (await change("revoke", last))[last] == "unconfirmed"
                rx, tx = await asyncio.open_connection(LOCAL, again)
                tx.write(b"last")
                assert await rx.readexactly(4) == b"last"
                done.set()
                assert not await asyncio.wait_for(rx.read(), 3)
                target.cancel_gate.set()
                tx.close()
                await tx.wait_closed()
                async with asyncio.timeout(3):
                    while target.stop_count < 6:
                        await asyncio.sleep(.05)
                await released(again)
                await released(last)
                assert not shell.done()
                assert target.stop_count == 6
                print("PASS delayed cancel, shell exit cuts streams while file view remains attached")
        assert target.logins == 1 and catalog.read_bytes() == initial
        assert target.listeners == [(LOCAL,p) for p in (original,denied,created,slow,again,last)]
    finally:
        done.set()
        if not target.waiting.is_set():
            target.waiting.set()
        target.resume.set()
        target.cancel_gate.set()
        await shell
    print("PASS pinned loopback only, one login, independent files lease and unchanged settings")


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint remote ") as tmp:
        async with asyncio.timeout(45), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    asyncio.run(main(Path(sys.argv[1]).resolve(strict=True)), loop_factory=asyncio.SelectorEventLoop)
