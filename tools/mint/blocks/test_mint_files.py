"""Offline Surface tests. Supply --client for native SFTP over loopback."""
from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor, wait
from pathlib import Path
from threading import Event
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mint_files
from mint_sftp import LIMIT, PAGE, listing, safe_name
from tern_sdk.reconcile import View


def fixture(root, *, client=None, prompt=False, port=22, fingerprint="SHA256:" + "A" * 43):
    row = dict(id="a" * 32, group="manager", host="127.0.0.1", port=port, user="tester",
               identity=str(root / "local key"), fingerprint=fingerprint, prompt=prompt)
    catalog = root / "shell-test.json"
    data = json.dumps([row]).encode()
    catalog.write_bytes(data)
    target = root / "下载"
    target.mkdir(exist_ok=True)
    return mint_files.arguments(["--downloads", str(target), str(client or root / "mint-ssh.exe"),
                                 "--expected-sha256", hashlib.sha256(data).hexdigest(), str(catalog), row["id"]])


def controls(panel):
    view = panel.view()
    View.build(view)
    actions = {}

    def walk(nodes):
        for node in nodes:
            if (node.kind == "button" and node.props["role"].startswith("files.sftp-")
                    and not node.props["disabled"]):
                actions[node.props["role"].removeprefix("files.sftp-")] = node.props["actions"]["click"]
            walk(node.children)

    walk(view["main"] + view["dock"])
    return actions


def settle(panel):
    if panel.pending:
        if wait([panel.pending], timeout=10).not_done:
            raise TimeoutError
        panel.poll()


def item(name, kind="file", size=3):
    return dict(name=name, kind=kind, size=size)


class FileTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="Mint files ")))
        self.pool = self.enterContext(ThreadPoolExecutor(1))
        self.args = fixture(self.root)
        self.target = self.args.downloads / "结果 01.txt"
        self.entries = [item(self.target.name)]

    def reply(self, timeout):
        argv = self.popen.call_args.args[0]
        if argv[5] == "list-json":
            return json.dumps(dict(entries=self.entries, truncated=False)).encode(), None
        Path(argv[7]).write_bytes(b"abc")
        return b"", None

    def start(self):
        self.popen = self.enterContext(patch("mint_files.subprocess.Popen"))
        self.child = self.popen.return_value
        self.child.returncode = 0
        self.child.communicate.side_effect = self.reply
        self.panel = mint_files.Files(self.args, self.pool)
        self.addCleanup(self.panel.close)
        settle(self.panel)

    def act(self, *roles):
        for role in roles:
            self.panel.click(controls(self.panel)[role])
            settle(self.panel)

    def test_open_only_the_local_download_folder_on_request(self):
        self.start()
        with patch("mint_files.os.startfile") as show:
            self.act("row-0")
            show.assert_not_called()
            self.act("folder")
            show.assert_called_once_with(self.args.downloads, "explore")
            self.assertFalse(self.target.exists())

    def test_navigation_confirm_and_stale_actions(self):
        self.entries = [item("logs", "dir", None)] + [item(str(i)) for i in range(PAGE)]
        self.start()
        self.act("next", "row-0", "prev")
        self.assertNotIn("download", controls(self.panel))
        self.act("row-0", "up")
        self.entries = [item(self.target.name)]
        self.act("row-0", "row-0")
        preview = "\n".join(span["t"] for node in self.panel.view()["dock"]
                            for span in node.props.get("spans", []))
        self.assertIn("logs/" + self.target.name, preview)
        self.assertIn(str(self.target), preview)
        old = controls(self.panel)["download"]
        self.act("refresh", "row-0")
        self.panel.click(old)
        self.assertEqual([c.args[0][-1] for c in self.popen.call_args_list], [".", "logs", ".", "logs", "logs"])
        self.assertFalse(self.target.exists())
        self.act("download")
        self.assertEqual(self.target.read_bytes(), b"abc")
        argv = self.popen.call_args.args[0]
        self.assertEqual(argv[1:7], ["--expected-sha256", self.args.expected_sha256,
                                      str(self.args.catalog), self.args.id, "get", "logs/" + self.target.name])
        self.assertEqual(argv[8:], ["--max-bytes", str(LIMIT)])
        self.assertNotIn("download", controls(self.panel))
        self.target.write_bytes(b"original")
        self.act("row-0", "download")
        self.assertEqual(self.target.read_bytes(), b"original")
        self.assertEqual(self.popen.call_count, 6)
        self.assertTrue(self.panel.message)

    def test_changed_inventory_and_prompt_never_spawn(self):
        self.args.catalog.write_bytes(b"[]")
        self.start()
        self.assertFalse(controls(self.panel))
        self.assertTrue(self.panel.message)
        self.args = fixture(self.root, prompt=True)
        self.start()
        self.assertFalse(controls(self.panel))
        self.assertIn("口令", self.panel.message)
        self.popen.assert_not_called()

    def test_disabled_entries_and_bad_destinations(self):
        self.entries = [item("link", "link"), item("COM1.txt"), item("huge", size=LIMIT + 1),
                        item("unknown", size=None)]
        self.args.downloads = Path(r"\\server\share\downloads")
        self.start()
        self.assertEqual(set(controls(self.panel)), {"refresh"})
        self.entries = [item("small")]
        self.act("refresh", "row-0")
        self.assertNotIn("download", controls(self.panel))
        self.assertEqual(self.popen.call_count, 2)

    def test_unsafe_names_and_malformed_lists(self):
        for name in ("..", ".", "/foo", "C:bar", "a\\b", "b:ads", "NUL.log", "PRN .txt", "a.",
                     "CONOUT$", "COM¹.txt", "Lpt1", "foo ", "\n", "\u202eexe"):
            self.assertFalse(safe_name(name), name)
        for bad in ([item("../file")], [item("one")] * 2, [item("bad", size=True)]):
            with self.assertRaises(ValueError):
                listing((), json.dumps(dict(entries=bad, truncated=False)).encode())

    def test_download_directory_replaced_with_junction_after_preview(self):
        real_popen = subprocess.Popen
        self.start()
        self.act("row-0")
        outside = self.root / "outside"
        outside.mkdir()
        self.args.downloads.rmdir()
        shell = Path(os.environ["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        # Use the unpatched constructor to create a real local junction.
        create = "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:DEST -Target outside"
        with real_popen([shell, "-NoProfile", "-NonInteractive", "-Command", create],
                        creationflags=subprocess.CREATE_NO_WINDOW, cwd=self.root,
                        env={**os.environ, "DEST": str(self.args.downloads)}, stdout=subprocess.DEVNULL) as proc:
            self.assertEqual(proc.wait(10), 0)
        try:
            self.assertTrue(self.args.downloads.samefile(outside))
            self.act("download")
            self.assertEqual(self.popen.call_count, 1)
            self.assertFalse(list(outside.iterdir()))
        finally:
            self.args.downloads.rmdir()

    def test_size_change_and_destination_race_clean_up_staging(self):
        self.start()

        def changed(timeout):
            Path(self.popen.call_args.args[0][7]).write_bytes(b"grew")
            return b"", None

        def race(timeout):
            self.target.write_bytes(b"concurrent")
            return self.reply(timeout)

        self.child.communicate.side_effect = changed
        self.act("row-0", "download")
        self.assertEqual(self.popen.call_count, 2)
        self.assertFalse(list(self.args.downloads.iterdir()))
        self.child.communicate.side_effect = race
        self.act("row-0", "download")
        self.assertEqual(self.target.read_bytes(), b"concurrent")
        self.assertEqual(list(self.args.downloads.iterdir()), [self.target])

    def test_timeout_cleans_staging_and_allows_refresh(self):
        self.start()
        self.child.communicate.side_effect = [subprocess.TimeoutExpired("mint-ssh", 120), (b"", None)]
        self.act("row-0", "download")
        self.child.kill.assert_called_once()
        self.assertFalse(list(self.args.downloads.iterdir()))
        self.assertTrue(self.panel.message)
        self.child.communicate.side_effect = self.reply
        self.act("refresh")
        self.assertFalse(self.panel.message)
        self.assertIn("row-0", controls(self.panel))

    def test_escape_stops_real_pending_process(self):
        child = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(60)"],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
        self.addCleanup(child.wait)
        self.addCleanup(child.kill)
        started = Event()

        def launch(*args, **kwargs):
            started.set()
            return child

        self.enterContext(patch("mint_files.subprocess.Popen", side_effect=launch))
        panel = mint_files.Files(self.args, self.pool)
        surface = SimpleNamespace(closed=False, render=View.build)
        session = SimpleNamespace(closed=False, poll=lambda _: mint_files.tern_sdk.Key("escape"))
        # Wait for the worker to take ownership before delivering Escape.
        self.assertTrue(started.wait(2))
        with panel.lock:
            self.assertIs(panel.process, child)
        self.assertFalse(controls(panel))
        mint_files.run(session, surface, panel)
        settle(panel)
        self.assertIsNotNone(child.poll())
        self.assertIsNone(panel.process)


async def loopback(client):
    import asyncssh

    private = asyncssh.generate_private_key("ssh-ed25519")
    public = private.convert_to_public()
    server_key = asyncssh.generate_private_key("ssh-ed25519")

    class Server(asyncssh.SSHServer):
        def public_key_auth_supported(self):
            return True

        def validate_public_key(self, username, key):
            return username == "tester" and key == public

    with tempfile.TemporaryDirectory(prefix="Mint files ") as tmp, ThreadPoolExecutor(1) as pool:
        root = Path(tmp)
        (root / "local key").write_bytes(private.export_private_key("openssh"))
        remote = root / "remote"
        (remote / "logs").mkdir(parents=True)
        name = "样本 01.txt"
        (remote / "logs" / name).write_bytes(b"a\0b")
        async with await asyncssh.listen("127.0.0.1", 0, server_factory=Server, server_host_keys=[server_key],
                                         sftp_factory=lambda chan: asyncssh.SFTPServer(chan, chroot=str(remote))) as server:
            args = fixture(root, client=client, port=server.get_port(), fingerprint=server_key.get_fingerprint())
            panel = mint_files.Files(args, pool)
            try:
                await asyncio.to_thread(settle, panel)
                for role in ("row-0", "up", "refresh", "row-0", "row-0", "download"):
                    if role == "download":
                        assert not list(args.downloads.iterdir())
                    panel.click(controls(panel)[role])
                    await asyncio.to_thread(settle, panel)
                assert (args.downloads / name).read_bytes() == b"a\0b"
                args.catalog.write_bytes(b"[]")
                panel.click(controls(panel)["refresh"])
                await asyncio.to_thread(settle, panel)
                assert panel.message
                print("PASS native browse, parent, refresh, download, changed inventory")
            finally:
                panel.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--client", type=Path)
    options = parser.parse_args()
    if not unittest.main(argv=[sys.argv[0]], exit=False).result.wasSuccessful():
        raise SystemExit(1)
    if options.client:
        asyncio.run(loopback(options.client.resolve(strict=True)))
