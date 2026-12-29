# /// script
# requires-python = ">=3.12"
# dependencies = ["asyncssh==2.25.0"]
# ///
"""Windows ConPTY test for authenticated, loopback-only dynamic forwards."""

import argparse
import asyncio
from contextlib import AsyncExitStack, closing
import json
from pathlib import Path
import secrets
import sys
import tempfile

from check_routes import Endpoint, LOCAL, echo, released, reserved, round_trip
from conpty_fixture import console


async def socks(port, password, target, *, reject=False, denied=False):
    reader, writer = await asyncio.open_connection(LOCAL, port)
    keep = False
    try:
        writer.write(bytes([5, 2, 0, 2]))
        assert await reader.readexactly(2) == bytes([5, 2])
        writer.write(b"\x01\x04mint" + bytes([len(password)]) + password.encode())
        assert await reader.readexactly(2) == bytes([1, int(reject)])
        if reject:
            return
        payload = b"" if denied else secrets.token_bytes(8192)
        writer.write(b"\x05\x01\0\x01\x7f\0\0\x01" + target.to_bytes(2) + payload)
        assert await reader.readexactly(10) == bytes([5, int(denied), 0, 1]) + bytes(6)
        if denied:
            return
        assert await reader.readexactly(len(payload)) == payload
        keep = True
        return reader, writer
    finally:
        if not keep:
            writer.close()
            await writer.wait_closed()


async def check(binary, root, stack):
    endpoint = Endpoint("one", root)
    service = await stack.enter_async_context(await asyncio.start_server(echo, LOCAL, 0))
    endpoint.allowed = service.sockets[0].getsockname()[1]
    blocked = stack.enter_context(closing(reserved()))
    blocked.listen()
    busy = blocked.getsockname()[1]
    completed = []
    errors = []
    clients = []

    async def process(proc):
        try:
            assert await proc.stdin.readuntil(b"\r") == b"fixture\r", "unexpected login input"
            if mode == "enable":
                before = len(endpoint.destinations)
                await socks(dynamic, old, endpoint.allowed, reject=True)
                assert len(endpoint.destinations) == before, "rejected client opened SSH channel"
                clients.append(await socks(dynamic, password, endpoint.allowed))
                assert endpoint.destinations[before:] == [(LOCAL, endpoint.allowed)]
                # The server denies this destination. No premature success reply.
                await socks(dynamic, password, busy, denied=True)
            else:
                await released(dynamic)
            await asyncio.gather(round_trip(local), round_trip(remote))
            completed.append(mode)
            proc.exit(0)
        except Exception as exc:
            errors.append(exc)
            proc.exit(1)

    entry = await endpoint.start(stack, process_factory=process, line_editor=False, encoding=None)
    with closing(reserved()) as a, closing(reserved()) as b, closing(reserved()) as c:
        local, remote, dynamic = [s.getsockname()[1] for s in (a, b, c)]
    endpoint.listen = remote
    entry["login"] = [{"expect": "", "send": "fixture"}]
    entry["forwards"] = [
        dict(direction="local", listen=local, host=LOCAL, port=endpoint.allowed),
        dict(direction="remote", listen=remote, host=LOCAL, port=endpoint.allowed),
        dict(direction="dynamic", listen=dynamic, host="", port=0),
        dict(direction="dynamic", listen=busy, host="", port=0),
    ]
    catalog = root / "fixture.json"
    catalog.write_text(json.dumps([entry]), encoding="utf8")
    password = secrets.token_hex(12)
    for mode in ("enable", "enable", "skip", "invalid"):
        old = password
        password = secrets.token_hex(12) if mode == "enable" else ("short" if mode == "invalid" else "")
        try:
            await console(binary, catalog, [], True, checked=True,
                          visible=[f"{LOCAL}:{dynamic}", "mint", "不可用" if mode == "enable" else "已跳过"],
                          absent=[s for s in (old, password) if s],
                          steps=[("留空跳过".encode(), password.encode() + b"\r")])
        finally:
            if errors:
                raise errors[0]
        assert completed[-1] == mode
        await asyncio.gather(*(released(port) for port in (dynamic, local, remote)))
        while clients:
            reader, writer = clients.pop()
            try:
                assert not await asyncio.wait_for(reader.read(), 2), "relay survived shell"
            finally:
                writer.close()
                await writer.wait_closed()
        print(f"PASS {mode}: fixed pair, login, private prompt and release")
    assert completed == ["enable", "enable", "skip", "invalid"]


async def main(binary):
    with tempfile.TemporaryDirectory(prefix="mint socks ") as tmp:
        async with asyncio.timeout(60), AsyncExitStack() as stack:
            await check(binary, Path(tmp), stack)


if __name__ == "__main__":
    if not __debug__ or sys.platform != "win32":
        raise SystemExit("Run on Windows with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    asyncio.run(main(parser.parse_args().binary.resolve(strict=True)),
                loop_factory=asyncio.SelectorEventLoop)
