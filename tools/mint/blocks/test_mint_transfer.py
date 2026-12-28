"""Exercise terminal previews with real Surface nodes and controlled List snapshots."""
import os
import unittest
from unittest.mock import Mock, patch

from mint_transfer import HOLDING, Transfer
from mint_block import ui


def terminal(block, session, name):
    return dict(Profile="test", BlockId=block, SessionId=session, Session=name,
                Program=r"C:\Windows\cmd.exe", Cwd=r"C:\demo 目录", Retained=name == HOLDING)


def buttons(page):
    main, controls = [], []

    def button(text, event, **props):
        return ui.button(text, key=event, role="desk." + event, actions={"click": event}, **props)

    def line(text, key, style="muted"):
        return ui.text([ui.span(text, style)], key=key)

    def choices(nodes, key):
        return ui.row(*nodes, key=key, gap="sm", wrap=True)

    page.view(main, controls, button, line, choices)
    return {node.props["text"]: node.props["actions"]["click"]
            for group in main + controls for node in (group.children or [group]) if node.kind == "button"}


class TransferTests(unittest.TestCase):
    def setUp(self):
        self.source = terminal(7, 11, "编译")
        self.host = terminal(8, 12, "调试")
        self.rows = [self.source, self.host, terminal(9, 12, "调试")]
        self.panel = Mock(options={"Profile": "test"}, sections={"terminals": self.rows})
        with patch.dict(os.environ, TERN_PANE="8"):
            self.page = Transfer(self.panel, {}, None)

    def click(self, label):
        self.page.dispatch(buttons(self.page)[label])

    def preview(self):
        self.click("编译 · cmd.exe #7")
        self.click("移至 调试")
        return buttons(self.page)["确认迁移"]

    def finish(self, *results):
        worker, *args = self.panel.submit.call_args.args
        with patch("mint_runtime.invoke", side_effect=results) as invoke:
            message = worker(*args)
            return message, invoke.call_args.kwargs

    def test_preview_then_cancel_and_refresh_invalidate_confirmation(self):
        confirm = self.preview()
        self.click("取消")
        self.page.dispatch(confirm)
        confirm = self.preview()
        self.click("刷新列表")
        self.panel.refresh.assert_called_once()
        self.page.dispatch(confirm)
        self.assertNotIn("确认迁移", buttons(self.page))
        self.panel.submit.assert_not_called()

    def test_host_and_stale_click_excluded(self):
        self.assertFalse(any("#8" in name for name in buttons(self.page)))
        confirm = self.preview()
        self.click("调试 · cmd.exe #9")
        self.page.dispatch(confirm)
        self.assertNotIn("移至 调试", buttons(self.page))
        self.panel.submit.assert_not_called()
        with patch.dict(os.environ, TERN_PANE=""):
            self.assertEqual(list(buttons(Transfer(self.panel, {}, None))), ["刷新列表"])

    def test_single_move_after_preview(self):
        confirm = self.preview()
        self.panel.submit.assert_not_called()
        self.page.dispatch(confirm)
        self.page.dispatch(confirm)
        self.panel.submit.assert_called_once()
        message, params = self.finish(list(reversed(self.rows)), [terminal(7, 12, "调试")])
        self.assertEqual(params, dict(Action="Move", Session="调试", BlockId=7))
        self.assertIn("调试", message)

    def test_retain_and_move_back(self):
        self.click("编译 · cmd.exe #7")
        self.click("保留终端")
        self.panel.submit.assert_not_called()
        self.click("确认保留")
        held = terminal(7, 44, HOLDING)
        _, params = self.finish(self.rows, [held])
        self.assertEqual(params, dict(Action="Retain", BlockId=7))
        self.rows[0] = held
        self.page.refreshed()
        self.click(next(label for label in buttons(self.page) if "#7" in label))
        self.assertNotIn("保留终端", buttons(self.page))
        self.assertIn("移至 调试", buttons(self.page))

    def test_duplicate_names_and_reserved_session(self):
        self.rows.extend([terminal(10, 31, "调试"), terminal(11, 44, HOLDING)])
        self.click("编译 · cmd.exe #7")
        actions = buttons(self.page)
        self.assertNotIn("移至 调试", actions)
        self.assertNotIn("移至 " + HOLDING, actions)
        self.assertIn("保留终端", actions)

    def test_unmanaged_holding_session_is_never_a_target(self):
        self.rows.append(dict(terminal(11, 44, HOLDING), Retained=False))
        self.click("编译 · cmd.exe #7")
        actions = buttons(self.page)
        self.assertNotIn("保留终端", actions)
        self.assertNotIn("移至 " + HOLDING, actions)

    def test_hold_identity_must_match_the_preview(self):
        self.rows.append(terminal(11, 44, HOLDING))
        self.click("编译 · cmd.exe #7")
        self.click("保留终端")
        self.click("确认保留")
        with self.assertRaises(ValueError):
            self.finish([self.source, self.host, terminal(11, 46, HOLDING)])

    def test_changes_cancel_before_mutation(self):
        self.page.dispatch(self.preview())
        worker, *args = self.panel.submit.call_args.args
        for rows in [
            [self.host],
            [self.source, self.host, self.source],
            [dict(self.source, Cwd="C:\\elsewhere"), self.host],
            [dict(self.source, SessionId=32), self.host],
            [self.source, dict(self.host, SessionId=33)],
            [self.source, dict(self.host, Session="其他")],
            [self.source, self.host, terminal(3, 48, "调试")],
            [self.source, self.rows[-1]],
        ]:
            with self.subTest(rows=rows), patch("mint_runtime.invoke", return_value=rows) as invoke:
                with self.assertRaises(ValueError):
                    worker(*args)
                invoke.assert_called_once_with(self.panel.options, "terminals", Action="List")

    def test_result_must_match_destination(self):
        self.page.dispatch(self.preview())
        with self.assertRaises(ValueError):
            self.finish(self.rows, [terminal(7, 50, "调试")])


if __name__ == "__main__":
    unittest.main()
