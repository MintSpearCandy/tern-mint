"""Offline Windows Surface checks. Pass --client for a real AsyncSSH loopback."""
from __future__ import annotations

import argparse
import asyncio
import json
import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from threading import Event
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mint_catalog
from mint_sftp import LIMIT, PAGE, listing, safe_name
from mint_panel import Panel


def write(path, value):
    path.write_text(json.dumps(value), encoding="utf-8")


def host(root, port=22, fingerprint="SHA256:" + "A" * 43, prompt=False):
    row = dict(id="lab", group="test", identity=str(root / "local key"), prompt=prompt,
               user="fixture", host="127.0.0.1", port=port, fingerprint=fingerprint)
    write(root / "hosts.json", [row])


def setup(root, pool, destination=True):
    config = root / "workbench.json"
    write(config, {"connections": "connections.json"})
    data = {"ssh": "hosts.json"}
    if destination:
        data["downloadDir"] = str(root / "download")
    write(root / "connections.json", data)
    with patch("mint_panel.invoke", return_value=[]):
        panel = Panel({"Profile": "test", "Executable": "unused.exe"}, config, pool, "connections")
        settle(panel)
    return panel


def settle(panel):
    if panel.pending:
        try:
            panel.pending.result(timeout=15)
        finally:
            panel.poll()


def events(panel):
    def walk(nodes):
        for node in nodes:
            if node.kind == "button" and not node.props["disabled"]:
                yield node.props["role"].removeprefix("desk."), node.props["actions"]["click"]
            yield from walk(node.children or [])

    view = panel.view()
    return dict(walk(view["main"] + view["dock"]))


def click(panel, role):
    panel.click(events(panel)[role])


def item(name, kind="file", size=3):
    return {"name": name, "kind": kind, "size": size}


class BrowserTests(unittest.TestCase):
    def setUp(self):
        root = self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="mint sftp ")))
        self.dest = root / "download"
        self.dest.mkdir()
        host(root)
        (root / "local key").touch()
        exe = root / "ssh/target/debug/mint-ssh.exe"
        exe.parent.mkdir(parents=True)
        exe.touch()
        self.enterContext(patch.object(mint_catalog, "TOOLS", root))
        self.pool = self.enterContext(ThreadPoolExecutor(1))
        self.panel = setup(root, self.pool)
        self.calls = self.enterContext(patch("mint_sftp.subprocess.run", side_effect=self.run_client))
        self.items = [item("report.txt")]
        self.save = lambda path: path.write_bytes(b"abc")

    def run_client(self, argv, **kwargs):
        self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
        self.assertEqual(argv[1:5], ["--expected-sha256", self.panel.digest(self.root / "hosts.json"),
                                     str(self.root / "hosts.json"), "lab"])
        raw = b""
        if argv[5] == "list-json":
            raw = json.dumps(dict(entries=self.items, truncated=False)).encode()
        else:
            self.assertEqual(argv[5], "get")
            self.assertEqual(argv[8:], ["--max-bytes", str(LIMIT)])
            self.save(Path(argv[7]))
        return subprocess.CompletedProcess(argv, 0, raw)

    def act(self, *roles):
        for role in roles:
            click(self.panel, role)
            settle(self.panel)

    def preview(self):
        self.act("catalog-item-0")
        self.calls.assert_not_called()
        self.act("sftp-open", "sftp-row-0")
        self.assertEqual(self.calls.call_count, 1)

    def test_browse_and_download_once(self):
        self.items = [item(f"part-{i}") for i in range(PAGE)] + [item("logs", "dir", None)]
        self.act("catalog-item-0", "sftp-open", "sftp-next", "sftp-row-0", "sftp-prev")
        self.assertNotIn("sftp-download", events(self.panel))
        self.assertEqual(self.calls.call_count, 1)
        self.act("sftp-row-0", "sftp-up")
        self.items = [item("report.txt")]
        self.act("sftp-row-0", "sftp-row-0")
        self.assertEqual([call.args[0][-1] for call in self.calls.call_args_list], [".", "logs", ".", "logs"])
        self.assertFalse(list(self.dest.iterdir()))
        confirm = events(self.panel)["sftp-download"]
        self.panel.click(confirm)
        settle(self.panel)
        self.panel.click(confirm)
        self.assertEqual(self.calls.call_count, 5)
        self.assertEqual(self.calls.call_args.args[0][6], "logs/report.txt")
        self.assertEqual((self.dest / "report.txt").read_bytes(), b"abc")
        self.assertNotIn("sftp-download", events(self.panel))
        self.act("sftp-back")
        self.assertIn("sftp-open", events(self.panel))

    def test_prompt_and_missing_download_dir(self):
        host(self.root, prompt=True)
        self.panel = setup(self.root, self.pool)
        self.act("catalog-item-0")
        self.assertNotIn("sftp-open", events(self.panel))
        host(self.root)
        self.panel = setup(self.root, self.pool, destination=False)
        self.preview()
        self.assertNotIn("sftp-download", events(self.panel))

    def test_changed_configuration(self):
        self.preview()
        host(self.root, port=2022)
        with self.assertRaises(ValueError):
            self.act("sftp-download")
        self.assertEqual(self.calls.call_count, 1)
        self.assertFalse(list(self.dest.iterdir()))

    def test_untrusted_directory(self):
        self.preview()
        self.dest.rmdir()
        alternate = self.root / "outside"
        alternate.mkdir()
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        with subprocess.Popen([shell, "-NoProfile", "-NonInteractive", "-Command",
                               "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path download -Target outside"],
                              creationflags=subprocess.CREATE_NO_WINDOW, cwd=self.root,
                              stdout=subprocess.DEVNULL) as proc:
            self.assertEqual(proc.wait(10), 0)
        try:
            # TEMP can use the short DOS alias for the runner's profile.
            # Prove the junction points at this directory by file identity.
            self.assertTrue(self.dest.samefile(alternate))
            with self.assertRaises(ValueError):
                self.act("sftp-download")
        finally:
            self.dest.rmdir()
        self.assertEqual(self.calls.call_count, 1)
        self.assertFalse(list(alternate.iterdir()))

    def test_pending_and_stale_confirmation(self):
        waiting, release = Event(), Event()

        def slow(*args, **kwargs):
            waiting.set()
            if not release.wait(5):
                raise TimeoutError
            return self.run_client(*args, **kwargs)

        self.calls.side_effect = slow
        self.act("catalog-item-0")
        try:
            click(self.panel, "sftp-open")
            self.assertTrue(waiting.wait(2))
            self.assertNotIn("sftp-row-0", events(self.panel))
            self.assertFalse(self.panel.pending.done())
        finally:
            release.set()
        settle(self.panel)
        self.act("sftp-row-0")
        old_action = events(self.panel)["sftp-download"]
        self.act("sftp-refresh", "sftp-row-0")
        self.panel.click(old_action)
        self.assertIsNone(self.panel.pending)
        self.assertEqual(self.calls.call_count, 2)

    def test_existing_destination(self):
        self.preview()
        file = self.dest / "report.txt"
        file.write_bytes(b"original")
        with self.assertRaises(ValueError):
            self.act("sftp-download")
        self.assertEqual(self.calls.call_count, 1)
        self.assertEqual(file.read_bytes(), b"original")

    def test_destination_race(self):
        self.preview()
        file = self.dest / "report.txt"

        def simultaneous(stage):
            file.write_bytes(b"concurrent")
            stage.write_bytes(b"abc")

        self.save = simultaneous
        with self.assertRaises(ValueError):
            self.act("sftp-download")
        self.assertEqual(file.read_bytes(), b"concurrent")
        self.assertEqual(list(self.dest.iterdir()), [file])

    def test_changed_size_or_timeout(self):
        self.preview()
        self.save = lambda path: path.write_bytes(b"grew")
        with self.assertRaises(ValueError):
            self.act("sftp-download")
        self.assertFalse(list(self.dest.iterdir()))
        self.calls.side_effect = subprocess.TimeoutExpired("mint-ssh", 120)
        with self.assertRaises(ValueError):
            self.act("sftp-row-0", "sftp-download")
        self.assertFalse(list(self.dest.iterdir()))
        self.assertIn("sftp-refresh", events(self.panel))

    def test_unsupported(self):
        self.items = [item("large", size=LIMIT + 1), item("unknown", size=None),
                      item("link", "link"), item("device", "other"), item("aux.txt")]
        self.act("catalog-item-0", "sftp-open")
        self.assertFalse(any(e.startswith("sftp-row-") for e in events(self.panel)))
        self.assertFalse(list(self.dest.iterdir()))
        for name in ("..", ".", "/foo", "C:bar", "a\\b", "b:ads", "NUL.log", "PRN .txt", "a.",
                     "CONOUT$", "COM¹.txt", "Lpt1", "foo ", "\n", "\u202eexe"):
            self.assertFalse(safe_name(name), name)
        for bad in ([item("../file")], [item("one")] * 2, [item("bad", size=True)]):
            with self.assertRaises(ValueError):
                listing((), json.dumps(dict(entries=bad, truncated=False)).encode())


