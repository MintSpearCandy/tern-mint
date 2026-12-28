"""Exercise the tool page and the actual isolated child, without a running daemon."""

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

from mint_toolbox import HERE, ReviewedPanel, Toolbox, ui


class ToolboxTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="mint toolbox ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.path = self.root / "工具.json"
        self.script = self.root / "write file.py"
        self.output = self.root / "result"
        self.script.write_text("from pathlib import Path\nPath('result').write_text('ok')\n")
        self.tool = {
            "version": 1, "title": "报告", "fields": [],
            "actions": [{"label": "版本", "command": "git", "args": ["--version"]},
                        {"label": "写入", "python": self.script.name, "args": ["a & b"]}],
        }
        self.path.write_text(json.dumps(self.tool))
        self.entry = {"scope": "global", "group": "检查", "file": self.path.name}
        self.project = {**self.entry, "scope": "project", "session": "demo"}
        self.panel = Mock(options={"Profile": "test"})
        self.panel.sections = {"projects": [(s, self.root / (s + ".json"), {}) for s in ("demo", "other")]}
        bridge = patch("mint_runtime.invoke")
        self.invoke = bridge.start()
        self.addCleanup(bridge.stop)
        self.opened = [json.dumps({"session": 27, "block": 18446744073709550000})]

    def page(self, *items):
        def definition(name):
            path = self.root / name
            return path, json.loads(path.read_bytes())

        return Toolbox(self.panel, {"tools": list(items)} if items else {}, definition)

    def render(self, page):
        controls, main = [], []
        page.view(main, controls,
                  lambda label, key, **props: ui.button(label, key=key, **props),
                  lambda label, key, style=None: ui.text(str(label), key=key),
                  lambda items, key: ui.row(*items, key=key, wrap=True))
        return {node.props["key"]: node.props for node in main + controls}

    def run_job(self):
        job, *args = self.panel.submit.call_args.args
        return job(*args)

    def test_panel_resolves_project_tools_without_loading_unrelated_sections(self):
        from mint_panel import Panel

        config = self.root / "manifest.json"
        project = self.root / "project.json"
        manifest = dict(tools=[self.entry], projects=[project.name], services=["missing.json"])
        config.write_text(json.dumps(manifest))
        panel = Panel({}, config, None, "tools")
        self.assertEqual(panel.pages["tools"].scope, "global")
        self.assertNotIn(project, panel.definitions)
        manifest["tools"].append(self.project)
        config.write_text(json.dumps(manifest))
        project.write_text(json.dumps(dict(session="demo", root=".")))
        panel = Panel({}, config, None, "tools")
        panel.dispatch("toolbox-scope-project")
        self.assertEqual(panel.pages["tools"].projects["demo"], project)
        self.invoke.assert_not_called()
        project.write_text("{}")
        with self.assertRaises(ValueError):
            panel.check_files()

    def test_empty_and_selection_never_execute(self):
        self.assertIn("tool-empty", self.render(self.page()))
        page = self.page(self.entry, {**self.entry, "group": "发布"}, self.project)
        for event in ("toolbox-open", "toolbox-enable", "run", "toolbox-item-0", "toolbox-action-1"):
            page.dispatch(event)
        self.assertIn("write file.py", str(self.render(page)["tool-preview"]))
        for event in ("toolbox-group-1", "toolbox-scope-project", "toolbox-scope-global"):
            page.dispatch(event)
            self.assertNotIn("toolbox-open", self.render(page))
            page.dispatch("toolbox-enable")
            page.dispatch("toolbox-item-0")
        self.panel.submit.assert_not_called()
        self.invoke.assert_not_called()
        self.assertFalse(self.output.exists())

    def test_global_launch_and_real_child_preview(self):
        page = self.page(self.entry)
        page.dispatch("toolbox-item-0")
        page.dispatch("toolbox-action-1")
        page.dispatch("toolbox-open")
        self.invoke.assert_not_called()
        self.invoke.side_effect = [self.opened, []]
        self.assertIn("18446744073709550000", self.run_job())
        argv = self.invoke.call_args_list[0].kwargs["TernArgs"]
        self.assertEqual(argv[:3], ["new", "tab", "--cwd"])
        self.assertEqual(self.invoke.call_args.kwargs["TernArgs"], ["focus", "18446744073709550000", "--json"])
        child = argv[argv.index("--") + 1:]
        self.assertIn("--global", child)
        self.assertNotIn("--allow-run", child)

        def preview():
            return subprocess.run(child, env={**os.environ, "TERN_TSP": "0"}, cwd=HERE.parent,
                                  timeout=10, capture_output=True, encoding="utf8")

        first = preview()
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertIn("Preview only", first.stdout)
        self.assertIn("write file.py", first.stdout)
        self.script.write_text("print(0)")
        self.assertNotEqual(preview().returncode, 0)
        self.assertFalse(self.output.exists())

    def test_project_binding_and_explicit_enable(self):
        page = self.page(self.project, {**self.project, "session": "other"})
        for event in ("toolbox-item-0", "toolbox-session-1", "toolbox-open"):
            page.dispatch(event)
        self.panel.submit.assert_not_called()
        page.dispatch("toolbox-item-0")
        page.dispatch("toolbox-enable")
        path = str(self.root / "other.json")
        result = [{"Session": "other", "Project": path, "SessionId": 27}]
        self.invoke.side_effect = [result, self.opened, []]
        self.run_job()
        self.assertEqual(self.panel.check_files.call_count, 2)
        self.assertEqual(self.invoke.call_args_list[0].kwargs, {"Project": path, "ExpectedSha256": self.panel.digest.return_value})
        argv = self.invoke.call_args_list[1].kwargs["TernArgs"]
        self.assertEqual(argv[:3], ["new", "tab", "27"])
        self.assertIn("--project", argv)
        self.assertIn("--allow-run", argv)
        self.assertFalse(self.output.exists())
        self.invoke.side_effect = [[{**result[0], "Session": "demo"}]]
        with self.assertRaises(ValueError):
            self.run_job()
        self.invoke.side_effect = [result, [json.dumps({"session": 25, "block": 42})]]
        with self.assertRaises(ValueError):
            self.run_job()

    def test_stale_inputs_block_launch(self):
        page = self.page(self.entry)
        page.dispatch("toolbox-item-0")
        page.dispatch("toolbox-enable")
        self.panel.check_files.side_effect = ValueError("changed")
        with self.assertRaises(ValueError):
            self.run_job()
        self.panel.check_files.side_effect = None
        with patch("mint_block.shutil.which", return_value=sys.executable):
            with self.assertRaises(ValueError):
                self.run_job()
        self.script.write_text("print(1)")
        with self.assertRaises(ValueError):
            self.run_job()
        self.invoke.assert_not_called()

    def test_child_run_gate_and_stale_definition(self):
        readonly = ReviewedPanel(self.path, "Global")
        readonly.dispatch("action-1")
        readonly.dispatch("run")
        self.assertIsNone(readonly.process)
        tool = ReviewedPanel(self.path, "Global", True)
        self.addCleanup(tool.finish, "Cancelled")
        tool.dispatch("action-1")
        self.assertFalse(self.output.exists())
        tool.dispatch("run")
        tool.finish()
        self.assertEqual(self.output.read_text(), "ok")
        self.path.write_text(json.dumps(self.tool) + "\n")
        tool.dispatch("run")
        self.assertIsNone(tool.process)
        self.assertIn("变化", tool.status)

    def test_reject_ambiguous_or_unsafe_catalog(self):
        for entries in ((self.entry, self.entry), ({**self.entry, "session": "demo"},),
                        ({**self.project, "session": "Demo"},), ({**self.entry, "run": True},),
                        ({**self.entry, "scope": "other"},), (self.entry,) * 33):
            with self.assertRaises(ValueError):
                self.page(*entries)
        for path in ("../write file.py", "C:/write file.py", "//remote/write file.py", "file:alt.py"):
            self.tool["actions"][1]["python"] = path
            self.path.write_text(json.dumps(self.tool))
            with self.assertRaises(ValueError):
                self.page(self.entry)


if __name__ == "__main__":
    unittest.main()
