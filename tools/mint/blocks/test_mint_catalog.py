"""Windows-only offline catalog checks, including real loopback PTYs."""
import argparse
import asyncio
import hashlib
import json
import os
import re
import shutil
import sqlite3
import stat
import subprocess
import sys
import uuid
from contextlib import contextmanager
from pathlib import Path

import asyncssh

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mint_panel
import mint_runtime
from mint_catalog import Catalog, command, parse_entry


class Panel:
    read = mint_panel.Panel.read

    def __init__(self, root, options):
        self.root = root
        self.options = options
        self.definitions = {}
        self.pending = []

    def definition(self, name):
        path = self.root / name
        return path, self.read(path)

    def check_files(self):
        for path, data in self.definitions.items():
            if mint_runtime.local_bytes(path) != data:
                raise ValueError("changed")

    def digest(self, path):
        return hashlib.sha256(self.definitions[path]).hexdigest()

    def submit(self, fn, entry):
        self.pending.append((fn, entry))


def cli(options, *args):
    return mint_runtime.invoke(options, "cli", Capture=True, TernArgs=list(args))[0]


@contextmanager
def isolated(exe):
    name = "qa-" + uuid.uuid4().hex
    options = {"Profile": name, "Executable": str(exe)}
    desc = mint_runtime.invoke(options, "cli", Describe=True)[0]
    root = Path(desc["Config"])
    expected = Path(os.environ["LOCALAPPDATA"]) / "TernMint/Profiles" / (desc["Level"] + "-" + name)
    assert root == expected and root.resolve() == root
    root.mkdir(parents=True)
    env = {k: v for k, v in os.environ.items() if not k.startswith("TERN_")}
    env.update(TERN_DAEMON_SOCKET=desc["Socket"], TERN_CONFIG_DIR=str(root))
    daemon = None
    try:
        daemon = subprocess.Popen([exe, "daemon"], env=env, cwd=root, stdin=subprocess.DEVNULL,
                                  stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                  creationflags=subprocess.CREATE_NO_WINDOW)
        for _ in range(20):
            assert daemon.poll() is None
            try:
                cli(options, "ls", "--json")
                break
            except ValueError:
                continue
        else:
            raise RuntimeError("daemon not ready")
        fixtures = root / "test fixtures"
        fixtures.mkdir()
        cli(options, "new", "session", "fixture", "--cwd", str(fixtures), "--json", "--keep-open",
            "--direct", "--", str(Path(os.environ["SystemRoot"]) / "System32/cmd.exe"), "/d", "/c", "echo", "ready")
        yield Panel(fixtures, options)
    finally:
        if daemon is not None and daemon.poll() is None:
            try:
                cli(options, "daemon", "stop")
                daemon.wait(timeout=15)
            except (ValueError, subprocess.TimeoutExpired):
                daemon.kill()
                daemon.wait()
        if root.resolve(strict=True) == expected and not root.lstat().st_file_attributes & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            shutil.rmtree(root)


def write(path, data):
    path.write_text(json.dumps(data), encoding="utf-8")


def expect_error(fn, *args):
    try:
        fn(*args)
    except ValueError:
        return
    raise AssertionError("Invalid input accepted")


def render(catalog):
    main, controls = [], []
    catalog.view(main, controls, lambda title, key, **flags: key,
                 lambda title, *args: title, lambda items, key: items)
    return main, controls


def offline(panel, spec, items):
    assert render(Catalog(panel, {}, panel.definition))[0]
    source = panel.root / "connections.json"
    for patch in ({"send": True}, {"password": "bad"}, {"host": "foo.invalid"},
                  {"port": True}, {"port": 65536}, {"receiveMs": -1}):
        expect_error(parse_entry, source, {**items[0], **patch}, "items")
    write(source, {"items": [items[0], {**items[0], "id": items[0]["id"].upper()}]})
    expect_error(Catalog, panel, spec, panel.definition)
    panel.definitions.clear()
    write(source, {"items": [{**items[0], "id": f"test{i:02}"} for i in range(11)]})
    catalog = Catalog(panel, spec, panel.definition)
    catalog.dispatch("catalog-item-10")
    assert catalog.selected is None and "catalog-next" in render(catalog)[1]
    catalog.dispatch("catalog-next")
    catalog.dispatch("catalog-item-10")
    assert "catalog-open-10" in render(catalog)[1]
    catalog.dispatch("catalog-open-10")
    fn, entry = panel.pending.pop()
    write(source, {})
    expect_error(fn, entry)
    panel.definitions.clear()

    links = panel.root / "ambiguous.json"
    for address in ("010.0.0.1", "127.1", "0x7f000001"):
        web = dict(id="site", group="local", type="web", url=f"http://{address}/")
        expect_error(parse_entry, links, web, "endpoints")
        expect_error(parse_entry, source, {**items[2], "host": address}, "items")
        write(links, [web])
        expect_error(lambda: mint_runtime.invoke(panel.options, "endpoints", Catalog=str(links), Describe=True))


def changed_after_preview(panel, catalog):
    for entry in catalog.rows:
        if entry.kind not in ("web", "ssh"):
            continue
        expected = panel.digest(entry.source)
        original = entry.source.read_bytes()
        # An edit after the panel's preflight must fail in the final reader,
        # even when the parsed records and IDs are identical.
        entry.source.write_bytes(original + b" ")
        try:
            if entry.kind == "web":
                expect_error(lambda: mint_runtime.invoke(panel.options, "endpoints", Catalog=str(entry.source),
                                                      Id=entry.name, ExpectedSha256=expected, Describe=True))
            else:
                proc = subprocess.run(command(entry, panel.options["Executable"], expected),
                                      creationflags=subprocess.CREATE_NO_WINDOW, capture_output=True, timeout=10)
                assert proc.returncode and b"Inventory changed" in proc.stderr, proc
        finally:
            entry.source.write_bytes(original)