async def loopback(exe):
    import asyncssh

    private = asyncssh.generate_private_key("ssh-ed25519")
    host_key = asyncssh.generate_private_key("ssh-ed25519")
    requests = []

    class Server(asyncssh.SSHServer):
        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "fixture" and key == private.convert_to_public()

    with tempfile.TemporaryDirectory(prefix="SFTP fixtures ") as tmp, ThreadPoolExecutor(1) as pool:
        root = Path(tmp)
        (root / "local key").write_bytes(private.export_private_key("openssh"))
        (root / "download").mkdir()
        remote = root / "remote"
        (remote / "logs").mkdir(parents=True)
        name = "样本 01.txt"
        (remote / "logs" / name).write_bytes(b"a\x00b")

        def files(chan):
            requests.append("connected")
            return asyncssh.SFTPServer(chan, chroot=str(remote))

        async with await asyncssh.listen("127.0.0.1", 0, server_factory=Server, server_host_keys=[host_key],
                                         sftp_factory=files) as server:
            host(root, server.get_port(), host_key.get_fingerprint())
            panel = setup(root, pool)
            with patch.object(mint_catalog, "TOOLS", exe.parents[3]):
                assert exe == mint_catalog.TOOLS / "ssh/target/debug/mint-ssh.exe"
                click(panel, "catalog-item-0")
                assert not requests
                for role in ("sftp-open", "sftp-row-0", "sftp-row-0", "sftp-download"):
                    click(panel, role)
                    await asyncio.to_thread(settle, panel)
                assert requests == ["connected"] * 3
                assert (root / "download" / name).read_bytes() == b"a\x00b"
                print("PASS real SFTP list, descend, preview, download")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client", type=Path)
    args = parser.parse_args()
    result = unittest.main(argv=[sys.argv[0]], exit=False).result
    if not result.wasSuccessful():
        raise SystemExit(1)
    if args.client:
        asyncio.run(loopback(args.client.resolve(strict=True)))
