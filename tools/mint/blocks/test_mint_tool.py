"""Native tool entry tests with isolated child interpreters and no Tern session."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from mint_tool import HERE, open_tool
from mint_text import language


class NativeToolTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="mint & 工具 ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.path = self.root / "report.JSON"
        self.result = self.root / "result.txt"
        (self.root / "report.py").write_text(
            "from pathlib import Path\nPath('result.txt').write_text('ok')\n"
        )
        self.path.write_text(json.dumps({
            "version": 1, "title": "Report", "fields": [],
            "actions": [{"label": "Write", "python": "report.py", "args": []}],
        }))

    def child(self, *args):
        return subprocess.run(
            [sys.executable, "-I", "-B", "-X", "utf8", HERE / "mint_tool.py", *args],
            cwd=self.root, env={**os.environ, "TERN_TSP": "0", "PATH": ""},
            capture_output=True, timeout=10, encoding="utf8",
        )

    def test_grouped_parameters_are_local_and_stale_clicks_do_not_edit_results(self):
        raw = json.loads(self.path.read_text())
        raw.update(layout="pairs", density="compact", fields=[
            {"id": name, "label": name, "choices": ["a", "b"], "group": group}
            for name, group in (("left", "Input"), ("right", "Input"), ("unit", "Output"))
        ])
        raw["actions"][0]["args"] = ["$form.right", "$form.left"]
        raw["actions"].append(dict(raw["actions"][0], label="Second"))
        self.path.write_text(json.dumps(raw))
        panel = open_tool(self.path)
        peer = open_tool(self.path)
        self.addCleanup(panel.finish, "Cancelled")
        self.addCleanup(peer.finish, "Cancelled")
        tree = panel.view()["main"]
        groups = [n for n in tree if n.props.get("role") == "mint.pairs"]
        self.assertEqual([len(n.children) for n in groups], [2, 1])
        self.assertTrue(all(n.props["wrap"] for n in groups))
        first = groups[0].children[0].children[0].children[1].props
        pick = first["actions"]["click"]
        old_run, old_action = panel.action("run"), panel.action("action-1")
        peer.on_action(pick)
        self.assertEqual(peer.argv()[-2:], ["a", "a"])
        panel.on_action(pick)
        self.assertEqual(panel.argv()[-2:], ["a", "b"])
        panel.on_action(old_run)
        panel.on_action(old_action)
        self.assertEqual(panel.index, 0)
        self.assertIsNone(panel.process)
        panel.on_action(panel.action("action-1"))
        self.assertEqual(panel.index, 1)
        before = panel.action("pick-0-0")
        panel.on_action(panel.action("run"))
        panel.finish()
        result = panel.result_label
        self.assertIsNotNone(result)
        panel.on_action(before)
        self.assertEqual(panel.result_label, result)
        self.assertEqual(panel.argv()[-2:], ["a", "b"])
        raw.pop("layout")
        raw.pop("density")
        self.path.write_text(json.dumps(raw))
        self.assertNotEqual(open_tool(self.path).source_stamp, panel.source_stamp)
        with self.assertRaises(ValueError):
            panel.recheck()

    def test_layout_is_bounded_data_only(self):
        raw = json.loads(self.path.read_text())
        for options in ({"density": None}, {"density": 2}, {"layout": {"pairs": None}},
                        {"css": "*{}"}, {"layout": "hidden"}, {"layout": False},
                        {"theme": "url()"}, {"layout": "pairs", "role": "mint.run"}):
            self.path.write_text(json.dumps(dict(raw, **options)))
            with self.subTest(options=options), self.assertRaises(ValueError):
                open_tool(self.path)
        for name in (None, "x" * 49, "  ", "\n", "\u202e", {"role": "mint.run"}):
            raw["fields"] = [dict(id="a", label="A", group=name, choices=["1"])]
            self.path.write_text(json.dumps(raw))
            with self.subTest(name=name), self.assertRaises(ValueError):
                open_tool(self.path)

    def test_example_needs_no_git_and_ignores_working_directory(self):
        (self.root / "demo.json").write_text("invalid")
        result = self.child("--example")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(str(HERE / "count_lines.py"), result.stdout)
        panel = open_tool(None)
        self.addCleanup(panel.finish, "Cancelled")
        panel.dispatch("pick-0-1")
        self.assertIsNone(panel.process)
        panel.dispatch("run")
        panel.finish()
        lines = len((HERE / "count_lines.py").read_text(encoding="utf8").splitlines())
        self.assertEqual(panel.output, f"Read {lines} lines from count_lines.py")

    def test_ui_language_is_host_only_and_read_only_stays_locked(self):
        original = open_tool(self.path)
        for tag, scope, run, preview in (("en", "Project", "Run", "Preview only"),
                                         ("zh-Hans", "项目", "运行", "仅预览"),
                                         ("zh-Hant", "專案", "執行", "僅預覽")):
            with self.subTest(language=tag):
                token = language.set(tag)
                self.addCleanup(language.reset, token)
                panel = open_tool(self.path, expected=original.source_stamp, read_only=True, project=True)
                self.assertEqual(panel.argv(), original.argv())
                self.assertEqual(panel.digest, original.digest)
                tree = panel.view()
                self.assertIn(scope, tree["main"][0].props["spans"][0]["t"])
                button = tree["dock"][0].children[0].props
                self.assertEqual(button["text"], run)
                self.assertTrue(button["disabled"])
                panel.on_action(button["actions"]["click"])
                self.assertIsNone(panel.process)
                child = self.child("--local", self.path, "--ui-language", tag)
                self.assertEqual(child.returncode, 0, child.stderr)
                self.assertIn(preview, child.stdout)
                self.assertFalse(self.result.exists())
        self.assertNotEqual(self.child("--local", self.path, "--ui-language", "zh-Hant --project").returncode, 0)

    def test_source_command_and_permissions_are_visible_before_run(self):
        raw = json.loads(self.path.read_text())
        raw["actions"][0]["args"] = ['two words', 'say "hello"', '結果']
        self.path.write_text(json.dumps(raw))
        for locale, scope in (("en", "without a sandbox"), ("zh-Hans", "无沙箱"),
                              ("zh-Hant", "無沙箱")):
            with self.subTest(locale=locale):
                token = language.set(locale)
                try:
                    panel = open_tool(self.path)
                    main = {n.props["key"]: n for n in panel.view()["main"]}
                    self.assertIn(scope, main["scope"].props["text"])
                    self.assertEqual(main["source"].props["spans"][-1]["t"], str(self.path))
                    self.assertEqual(main["preview"].props["text"], panel.preview())
                    self.assertEqual(panel.argv()[-3:], raw["actions"][0]["args"])
                    self.assertNotIn("running", main)
                    self.assertFalse(self.result.exists())
                finally:
                    language.reset(token)

    def test_localized_validation_keeps_location_and_type(self):
        self.path.write_text("{\n!!")
        invalid = self.child("--local", self.path, "--ui-language", "zh-Hans")
        self.assertNotEqual(invalid.returncode, 0)
        self.assertIn("第 2 行", invalid.stderr)
        self.path.unlink()
        absent = self.child("--local", self.path, "--ui-language", "zh-Hant")
        self.assertNotEqual(absent.returncode, 0)
        self.assertIn("找不到檔案", absent.stderr)

    def test_local_requires_run_and_rechecks_definition(self):
        result = self.child("--local", self.path)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(str(self.root / "report.py"), result.stdout)
        panel = open_tool(self.path)
        self.addCleanup(panel.finish, "Cancelled")
        panel.view()
        panel.dispatch("action-0")
        self.assertFalse(self.result.exists())
        self.path.write_text(self.path.read_text() + "\n")
        panel.dispatch("run")
        self.assertIsNone(panel.process)
        self.assertFalse(self.result.exists())
        panel = open_tool(self.path)
        self.addCleanup(panel.finish, "Cancelled")
        panel.dispatch("run")
        panel.finish()
        self.assertEqual(self.result.read_text(), "ok")

    def test_source_stamp_and_read_only_instance(self):
        script = self.root / "report.py"
        digest = hashlib.sha256(hashlib.sha256(self.path.read_bytes()).digest())
        digest.update(hashlib.sha256(script.read_bytes()).digest())
        stamp = digest.hexdigest()
        panel = open_tool(self.path, expected=stamp, read_only=True, project=True)
        self.addCleanup(panel.finish, "Cancelled")
        self.assertEqual(panel.scope, "Project")
        panel.view()
        panel.dispatch("action-0")
        panel.dispatch("run")
        self.assertIsNone(panel.process)
        self.assertFalse(self.result.exists())
        script.write_text("print('edited')")
        with self.assertRaises(ValueError):
            open_tool(self.path, expected=stamp)
        with self.assertRaises(ValueError):
            open_tool(None, expected=stamp)
        self.assertFalse(self.result.exists())

    def test_reject_unsafe_script_paths(self):
        spec = json.loads(self.path.read_text())
        for path in ("../report.py", "C:/report.py", "//remote/report.py", "file:alt.py"):
            spec["actions"][0]["python"] = path
            self.path.write_text(json.dumps(spec))
            with self.subTest(path=path), self.assertRaises(ValueError):
                open_tool(self.path)

    def test_program_replaced_after_preview(self):
        program = self.root / "report.exe"
        program.write_bytes(b"fixture")
        spec = json.loads(self.path.read_text())
        spec["actions"] = [{"label": "Report", "command": "report", "args": []}]
        self.path.write_text(json.dumps(spec))
        with patch("mint_block.shutil.which", return_value=str(program)), patch("mint_block.subprocess.Popen") as start:
            panel = open_tool(self.path)
            panel.view()
            program.write_bytes(b"replacement")
            panel.dispatch("run")
            start.assert_not_called()

    def test_no_implicit_source_or_relative_file(self):
        for args in [(), ("--local", self.path.name), ("--example", "--local", self.path)]:
            with self.subTest(args=args):
                self.assertNotEqual(self.child(*args).returncode, 0)
        other = self.path.rename(self.path.with_suffix(".txt"))
        with self.assertRaises(ValueError):
            open_tool(other)

    def test_receipts_follow_admitted_runs_and_ignore_old_events(self):
        script = self.root / "report.py"
        script.write_text("import sys\nprint('secret-output')\nsys.exit(17)\n")
        panel = open_tool(self.path)
        self.addCleanup(panel.finish, "Cancelled")
        button = panel.action("run")
        peer = open_tool(self.path)
        self.addCleanup(peer.finish, "Cancelled")
        peer.on_action(button)
        self.assertIsNone(peer.process)
        panel.on_action("run")
        self.assertIsNone(panel.process)
        panel.on_action(button)
        cancel = panel.action("cancel")
        self.assertIn(".running.0", panel.view()["dock"][0].props["role"])
        panel.finish()
        receipt = panel.view()["dock"][0].props["role"]
        self.assertEqual(receipt, f"mint.r1.{panel.source_stamp}.1.{panel.run_id}.1.p.exit.17")
        self.assertEqual(panel.output, "secret-output")
        panel.on_action(button)
        self.assertIsNone(panel.process)
        panel.on_action(panel.action("run"))
        panel.on_action(cancel)
        self.assertIsNotNone(panel.process)
        self.assertNotEqual(cancel, panel.action("cancel"))
        panel.finish()
        script.write_text("print('replacement')\n")
        panel.on_action(panel.action("run"))
        self.assertTrue(panel.receipt.endswith(".p.denied.0"))
        self.assertIsNone(panel.process)

    def test_cancel_and_timeout_have_distinct_typed_receipts(self):
        (self.root / "report.py").write_text("import time\ntime.sleep(20)\n")
        panel = open_tool(self.path)
        self.addCleanup(panel.finish, "Cancelled")
        panel.on_action(panel.action("run"))
        panel.on_action(panel.action("cancel"))
        self.assertIsNone(panel.process)
        self.assertTrue(panel.receipt.endswith(".p.cancel.0"))
        panel.on_action(panel.action("run"))
        panel.deadline = 0
        self.assertTrue(panel.poll())
        self.assertTrue(panel.receipt.endswith(".p.timeout.0"))

    def test_readonly_does_not_emit_or_execute(self):
        panel = open_tool(self.path, read_only=True)
        panel.on_action(panel.action("run"))
        self.assertFalse(self.result.exists())
        self.assertIsNone(panel.receipt)
        self.assertNotIn("role", panel.view()["dock"][0].props)

    @unittest.skipUnless(os.name == "nt", "Windows path syntax")
    def test_reject_network_and_stream_paths_before_reading(self):
        for name in [r"\\server\share\tool.json", r"\\.\pipe\tool.json", r"C:\file:tool.json"]:
            with self.assertRaises(ValueError):
                open_tool(Path(name))


if __name__ == "__main__":
    unittest.main()