async def loopback(panel):
    root = panel.root
    private = asyncssh.generate_private_key("ssh-ed25519")
    host = asyncssh.generate_private_key("ssh-ed25519")
    key = root / "test key"
    key.write_bytes(private.export_private_key("openssh"))
    seen = []
    payloads = []

    class Endpoint(asyncssh.SSHServer):
        def connection_made(self, conn):
            seen.append("ssh")

        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "tester" and key == private.convert_to_public()

    async def shell(proc):
        assert proc.command is None and proc.get_terminal_type()
        proc.stdout.write("MINT_SSH_OK\r\n")
        proc.exit(0)

    async def talk(reader, writer):
        seen.append("tcp")
        writer.write(b"ABC")
        await writer.drain()
        payloads.append(await asyncio.wait_for(reader.read(), 8))
        writer.close()

    async with await asyncssh.listen("127.0.0.1", 0, server_factory=Endpoint, server_host_keys=[host],
                                     process_factory=shell) as ssh, await asyncio.start_server(talk, "127.0.0.1", 0) as tcp:
        items = [
            dict(id="stream", group="lab/devices", type="tcp", host="127.0.0.1",
                 port=tcp.sockets[0].getsockname()[1], receiveMs=500),
            dict(id="radio", group="lab/devices", type="serial", port="COM7", baud=115200),
            dict(id="desktop", group="lab", type="rdp", host="127.0.0.1"),
        ]
        spec = {"connections": "connections.json"}
        offline(panel, spec, items)
        write(root / "hosts.json", [dict(id="board", group="lab/hosts", host="127.0.0.1", port=ssh.get_port(),
                                         user="tester", identity=str(key), fingerprint=host.get_fingerprint())])
        db = sqlite3.connect(root / "test.db")
        db.execute("CREATE TABLE demo(id)")
        db.close()
        write(root / "links.json", [
            dict(id="site", group="local", type="web", url="HTTP://127.0.0.1:8000"),
            dict(id="data", group="local", type="sqlite", path="test.db"),
        ])
        write(root / "connections.json", dict(ssh="hosts.json", endpoints="links.json", items=items))
        catalog = Catalog(panel, spec, panel.definition)
        assert len(catalog.rows) == 6
        assert next(row.target for row in catalog.rows if row.kind == "web") == "http://127.0.0.1:8000/"
        changed_after_preview(panel, catalog)
        catalog.dispatch(f"catalog-group-{catalog.groups.index('lab')}")
        assert len(catalog.filtered()) == 4
        for i, entry in enumerate(catalog.rows):
            if entry.kind in ("serial", "rdp"):
                flag = "-Probe" if entry.kind == "rdp" else "-Describe"
                output = subprocess.run([*command(entry, panel.options["Executable"]), flag],
                                        creationflags=subprocess.CREATE_NO_WINDOW, capture_output=True,
                                        check=True, timeout=30)
                if entry.kind == "rdp":
                    assert re.search(rb"Connected\s*:\s*0\b", output.stdout), output
                    assert re.search(rb"Disposed\s*:\s*True\b", output.stdout), output
                else:
                    assert b"COM7" in output.stdout and re.search(rb"TotalSendBytes\s*:\s*0\b", output.stdout), output
            elif entry.kind in ("web", "sqlite"):
                target = mint_runtime.invoke(panel.options, "endpoints", Catalog=str(entry.source),
                                          Id=entry.name, Describe=True,
                                          ExpectedSha256=panel.digest(entry.source))[0]["Target"]
                assert entry.target == target
        assert not seen
        blocks = set()
        for kind in ("ssh", "ssh", "tcp"):
            i = next(i for i, row in enumerate(catalog.rows) if row.kind == kind)
            catalog.dispatch(f"catalog-open-{i}")
            assert not panel.pending
            catalog.dispatch(f"catalog-item-{i}")
            assert f"catalog-open-{i}" in render(catalog)[1] and not panel.pending
            assert len(seen) == len(blocks)
            catalog.dispatch(f"catalog-open-{i}")
            catalog.dispatch(f"catalog-open-{i}")
            assert len(panel.pending) == 1
            fn, row = panel.pending.pop()
            message = await asyncio.to_thread(fn, row)
            block = re.search(r"Block (\d+)", message)[1]
            assert block not in blocks
            blocks.add(block)
            for _ in range(15):
                await asyncio.sleep(.3)
                output = await asyncio.to_thread(cli, panel.options, "capture", block, "--scrollback")
                if ("MINT_SSH_OK" if kind == "ssh" else "received 3 bytes") in output:
                    break
            else:
                raise AssertionError(output)
        assert seen == ["ssh", "ssh", "tcp"] and payloads == [b""]
        for _ in range(10):
            tree = json.loads(await asyncio.to_thread(cli, panel.options, "ls", "--json"))
            finished = {str(b["id"]) for s in tree["sessions"] for t in s["tabs"] for b in t["blocks"]
                        if b.get("exited") == 0}
            if blocks <= finished:
                break
            await asyncio.sleep(.2)
        else:
            raise AssertionError(tree)
        print("PASS: six types, group/page/preview, changed config, two SSH PTYs, receive-only TCP")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--executable", type=Path, required=True)
    with isolated(parser.parse_args().executable.resolve(strict=True)) as panel:
        asyncio.run(loopback(panel))
