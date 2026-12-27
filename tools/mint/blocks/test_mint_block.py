"""Local tests with real commands, no workspace or Tern session required."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

from mint_block import LIMIT, Panel


class ToolTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory(prefix="mint block ")
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.path = self.root / "tool.json"
        self.script = self.root / "report file.py"
        self.script.write_text(
            "import sys\nfrom pathlib import Path\nPath('result').write_text(sys.argv[1], encoding='utf8')\n"
            "print(sys.argv[1])\n",
            encoding="utf8",
        )
        self.values = ["first", 'a b & echo "two" \\ 中文']
        self.action = {"label": "Write", "python": self.script.name, "args": ["$form.input"]}
        self.spec = {
            "version": 1,
            "title": "Test",
            "fields": [{"id": "input", "label": "Message", "choices": self.values}],
            "actions": [self.action],
        }

    def open(self, allow=True, scope="Project"):
        self.path.write_text(json.dumps(self.spec), encoding="utf8")
        panel = Panel(self.path, scope, allow)
        self.addCleanup(panel.finish, "Cancelled")
        return panel

    def test_preview_and_scope(self):
        panel = self.open(False, "Global")
        panel.dispatch("run")
        self.assertIsNone(panel.process)
        self.assertFalse((self.root / "result").exists())
        self.assertIn("Global", str(panel.view()["main"][0].props))
        self.assertIn("Project", str(self.open().view()["main"][0].props))

    def test_unsupported_terminal_does_not_execute(self):
        self.open()
        proc = subprocess.run(
            [sys.executable, "-B", "-X", "utf8", str(Path(__file__).with_name("mint_block.py")),
             "--project", str(self.path), "--allow-run"],
            env={**os.environ, "TERN_TSP": "0"}, stdout=subprocess.PIPE, check=True,
        )
        self.assertIn(b"Preview only", proc.stdout)
        self.assertFalse((self.root / "result").exists())

    def test_literal_argv_and_working_directory(self):
        panel = self.open()
        panel.dispatch("pick-0-1")
        self.assertFalse((self.root / "result").exists())
        panel.dispatch("run")
        panel.finish()
        self.assertEqual((self.root / "result").read_text(encoding="utf8"), self.values[1])
        self.assertEqual(panel.output, self.values[1])
        panel.dispatch("pick-0-0")
        self.assertEqual(panel.output, "")

    def test_git_snippet(self):
        example = Path(__file__).with_name("example.json")
        panel = Panel(example, "Project", True)
        panel.dispatch("run")
        panel.finish()
        expected = subprocess.check_output(["git", "hash-object", "--no-filters", str(example)]).decode().strip()
        self.assertEqual(panel.output, expected)

    def test_changed_script_requires_reopening(self):
        panel = self.open()
        self.script.write_text("print('different')", encoding="utf8")
        panel.dispatch("run")
        self.assertIn("Script changed", panel.status)
        self.assertIsNone(panel.process)

    def test_reject_unknown_parameters_and_outside_scripts(self):
        self.action["args"] = ["$form.missing"]
        with self.assertRaisesRegex(ValueError, "Unknown parameter"):
            self.open()
        self.action["args"] = []
        self.action["python"] = str(Path(__file__).resolve())
        with self.assertRaises(ValueError):
            self.open()

    def test_reject_ambiguous_or_extra_fields(self):
        self.path.write_text('{"version":1,"version":2}', encoding="utf8")
        with self.assertRaisesRegex(ValueError, "Duplicate"):
            Panel(self.path, "Global", True)
        self.action["command"] = "git"
        with self.assertRaises(ValueError):
            self.open()

    def test_cancel_and_timeout_do_not_restart_a_busy_tool(self):
        self.script.write_text("import time\ntime.sleep(10)", encoding="utf8")
        panel = self.open()
        panel.dispatch("run")
        child = panel.process
        panel.dispatch("run")
        panel.dispatch("pick-0-1")
        self.assertIs(child, panel.process)
        self.assertEqual(panel.values["input"], "first")
        panel.dispatch("cancel")
        self.assertIsNotNone(child.poll())
        self.assertEqual(panel.status, "Cancelled")
        panel.dispatch("run")
        panel.deadline = 0
        self.assertTrue(panel.poll())
        self.assertEqual(panel.status, "Timed out")

    def test_failed_program_and_output_limit(self):
        self.script.write_text("print('x' * 20000)\nraise SystemExit(7)", encoding="utf8")
        panel = self.open()
        panel.dispatch("run")
        panel.finish()
        self.assertIn("7", panel.status)
        self.assertEqual(panel.output.count("x"), LIMIT)
        self.assertTrue(panel.output.endswith("[Output clipped]"))


if __name__ == "__main__":
    unittest.main()
