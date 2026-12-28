"""Exercise the per-view dispatcher. No daemon or network is needed."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from mint_panel import Panel

ROWS = [dict(Profile="test", Session="demo" if i < 4 else "other", SessionId=1 if i < 4 else 2,
             BlockId=i, Retained=i == 5, Program="cmd.exe", Cwd="C:/") for i in range(1, 6)]


class SendTest(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.enterContext(patch.dict(os.environ, TERN_PANE="1"))
        self.enterContext(patch("mint_panel.invoke", return_value=ROWS))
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
        panel = Panel(dict(Profile="test", Executable="tern.exe"), self.config, self.pool, "snippets")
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
        self.panel.click(previous)
        self.assertIsNone(self.panel.pending)
        event = self.preview()
        self.panel.click(previous)
        self.assertIsNone(self.panel.pending)
        self.client.run.return_value = {"results": [{"status": "sent"}], "ok": True}
        self.panel.click(event)
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        self.panel.click(event)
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
            self.panel.click(event)
            with self.assertRaises(ValueError):
                self.panel.pending.result(timeout=5)
            compiler.assert_called_once()
            self.client.run.assert_called_once()

    def test_script_escape(self):
        self.spec.write_text(json.dumps([dict(name="bad", luau="../x.luau")]))
        with self.assertRaises(ValueError):
            self.open_panel()

    def test_uncertain_result_is_not_reported_as_unsent(self):
        event = self.preview()
        self.client.run.return_value = {"results": [{"block": 2, "step": 0, "status": "unknown"}], "ok": False}
        self.panel.click(event)
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        self.assertIn("#2", self.panel.message)
        self.assertIn("未收到回执", self.panel.message)

    def test_orphaned_retained_terminal(self):
        with patch.dict(ROWS[3], Session="Mint-Retained", Retained=False):
            self.assertNotIn(ROWS[3], self.page.targets())

    def test_preview_cannot_be_rebound_to_another_service(self):
        for name in ("first", "second"):
            (self.root / (name + ".json")).write_text(json.dumps(
                dict(name=name, program="cmd.exe", args=[], cwd=".")))
        self.config.write_text(json.dumps(dict(services=["first.json", "second.json"])))
        panel = Panel(dict(Profile="test", Executable="tern.exe"), self.config, self.pool, "services")
        page = panel.view()
        stop = next(n.props["actions"]["click"] for n in page["dock"][0].children
                    if n.props["role"] == "desk.stop")
        panel.click(f"{panel.revision}:item-1")
        self.assertEqual(panel.index, 1)
        panel.view()
        panel.click(stop)
        self.assertIsNone(panel.pending)

    def test_changed_definition_cannot_overwrite_a_preview(self):
        self.spec.write_text("[]")
        with self.assertRaises(ValueError):
            self.panel.read(self.spec)
        with self.assertRaises(ValueError):
            self.panel.check_files()

    def test_disconnect_requests_cancellation(self):
        import mint_panel

        with (patch("mint_panel.tern_sdk.connect") as connect,
              patch("mint_panel.Panel", return_value=self.panel),
              patch("sys.argv", ["test", "--profile", "test", "--executable", "tern.exe", "--view", "snippets"])):
            surface = connect.return_value.open.return_value.__enter__.return_value
            surface.closed = False
            connect.return_value.poll.side_effect = BrokenPipeError
            with self.assertRaises(BrokenPipeError):
                mint_panel.main()
            self.assertTrue(self.page.cancel.is_set())

    def test_unrelated_sections_cannot_load_or_receive_actions(self):
        self.config.write_text(json.dumps(dict(services=["missing.json"], connections="wrong.json",
                                               endpoints="missing.json", snippets=self.spec.name)))
        panel = self.open_panel()
        self.assertEqual(list(panel.pages), ["snippets"])
        panel.dispatch("services")
        panel.dispatch("start")
        self.assertEqual(panel.section, "snippets")
        self.assertIsNone(panel.pending)
        self.assertNotIn("navigation", [node.props.get("key") for node in panel.view()["main"]])

    def test_project_scoped_snippet_pins_the_project(self):
        project = self.root / "project.json"
        project.write_text(json.dumps(dict(session="demo", root=".")))
        self.config.write_text(json.dumps(dict(snippets=self.spec.name, projects=[project.name])))
        self.spec.write_text(json.dumps([dict(name="probe", session="demo", steps=[])]))
        panel = self.open_panel()
        self.assertEqual(panel.pages["snippets"].entries[0][0], "demo")
        project.write_text("{}")
        with self.assertRaises(ValueError):
            panel.check_files()

    def test_abandon(self):
        event = self.preview()
        self.panel.dispatch("projects")
        self.assertEqual(self.panel.section, "snippets")
        self.panel.dispatch("snippet-refresh")
        self.panel.pending.result(timeout=5)
        self.panel.poll()
        self.panel.click(event)
        self.assertIsNone(self.panel.pending)
        self.client.run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
