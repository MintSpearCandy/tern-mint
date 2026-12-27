"""Exercise the real workbench dispatcher. No daemon or network is needed."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from workbench import Workbench

ROWS = [dict(Profile="test", Session="demo" if i < 4 else "other", SessionId=1 if i < 4 else 2,
             BlockId=i, Retained=i == 5, Program="cmd.exe", Cwd="C:/") for i in range(1, 6)]


class SendTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.dict(os.environ, TERN_PANE="1"))
        self.enterContext(patch("workbench.invoke", return_value=ROWS))
        self.client = self.enterContext(patch("mint_snippets.Mint")).return_value
        self.client.profile = "test"
        self.client.run.return_value = dict(approval="checked", processes={2: dict(
            foreground=234, foreground_name="cmd.exe")}, actions=[dict(op="send", text="echo ok", enter=True)])
        self.spec = self.root / "snippets.json"
        self.spec.write_text(json.dumps([dict(name="first", steps=[dict(op="send", text="echo ok", enter=True)])]))
        self.config = self.root / "config.json"
        self.config.write_text(json.dumps(dict(snippets=self.spec.name)))
        self.pool = self.enterContext(ThreadPoolExecutor(1))
        self.panel = self.open_panel()
        self.page = self.panel.pages["snippets"]
        self.panel.dispatch("snippet-item-0")
        self.panel.dispatch("snippet-target-2")

    def open_panel(self):
        panel = Workbench(dict(Profile="test", Executable="tern.exe"), self.config, self.pool)
        panel.pending.result(timeout=5)
        panel.poll()
        return panel

    def preview(self):
        self.panel.dispatch("snippet-preview")
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        return next(node.props["actions"]["click"]
                    for node in self.panel.view()["dock"][0].children
                    if node.props["role"] == "desk.snippet-apply")

    def test_cross_session_and_host(self):
        with self.assertRaises(ValueError):
            self.panel.dispatch("snippet-target-4")
        self.panel.dispatch("snippet-target-1")
        self.panel.dispatch("snippet-target-5")
        self.preview()
        self.assertEqual(self.client.run.call_args.args[0]["blocks"], [2])
        self.assertFalse(self.client.run.call_args.kwargs)

    def test_target_change_and_double_click(self):
        previous = self.preview()
        self.panel.dispatch("snippet-target-3")
        self.panel.dispatch(previous)
        self.assertIsNone(self.panel.pending)
        event = self.preview()
        self.panel.dispatch(previous)
        self.assertIsNone(self.panel.pending)
        self.client.run.return_value = {"results": [{"status": "sent"}], "ok": True}
        self.panel.dispatch(event)
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        self.panel.dispatch(event)
        self.assertIsNone(self.panel.pending)
        self.assertEqual(self.client.run.call_count, 3)
        self.assertEqual(self.client.run.call_args.kwargs["apply"], "checked")
        self.assertEqual(self.client.run.call_args.args[0]["blocks"], [2, 3])

    def test_luau_is_not_recompiled_after_review(self):
        self.spec.write_text(json.dumps([dict(name="lua", luau="a.luau")]))
        script = self.root / "a.luau"
        script.write_text('mint.send("test")')
        self.panel = self.open_panel()
        with patch("mint_snippets._invoke", return_value=[dict(op="send", text="test")]) as compiler:
            self.panel.dispatch("snippet-item-0")
            self.panel.dispatch("snippet-target-2")
            compiler.assert_not_called()
            event = self.preview()
            script.write_text("mint.capture()")
            self.panel.dispatch(event)
            with self.assertRaises(ValueError):
                self.panel.pending.result(timeout=5)
            compiler.assert_called_once()
            self.client.run.assert_called_once()

    def test_script_escape(self):
        self.spec.write_text(json.dumps([dict(name="bad", luau="../x.luau")]))
        with self.assertRaises(ValueError):
            self.open_panel()

    def test_abandon(self):
        event = self.preview()
        self.panel.dispatch("projects")
        self.panel.dispatch("snippets")
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        self.panel.dispatch(event)
        self.assertIsNone(self.panel.pending)
        self.client.run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
