"""Run only synthetic, local scripts using the real reviewed tool host."""

import hashlib
import json
import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

import mint_display as display
import mint_rpc as rpc
from mint_text import language
from mint_block import Panel
from mint_tool import HERE, open_tool

HEADER = "# mint-tool: rpc-v1\nimport mint_run as run\n"


FORM_SCRIPT = """run.form("Samples", [dict(id="view", label="View", choices=["All","Top"], value="All")])"""


def frame(serial, method, **params):
    return json.dumps({"jsonrpc": "2.0", "method": method, "id": serial,
                       "params": params}).encode() + b"\n"


HELPER = HERE.parent / "luau" / "target"
EXE = "mint-luau.exe" if os.name == "nt" else "mint-luau"


@unittest.skipUnless(any((HELPER / flavor / EXE).exists() for flavor in ("release", "debug")),
                     "Build mint-luau first")
class Sandboxed(unittest.TestCase):
    def test_luau_view_example(self):
        panel = open_tool(HERE / "detail-luau.json")
        self.run_panel(panel)
        first = self.wait(panel, True)
        panel.on_action(f"view-2-{first}")
        second = self.wait(panel, True)
        panel.on_action(f"view-0-{second}")
        third = self.wait(panel, True)
        rows = panel.frame.view.nodes
        self.assertEqual([n.key for n in rows], ["base", "board02", "slots02", "board03"])
        self.assertIn("2.3.9", rows[2].text)
        panel.on_action(f"finish-{third}")
        self.wait(panel)
        self.assertEqual(panel.output, "Check slots: 02 B, 03 A")

    def test_view_reply_and_cancel_are_private_to_one_of_two_live_tools(self):
        a = open_tool(HERE / "detail-luau.json")
        b = open_tool(HERE / "detail-python.json")
        self.run_panel(a)
        self.run_panel(b)
        child = a.process
        old, active = self.wait(a, True), self.wait(b, True)
        self.assertNotEqual(old, active)
        cancel = a.action("cancel")
        for wrong in ("view-2-" + old, "finish-" + old, cancel):
            b.on_action(wrong)
        self.assertEqual(b.frame.prompt[0], active)
        b.on_action("view-2-" + active)
        next_prompt = self.wait(b, True)
        self.assertIn("slots02", [n.key for n in b.frame.view.nodes])
        self.assertEqual(child.snapshot().prompt[0], old)
        a.on_action(cancel)
        self.assertTrue(child._done.wait(4))
        self.assertIn(".l.cancel.", a.receipt)
        b.on_action("finish-" + next_prompt)
        self.wait(b)
        self.assertIn(".p.exit.0", b.receipt)

    def run_panel(self, panel):
        panel.on_action(panel.action("run"))
        self.assertIsInstance(panel.process, rpc.Invocation)
        self.addCleanup(panel.finish, "Cancelled")

    def wait(self, panel, prompt=False):
        end = time.monotonic() + 5
        while time.monotonic() < end:
            panel.poll()
            if not panel.process:
                self.assertFalse(prompt, panel.status)
                return
            if prompt and panel.frame and panel.frame.prompt:
                return panel.frame.prompt[0]
            time.sleep(0.01)
        self.fail("Timeout")

    def test_sandbox(self):
        panel = open_tool(HERE / "sandbox.json")
        self.assertIn("Luau", panel.preview())
        self.assertIn("2,5,8", panel.preview())
        panel.on_action(panel.action("pick-0-1"))
        self.run_panel(panel)
        first = self.wait(panel, True)
        tree = panel.view()
        main = {n.props["key"]: n for n in tree["main"]}
        self.assertNotIn("preview", main)
        self.assertTrue(main["running"].props["collapsed"])
        details = {n.props["key"]: n for n in main["running"].children}
        self.assertIn("rpc-v1", details["preview"].props["text"])
        self.assertIn("12,15,30", details["script"].props["text"])
        self.assertIn("sandbox.luau", details["script"].props["text"])
        self.assertEqual(panel.frame.progress, 50)
        panel.on_action(panel.action("cancel"))
        self.assertIn(".l.cancel.", panel.receipt)
        for answer, expected in (("yes", "Range 12 to 30 (difference 18)"), ("no", "Range 12 to 30")):
            self.run_panel(panel)
            token = self.wait(panel, True)
            panel.on_action(f"yes-{first}")
            self.assertEqual(panel.frame.prompt[0], token)
            panel.on_action(f"{answer}-{token}")
            self.wait(panel)
            self.assertEqual(panel.output, expected)
            self.assertEqual(panel.completed_display.trend, ("Sample values", (12, 15, 30)))
            self.assertEqual(panel.completed_display.lines, ("Range calculated",))
            self.assertEqual(panel.completed_display.table[1][1], ("High", "30"))
            self.assertIn(".l.exit.0", panel.receipt)
        with patch.object(rpc, "TIMEOUT", 0.5):
            self.run_panel(panel)
            self.wait(panel)
            self.assertIn(".l.timeout.", panel.receipt)

    def test_sandbox_form_shares_run_but_not_drafts_or_permissions(self):
        with tempfile.TemporaryDirectory() as d:
            definition = Path(d) / "sandbox.json"
            definition.write_bytes((HERE / "sandbox.json").read_bytes())
            definition.with_suffix(".luau").write_text("""
local fields = {{id="view", label="样本", choices={"全部", "最近"}, value="全部"}}
local event = mint.form("Samples", fields)
assert(event.event == "apply")
fields[1].value = event.values.view
mint.table({"Window"}, {{event.values.view}})
local next = mint.form("Samples", fields)
assert(next.event == "finish" and next.values == nil)
return event.values.view
""", encoding="utf-8")
            panel = open_tool(definition)
            self.run_panel(panel)
            first = self.wait(panel, True)
            saved = dict(panel.values)
            panel.on_action("form-pick-0-1-" + first)
            self.assertEqual(saved, panel.values)
            panel.on_action("apply-" + first)
            second = self.wait(panel, True)
            self.assertNotEqual(first, second)
            self.assertEqual(panel.frame.display.table[1][0], ("最近",))
            self.assertFalse(panel.frame.prompt[1].dirty)
            panel.on_action("form-pick-0-0-" + second)
            panel.on_action("finish-" + second)
            self.wait(panel)
            self.assertEqual(panel.output, "最近")
            self.assertIn(".l.exit.0", panel.receipt)
            self.assertNotIn("最近", panel.receipt)
            self.run_panel(panel)
            third = self.wait(panel, True)
            panel.on_action("apply-" + second)
            self.assertEqual(panel.frame.prompt[0], third)
            panel.on_action(panel.action("cancel"))
            self.assertIn(".l.cancel.", panel.receipt)

    def test_sandbox_named_choice_and_boolean_do_not_share_answers(self):
        with tempfile.TemporaryDirectory() as d:
            definition = Path(d) / "sandbox.json"
            definition.write_bytes((HERE / "sandbox.json").read_bytes())
            source = definition.with_suffix(".luau")
            source.write_text("""
local mode = mint.choose("Mode?", {"Slow", "快速", "Full"})
local more = mint.ask("Detail?")
return mode .. (more and "+" or "-")
""", encoding="utf-8")
            panel = open_tool(definition)
            self.run_panel(panel)
            first = self.wait(panel, True)
            panel.on_action("yes-" + first)
            self.assertEqual(panel.process.snapshot().prompt[0], first)
            panel.on_action("choose-1-" + first)
            second = self.wait(panel, True)
            self.assertNotEqual(first, second)
            panel.on_action("choose-1-" + second)
            panel.on_action("no-" + second)
            self.wait(panel)
            self.assertEqual(panel.output, "快速-")
            self.assertNotIn("快速", panel.receipt)
            self.assertTrue(panel.receipt.endswith(".l.exit.0"))

    def test_sandbox_only_reviewed_bytes_cross_the_pipe(self):
        with tempfile.TemporaryDirectory() as d:
            definition = Path(d) / "ui.json"
            source = Path(d) / "sandbox.luau"
            spec = (HERE / "sandbox.json").read_text()
            definition.write_text(spec)
            source.write_text('return "approved"')
            panel = open_tool(definition)
            review = panel.recheck

            def swap():
                review()
                source.write_text('return "changed later"')

            with patch.object(panel, "recheck", swap):
                self.run_panel(panel)
                self.wait(panel)
                self.assertEqual(panel.output, "approved")
            with self.assertRaises(ValueError):
                open_tool(definition, expected=panel.source_stamp)
            for contents in (spec.replace("sandbox.luau", "../sandbox.luau"),
                             spec.replace('"luau":', '"command":"git","luau":')):
                definition.write_text(contents)
                with self.assertRaises(ValueError):
                    open_tool(definition)
            definition.write_text(spec)
            source.write_bytes(b"x" * 65537)
            with self.assertRaises(ValueError):
                open_tool(definition)

    def test_luau_proposal_is_an_explicit_successful_result(self):
        with tempfile.TemporaryDirectory() as d:
            definition = Path(d) / "sandbox.json"
            definition.write_bytes((HERE / "sandbox.json").read_bytes())
            ref = json.dumps({"v": 1, "action": "a" * 64, "args": [["port", ""]]})
            source = definition.with_suffix(".luau")
            source.write_text("return mint.propose('" + ref + "', {port='COM7'})")
            panel = open_tool(definition)
            self.run_panel(panel)
            self.wait(panel)
            self.assertIn(".l.exit.0", panel.receipt)
            self.assertTrue(panel.output.startswith("mint-action:"))
            self.assertEqual(json.loads(panel.output.split(":", 1)[1])["args"], [["port", "COM7"]])
            panel.on_action(panel.action("pick-0-1"))
            self.assertEqual(panel.output, "")
            self.assertIsNone(panel.result_label)

    def test_sandbox_review_and_denial(self):
        with tempfile.TemporaryDirectory() as d:
            definition = Path(d) / "sandbox.json"
            definition.write_bytes((HERE / "sandbox.json").read_bytes())
            source = definition.with_suffix(".luau")
            source.write_bytes((HERE / "sandbox.luau").read_bytes())
            panel = open_tool(definition, read_only=True)
            panel.on_action(panel.action("run"))
            self.assertIsNone(panel.process)
            panel = open_tool(definition)
            source.write_text('error("secret")')
            panel.on_action(panel.action("run"))
            self.assertIn(".l.denied.", panel.receipt)
            for code in ('error("secret")', 'mint.send("secret")', 'while true do end',
                         'return string.rep("a",513)', 'return os.getenv("USER")',
                         'mint.trend("x",{1,2,z=4}); return "bad"',
                         'mint.table({"A"},{{"x", "y"}}); return "bad"'):
                source.write_text(code)
                panel = open_tool(definition)
                self.run_panel(panel)
                self.wait(panel)
                self.assertIn(".l.exit.1", panel.receipt)
                self.assertEqual(panel.output, "")
                self.assertNotIn("secret", panel.status)


class Display(unittest.TestCase):
    def test_only_bounded_data_not_node_or_action_properties(self):
        for data in [
            {"line": "escape\x1b[1m"}, {"line": "a" * 161}, {"line": "text", "role": "mint.run"},
            {"columns": ["a", "a"], "rows": [["b", "c"]]},
            {"columns": ["a"], "rows": [["b", "c"]]},
            {"columns": ["a"], "rows": [[{"text": "x", "actions": {"click": "run"}}]]},
            {"columns": ["a"], "rows": [["b"]] * 11},
            {"columns": ["a", "b", "c", "d", "e"], "rows": [["1"] * 5]},
            {"label": "n", "points": [0, True]}, {"label": "n", "points": [1, float("nan")]},
            {"label": "n", "points": [1, 1e18]}, {"label": "n", "points": [0] * 65},
            {"label": "n", "points": [0, 1], "token": "red"},
        ]:
            with self.subTest(data=data), self.assertRaises(ValueError):
                rpc.request(frame(2, "run.display", **data), 2)

    def test_coalescing_retains_tail_and_flushes_terminal_state(self):
        stream = display.Stream()
        stream.latest = stream.latest.update(*display.parse({"line": "first"}))
        first = stream.read(5.0)
        for i in range(100):
            stream.latest = stream.latest.update(*display.parse({"line": str(i)}))
            stream.latest = stream.latest.update(*display.parse({"label": "x", "points": [0, i]}))
            self.assertIs(stream.read(5.0 + i / 1000), first)
        visible = stream.read(5.21)
        self.assertEqual(visible.total, 101)
        self.assertEqual(visible.lines, tuple(str(i) for i in range(92, 100)))
        self.assertEqual(visible.trend, ("x", (0, 99)))
        stream.latest = stream.latest.update(*display.parse({"line": "last"}))
        self.assertEqual(stream.read(5.22, final=True).lines[-1], "last")
        self.assertEqual(visible.lines[-1], "99")


class Protocol(unittest.TestCase):
    def test_view_bounds_identity_and_node_properties(self):
        text = dict(kind="text", key="info", text="Example")
        button = dict(kind="button", key="toggle", text="Show")
        row = dict(kind="row", key="entry", children=[text, button])

        def decode(nodes):
            return rpc.request(frame(2, "run.view", nodes=nodes), 2)[1]

        model = decode([row])
        identities = {}
        model.bind(identities)
        self.assertEqual(model.buttons, ("toggle",))
        decode([dict(row, children=[button])]).bind(identities)
        for other in ([button], [dict(row, key="changed")], [dict(text, key="entry")]):
            with self.assertRaises(ValueError):
                decode(other).bind(identities.copy())
        for bad in ([], {}, [row, text], [dict(row, children=[])], [dict(row, children=[row])],
                    [dict(row, children=[dict(text, key=f"b{i}") for i in range(4)])],
                    [dict(text, key="a.b")], [dict(text, key="A")], [dict(text, text="x"*97)],
                    [dict(text, text="\u202e")], [dict(button, text=" ")], [dict(button, text="x"*17)],
                    [dict(button, kind="input")], [dict(button, role="mint.run")],
                    [dict(button, actions={"click": "run"})], [dict(text, key=f"a{i}") for i in range(9)],
                    [dict(button, key=f"a{i}") for i in range(7)],
                    [dict(row, key=f"r{i}", children=[dict(text, key=f"t{i}_{j}") for j in range(3)])
                     for i in range(6)]):
            with self.subTest(nodes=bad), self.assertRaises(ValueError):
                decode(bad)

    def test_view_sdk_only_accepts_granted_clicks_or_finish(self):
        import mint_run
        nodes = [dict(kind="button", key="show", text="Info")]
        with patch.object(mint_run, "_call") as call:
            for version in (None, 2, True, 1.0):
                with patch.object(mint_run, "_view_version", version), self.assertRaises(RuntimeError):
                    mint_run.view(nodes)
            call.assert_not_called()
            with patch.object(mint_run, "_view_version", 1):
                for reply in ({"event": "click", "key": "unknown"}, {"event": "finish", "key": "show"},
                              {"event": "click", "key": "show", "args": []}, {"event": "run"}, None):
                    call.return_value = reply
                    with self.assertRaises(ValueError):
                        mint_run.view(nodes)

    def test_choose_is_plain_bounded_text_not_an_action(self):
        labels = ["Left", "右侧", "A" * 16, "One", "Two", "3"]
        self.assertEqual(rpc.request(frame(2, "run.choose", question="Test?", labels=labels), 2),
                         ("run.choose", rpc.Choice("Test?", tuple(labels))))
        for bad in ([], ["one"], labels + ["extra"], "AB", {"a": 1, "b": 2},
                    ["a", 2], ["a", {"label": "b", "value": "cmd"}], ["a", True],
                    ["a", " "], ["a", "a "], ["A B", "A  B"], ["a", "a"], ["A", "ａ"], ["a", "b\n"],
                    ["a", "b\u202e"], ["a", "x" * 17]):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rpc.request(frame(2, "run.choose", question="Test?", labels=bad), 2)
        for packet in (
                frame(2, "run.ask", question="?", labels=labels),
                frame(2, "run.choose", question="?", labels=labels, default=1),
                frame(2, "run.choose", question="?", labels=labels, action="run"),
                frame(2, "run.choose", question="x" * 161, labels=labels)):
            with self.assertRaises(ValueError):
                rpc.request(packet, 2)
        with self.assertRaises(ValueError):
            rpc.request(frame(2, "run.choose", question="?", labels=labels), 3)

    def test_form_validates_fields_and_defaults_before_rendering(self):
        field = {"id": "range", "label": "Range", "choices": ["All", "最近"], "value": "All"}
        def decode(rows, title="Samples"):
            return rpc.request(frame(2, "run.form", title=title, fields=rows), 2)[1]
        form = decode([field])
        self.assertFalse(form.dirty)
        self.assertEqual(form.values(), {"range": "All"})
        for bad in (
            [], {}, [None], [field] * 4, [field, dict(field, id="other")],
            [field, dict(field, label="Units")], [field, dict(field, id="other", label="ＲANGE")],
            [dict(field, id="Field")], [dict(field, id="a" * 25)], [dict(field, id="x.y")],
            [dict(field, label=" X")], [dict(field, label="x" * 17)], [dict(field, label="!-")],
            [dict(field, value="all")], [dict(field, value=True)], [dict(field, extra=1)],
            [dict(field, choices=["All", "Ａll"])], [dict(field, choices=["All", False])],
            [dict(field, choices=["All", "B", "C", "D", "E"])], [dict(field, choices=["All"])],
        ):
            with self.assertRaises(ValueError):
                decode(bad)
        for title in ("", "x" * 81, "a\nb", "a\x1bb", None):
            with self.assertRaises(ValueError):
                decode([field], title)
        with self.assertRaises(ValueError):
            rpc.request(frame(2, "run.form", title="Samples", fields=[field], apply=True), 2)

    def test_form_capability_and_response_are_specific_to_the_fields(self):
        import mint_run
        rows = [{"id": "view", "choices": ["Top", "All"], "value": "All", "label": "View"}]
        with patch.object(mint_run, "_call") as call:
            for version in (None, 2, True):
                with patch.object(mint_run, "_form_version", version), self.assertRaises(RuntimeError):
                    mint_run.form("Mode", rows)
            call.assert_not_called()
            with patch.object(mint_run, "_form_version", 1):
                for reply in (None, {"event": "finish", "values": {}}, {"event": "run"},
                              {"event": "apply", "values": {"view": "Other"}},
                              {"event": "apply", "values": {"other": "Top"}},
                              {"event": "apply", "values": {"view": "All", "extra": True}}):
                    call.return_value = reply
                    with self.assertRaises(ValueError):
                        mint_run.form("Mode", rows)

    def test_choose_requires_an_explicit_grant_and_a_known_answer(self):
        import mint_run
        with patch.object(mint_run, "_call", return_value="unknown") as call:
            for version in (None, True, 2):
                with patch.object(mint_run, "_choose_version", version), self.assertRaises(RuntimeError):
                    mint_run.choose("Mode?", ["A", "B"])
            call.assert_not_called()
            with patch.object(mint_run, "_choose_version", 1), self.assertRaises(ValueError):
                mint_run.choose("Mode?", ["A", "B"])

    def test_only_explicit_version_and_exact_capabilities(self):
        hello = frame(1, "run.hello", version=1, capabilities=rpc.METHODS)
        self.assertEqual(rpc.request(hello, 1), ("run.hello", None))
        for bad in (
                frame(1, "run.hello", version=2, capabilities=rpc.METHODS),
                frame(1, "run.hello", version=True, capabilities=rpc.METHODS),
                frame(1, "run.hello", version=1, capabilities=rpc.METHODS + ["terminal.send"]),
                frame(1, "run.hello", version=1, capabilities=[]),
                frame(1, "run.progress", percent=0),
                hello.replace(b'"id": 1', b'"id": 1, "id": 1'),
                hello.rstrip(), hello + hello, b"\xff\n"):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rpc.request(bad, 1)

    def test_reject_forbidden_fields_out_of_order_controls_and_limits(self):
        for bad in (
                frame(2, "run.hello", version=1, capabilities=rpc.METHODS),
                frame(2, "terminal.send", text="x"),
                frame(2, "run.progress", percent=0, target="other"),
                frame(2, "run.progress", percent=True), frame(2, "run.progress", percent=101),
                frame(1, "run.ask", question="ok?"), frame(2, "run.ask", question="x"*161),
                frame(2, "run.result", text="x"*513), frame(2, "run.result", text=" "),
                frame(2, "run.result", text="\x1b]52;"), frame(2, "run.ask", question="\u202e"),
                frame(2, "run.ask", question="a\nb"), frame(2, "run.ask", question=None),
                b" " * rpc.FRAME + frame(2, "run.progress", percent=1)):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                rpc.request(bad, 2)
        with self.assertRaises(ValueError):
            rpc.request(frame(129, "run.progress", percent=0), 129)


class Interactive(unittest.TestCase):
    def test_view_keyboard_and_reordering_preserve_the_same_board(self):
        from tern_sdk import Key
        from tern_sdk.reconcile import View

        panel = open_tool(HERE / "detail-python.json", project=True)
        job = self.start(panel)
        first = self.wait(panel, True)
        run = panel.run_id
        self.assertIsNone(panel.on_key(Key("enter")))
        self.assertIsNone(panel.on_key(Key("paste", text="\t\r")))
        panel.on_key(Key("tab"))
        panel.on_key(Key("tab"))
        target = panel.on_key(Key("tab"))
        self.assertEqual(target, f"main.view-{run}.board02.toggle02")
        self.assertTrue(View.build(panel.view()).nodes()[target].props["on"])
        self.assertEqual(panel.on_key(Key("enter")), "")
        second = self.wait(panel, True)
        self.assertIsNone(panel.on_key(Key("enter")))
        before = View.build(panel.view())
        self.assertNotEqual(first, second)
        panel.on_action("view-0-" + second)
        third = self.wait(panel, True)
        after = View.build(panel.view())
        root = f"main.view-{run}"
        rows = after.nodes()[root].children
        self.assertEqual([n.id for n in rows], [root+"."+k for k in
                         ("base", "board02", "slots02", "board03")])
        self.assertIn("2.3.9", after.nodes()[root+".slots02"].props["text"])
        ops = before.ops(after, "tool")
        self.assertIn(["del", root+".board01"], ops)
        self.assertFalse(any(op[0] in ("add", "del") and op[1] != root+".board01" for op in ops))
        for old in first, second:
            panel.on_action("view-2-" + old)
            panel.on_action("finish-" + old)
        self.assertEqual(job.snapshot().prompt[0], third)
        panel.on_action("view-2-" + third)
        fourth = self.wait(panel, True)
        self.assertNotEqual(third, fourth)
        self.assertFalse(panel.frame.view.buttons)
        self.assertIn("slots03", [n.key for n in panel.frame.view.nodes])
        self.assertEqual(panel.on_key(Key("tab", shift=True)), "main.view-finish")
        panel.on_key(Key("enter"))
        self.wait(panel)
        self.assertEqual(panel.output, "Check slots: 02 B, 03 A")
        self.assertEqual(panel.run_id, run)
        self.assertNotIn("slots", panel.receipt)
        self.assertTrue(panel.receipt.endswith(".p.exit.0"))

    def test_view_reply_keeps_disabled_tree_until_replaced_or_cancelled(self):
        from tern_sdk.reconcile import View
        panel = self.panel("""
answer = run.view([dict(kind="button", key="item", text="Details")])
assert answer == {"event":"click","key":"item"}
import time
time.sleep(15)
""")
        child = self.start(panel)
        token = self.wait(panel, True)
        for bad in (True, -1, 1, "item", {"event": "finish"}):
            child.answer(token, bad)
        self.assertEqual(child.snapshot().prompt[0], token)
        panel.on_action("view-0-" + token)
        self.assertIsNone(panel.frame.prompt)
        entry = View.build(panel.view()).nodes()[f"main.view-{panel.run_id}.item"]
        self.assertTrue(entry.props["disabled"])
        self.assertFalse(entry.props.get("actions"))
        cancel = panel.action("cancel")
        panel.on_action(cancel)
        self.assertTrue(child._done.wait(4))
        self.assertIsNone(panel.frame)
        self.assertIn(".p.cancel.", panel.receipt)
        self.start(panel)
        next_token = self.wait(panel, True)
        for old in ("view-0-" + token, "finish-" + token, cancel):
            panel.on_action(old)
        self.assertEqual(panel.frame.prompt[0], next_token)

    def test_view_timeout_and_bad_followup_leave_no_interactive_controls(self):
        view = 'run.view([dict(kind="text", key="item", text="Details")])'
        with patch.object(rpc, "TIMEOUT", 1):
            panel = self.panel(view)
            child = self.start(panel)
            token = self.wait(panel, True)
            self.assertTrue(child._done.wait(4))
            panel.on_action("finish-" + token)
            self.assertIn(".p.timeout.", panel.receipt)
            self.assertIsNone(panel.frame)
        for script, event in (
                (view + '\nrun.ask("again?")', 'finish-'),
                ('run.view([dict(kind="button", key="item", text="More")])\n' + view, 'view-0-')):
            panel = self.panel(script)
            self.start(panel)
            panel.on_action(event + self.wait(panel, True))
            self.wait(panel)
            self.assertIn(".p.protocol.", panel.receipt)
            self.assertFalse(panel.output)
            self.assertIsNone(panel.frame)

    def test_view_shares_the_budget_with_other_questions(self):
        panel = self.panel("""
run.ask("Inspect?")
run.choose("Pick", ["One", "Two"])
run.form("Adjust", [dict(id="mode", label="Mode", choices=["A", "B"], value="B")])
for _ in range(2):
    run.view([dict(kind="button", key="more", text="More")])
run.result("Unreachable")
""")
        self.start(panel)
        for prefix in ("yes-", "choose-0-", "apply-", "view-0-"):
            panel.on_action(prefix + self.wait(panel, True))
        self.wait(panel)
        self.assertIn(".p.protocol.", panel.receipt)
        self.assertFalse(panel.output)

    def setUp(self):
        root = tempfile.TemporaryDirectory(prefix="Mint 工具 & ")
        self.addCleanup(root.cleanup)
        self.directory = Path(root.name).resolve()
        self.script = self.directory / "script.py"
        self.path = self.directory / "demo.json"
        self.path.write_text(json.dumps({
            "version": 1, "title": "Fixture", "fields": [],
            "actions": [{"label": "Run", "python": "script.py", "args": ["two words", "&"]}],
        }), encoding="utf-8")

    def panel(self, script, **kwargs):
        self.script.write_text(HEADER + script, encoding="utf-8")
        return open_tool(self.path, **kwargs)

    def start(self, panel):
        panel.on_action(panel.action("run"))
        child = panel.process
        self.assertIsInstance(child, rpc.Invocation)

        def cleanup():
            child.revoke()
            self.assertTrue(child._done.wait(4))
            self.assertIsNotNone(child._job.child.poll())
            self.assertTrue(child._job.child.stdout.closed)
            self.assertTrue(child._job.child.stdin.closed)
        self.addCleanup(cleanup)
        return child

    def wait(self, panel, prompt=False):
        end = time.monotonic() + 6
        while time.monotonic() < end:
            panel.poll()
            if not panel.process:
                self.assertFalse(prompt, panel.status)
                return
            if prompt and panel.frame and panel.frame.prompt:
                return panel.frame.prompt[0]
            time.sleep(0.02)
        self.fail("Run did not settle")

    def test_progress_slot_reports_only_unsampled_updates_of_this_invocation(self):
        panel = self.panel("for i in range(12): run.progress(i)\nrun.result('PRIVATE_RESULT')")
        child = self.start(panel)
        # The host did not poll. Eleven writes replaced an unread value, and
        # the last write never reached a running snapshot.
        self.assertTrue(child._done.wait(5))
        panel.poll()
        dock = panel.view()["dock"][0]
        tag = hashlib.sha256(panel.receipt.encode("ascii")).hexdigest()
        self.assertEqual(dock.props["role"], panel.receipt)
        self.assertEqual(dock.children[1].props["role"], f"mint.q1.{tag}.12.11.1.-.1")
        self.assertEqual(dock.children[1].children[0].props["role"], "mint.close")
        next_child = self.start(panel)
        self.assertIsNone(panel.progress_role)
        self.assertTrue(next_child._done.wait(5))
        panel.poll()
        self.assertNotIn(tag, panel.progress_role)

    def test_progress_subscription_distinguishes_absent_reads_from_zero(self):
        quiet = self.panel("run.result('OK')")
        self.start(quiet)
        self.wait(quiet)
        self.assertTrue(quiet.progress_role.endswith(".0.0.0.-.1"))
        panel = self.panel("run.progress(11)\nrun.ask('PRIVATE_QUESTION')\nrun.result('OK')")
        child = self.start(panel)
        self.wait(panel, True)
        panel.on_action(panel.action("cancel"))
        self.assertRegex(panel.progress_role, r"^mint\.q1\.[0-9a-f]{64}\.1\.0\.0\.[0-9]+\.[01]$")
        previous = panel.progress_role
        self.assertTrue(child._done.wait(5))
        self.assertEqual(panel.progress_role, previous)
        self.assertTrue(panel.receipt.endswith(".p.cancel.0"))

    def test_language_is_a_launch_snapshot_and_not_an_argument(self):
        for current, resolved in (("zh-Hans", "zh-Hans"), ("zh-Hant", "zh-Hant"),
                                  ("en", "en"), ("unexpected", "en")):
            with self.subTest(language=current):
                token = language.set(current)
                try:
                    panel = self.panel("import sys\nassert sys.argv[1:] == ['two words', '&']\n"
                                       "run.result(run.ui_language)")
                    self.start(panel)
                finally:
                    language.reset(token)
                self.wait(panel)
                self.assertEqual(panel.output, resolved)

    def test_translated_question_preserves_script_data_and_receipt(self):
        token = language.set("zh-Hant")
        self.addCleanup(language.reset, token)
        panel = self.panel("run.progress(40)\nanswer = run.ask('Run')\n"
                           "run.trend('Cancelled', [1, 5])\n"
                           "for i in range(10): run.log('Completed')\n"
                           "run.result('Yes' if answer else 'No')")
        self.start(panel)
        question = self.wait(panel, True)
        tree = panel.view()
        main = {node.props["key"]: node for node in tree["main"]}
        self.assertIn("互動式 Python", main["scope"].props["text"])
        self.assertIn("權限", main["origin"].props["text"])
        self.assertEqual(main["question"].props["text"], "Run")
        yes = main["reply-" + question].children[1].props
        self.assertEqual(yes["text"], "是")
        self.assertEqual(yes["actions"]["click"], "yes-" + question)
        self.assertIn("進度", panel.status)
        self.assertNotIn(panel.run_id, str(main["status"].props))
        self.assertNotIn("source", main)
        details = {n.props["key"]: n for n in main["running"].children}
        self.assertIn(panel.run_id, details["reference"].props["text"])
        self.assertEqual(panel.preview(), details["preview"].props["text"])
        self.assertIn("60", details["scope"].props["text"])
        panel.on_action(yes["actions"]["click"])
        self.wait(panel)
        tree = panel.view()
        main = {node.props["key"]: node for node in tree["main"]}
        self.assertEqual(panel.output, "Yes")
        self.assertIn("source", main)
        self.assertEqual(panel.preview(), main["preview"].props["text"])
        self.assertIn("60", main["scope"].props["text"])
        self.assertTrue(main["receipt"].props["collapsed"])
        self.assertNotIn("running", main)
        self.assertIn("Cancelled", main["trend-title"].props["text"])
        self.assertIn("最高 5", main["trend-title"].props["text"])
        self.assertIn("省略前 2 行", main["log-title"].props["text"])
        self.assertIn("Completed", main["log-tail"].props["text"])
        self.assertEqual(tree["dock"][0].props["role"], panel.receipt)
        self.assertTrue(panel.receipt.endswith(".p.exit.0"))

    def test_localized_stop_reasons_keep_machine_receipts(self):
        token = language.set("zh-Hans")
        self.addCleanup(language.reset, token)
        panel = self.panel("run.ask('Wait?')")
        self.start(panel)
        self.wait(panel, True)
        panel.on_action(panel.action("cancel"))
        self.assertEqual(panel.status, "已取消")
        self.assertTrue(panel.receipt.endswith(".p.cancel.0"))
        with patch.object(rpc, "TIMEOUT", 0.5):
            self.start(panel)
            self.wait(panel)
        self.assertEqual(panel.status, "已超时")
        self.assertTrue(panel.receipt.endswith(".p.timeout.0"))

    def test_no_implicit_launch_or_downgrade(self):
        ready = self.directory / "ready"
        panel = self.panel("open('ready','w').close()", read_only=True)
        panel.on_action(panel.action("run"))
        self.assertIsNone(panel.process)
        legacy = Panel(self.path, "Local", True)
        legacy.dispatch("run")
        self.assertIsNone(legacy.process)
        panel = open_tool(self.path)
        self.script.write_text("open('ready','w').close()", encoding="utf-8")
        panel.on_action(panel.action("run"))
        self.assertTrue(panel.receipt.endswith(".denied.0"))
        self.assertFalse(ready.exists())
        self.script.write_text("# mint-tool: rpc-v8\n", encoding="utf-8")
        with self.assertRaises(ValueError):
            open_tool(self.path)

    def test_snippet_proposal_is_a_result_and_never_an_input_capability(self):
        template = {"v": 1, "action": "b" * 64, "args": [["port", ""], ["baud", ""]]}
        code = f'run.propose({json.dumps(template)!r}, {{"baud": "115200", "port": "串口 7"}})'
        panel = self.panel(code)
        self.start(panel)
        self.wait(panel)
        self.assertTrue(panel.receipt.endswith(".p.exit.0"))
        self.assertEqual(json.loads(panel.output.removeprefix("mint-action:")),
                         {**template, "args": [["port", "串口 7"], ["baud", "115200"]]})
        offered = [row for row in panel.view()["main"] if row.props.get("role") == "mint.proposal"]
        self.assertEqual(len(offered), 1)
        self.assertTrue(offered[0].props["collapsed"])
        self.assertNotIn("115200", panel.receipt)
        self.assertEqual(rpc.METHODS, ["run.progress", "run.ask", "run.result"])

    def test_failed_child_cannot_leave_a_suggestion(self):
        panel = self.panel('run.result("mint-action:bad")\nraise SystemExit(3)')
        self.start(panel)
        self.wait(panel)
        self.assertNotIn("mint.proposal", str(panel.view()))
        self.assertFalse(panel.output)

    def test_reject_target_overrides_duplicate_parameters_and_missing_values(self):
        import mint_run
        ref = {"v": 1, "action": "a" * 64, "args": [["name", ""]]}
        with patch.object(mint_run, "result") as output:
            for template, params in (
                    ({**ref, "send": True}, {"name": "A"}),
                    ({**ref, "target": 1}, {"name": "A"}),
                    ({**ref, "v": True}, {"name": "A"}),
                    ({**ref, "args": ref["args"] * 2}, {"name": "A"}),
                    ({**ref, "args": [["file:path", ""]]}, {"file:path": "x"}),
                    (ref, {}), (ref, {"name": "a", "other": "b"}), (ref, {"name": "a\r"}),
                    (ref, {"name": "x" * 512})):
                with self.subTest(params=list(params)), self.assertRaises(ValueError):
                    mint_run.propose(json.dumps(template), params)
            output.assert_not_called()

    def test_exact_script_bytes_after_process_creation(self):
        panel = self.panel("open('wrong-data','w').close()")
        # Simulate changed source between the last parent verification and bootstrap.
        with patch.object(panel, "recheck"):
            self.script.write_text(HEADER + "open('replacement','w').close()", encoding="utf-8")
            self.start(panel)
            self.wait(panel)
        self.assertFalse((self.directory / "replacement").exists())
        self.assertNotEqual(panel.status, "Completed")

    @patch.object(display, "INTERVAL", 120)
    def test_documented_form_filters_in_the_same_process(self):
        # No normal sample can occur before the run times out. A new
        # question must publish its updated table alongside the controls.
        example = (HERE / "interactive.md").read_text(encoding="utf-8").split(
            "### Adjust more than one parameter", 1)[1].split("```python\n", 1)[1].split("```", 1)[0]
        panel = self.panel(example)
        self.start(panel)
        first = self.wait(panel, True)
        self.assertEqual(panel.frame.display.table[1][0], ("All", "20", "2"))
        for pick in ("0-0", "1-0"):
            panel.on_action(f"form-pick-{pick}-{first}")
        self.assertEqual(panel.frame.display.table[1][0], ("All", "20", "2"))
        panel.on_action("apply-" + first)
        second = self.wait(panel, True)
        self.assertEqual(panel.frame.display.table[1][0], ("Last 4", "10", "2"))
        panel.on_action("form-pick-1-2-" + second)
        panel.on_action("finish-" + second)
        self.wait(panel)
        self.assertEqual(panel.output, "2 above 10")

    def test_edits_stay_local_until_apply_and_finish_discards_the_next_draft(self):
        panel = self.panel("""
fields = [
    dict(id='window', label='Window', choices=['Last 4', 'All'], value='All'),
    dict(id='limit', label='Limit', choices=['10', '20', '30'], value='20'),
]
values = run.form('Samples', fields)['values']
run.table(['Window', 'Limit'], [[values['window'], values['limit']]])
for field in fields:
    field['value'] = values[field['id']]
assert run.form('Samples', fields) == {'event': 'finish'}
run.result(values['window'] + ' / ' + values['limit'])
""")
        child = self.start(panel)
        run_id = panel.run_id
        first = self.wait(panel, True)
        original = child.snapshot().prompt
        for wrong in (True, 1, {"event": "finish"}, "apply", None):
            child.answer(first, wrong)
        for row, col in ((0, True), (-1, 0), (2, 0), (1, 3), (False, 0)):
            child.pick(first, row, col)
        panel.on_action(f"pick-0-0-{first}")
        panel.on_action(f"choose-0-{first}")
        self.assertEqual(child.snapshot().prompt, original)
        panel.on_action(f"form-pick-0-0-{first}")
        panel.on_action(f"form-pick-1-2-{first}")
        self.assertTrue(panel.frame.prompt[1].dirty)
        self.assertEqual(panel.frame.prompt[1].picks, (0, 2))
        self.assertFalse(panel.frame.display.table)
        main = {n.props["key"]: n for n in panel.view()["main"]}
        pick = main[f"param-{first}-1"].children[0].children[2].props
        self.assertTrue(pick["on"])
        self.assertEqual(pick["actions"]["click"], f"form-pick-1-2-{first}")
        self.assertNotIn("Last 4", str(pick["actions"]))
        panel.on_action(f"apply-{first}")
        second = self.wait(panel, True)
        self.assertNotEqual(first, second)
        self.assertEqual(panel.run_id, run_id)
        self.assertIs(panel.process, child)
        self.assertEqual(panel.frame.display.table[1][0], ("Last 4", "30"))
        self.assertFalse(panel.frame.prompt[1].dirty)
        for event in ("form-pick-0-1-", "apply-", "finish-"):
            panel.on_action(event + first)
        self.assertEqual(child.snapshot().prompt[0], second)
        self.assertFalse(child.snapshot().prompt[1].dirty)
        panel.on_action("form-pick-0-1-" + second)
        panel.on_action("finish-" + second)
        self.wait(panel)
        self.assertEqual(panel.output, "Last 4 / 30")
        self.assertNotIn("Last 4", panel.receipt)
        self.assertTrue(panel.receipt.endswith(".p.exit.0"))

    def test_form_cancellation_removes_draft_and_replay_rights(self):
        panel = self.panel(FORM_SCRIPT + "\nrun.result('accepted')")
        child = self.start(panel)
        first = self.wait(panel, True)
        panel.on_action("form-pick-0-1-" + first)
        panel.on_action(panel.action("cancel"))
        self.assertTrue(child._done.wait(4))
        self.assertIn(".p.cancel.", panel.receipt)
        self.start(panel)
        second = self.wait(panel, True)
        for event in ("form-pick-0-1-", "apply-", "finish-"):
            panel.on_action(event + first)
        self.assertEqual(panel.frame.prompt[0], second)
        self.assertFalse(panel.frame.prompt[1].dirty)
        panel.on_action("apply-" + second)
        self.wait(panel)
        self.assertEqual(panel.output, "accepted")

    def test_finish_closes_all_questions_and_form_shares_the_run_budget(self):
        for trailing in ("run.ask('More?')", "run.choose('More?', ['Yes','No'])", FORM_SCRIPT):
            with self.subTest(trailing=trailing):
                panel = self.panel(FORM_SCRIPT + "\n" + trailing)
                self.start(panel)
                panel.on_action("finish-" + self.wait(panel, True))
                self.wait(panel)
                self.assertEqual(panel.status, "Protocol error")
        panel = self.panel((FORM_SCRIPT + "\n") * 5)
        self.start(panel)
        for _ in range(4):
            panel.on_action("apply-" + self.wait(panel, True))
        self.wait(panel)
        self.assertEqual(panel.status, "Protocol error")

    def test_form_is_not_an_unbounded_lease(self):
        with patch.object(rpc, "TIMEOUT", 1):
            panel = self.panel(FORM_SCRIPT + "\nrun.result('accepted')")
            job = self.start(panel)
            key = self.wait(panel, True)
            self.assertTrue(job._done.wait(4))
            panel.on_action("apply-" + key)
            self.assertIn(".p.timeout.", panel.receipt)
            self.assertIsNone(panel.frame)
            self.assertFalse(panel.output)

    def test_choose_cancel_replay_wrong_type_and_one_shot(self):
        panel = self.panel("""
a = run.choose("Mode?", ["Quick", "Full"])
b = run.choose("Mode?", ["Quick", "Full"])
run.result(a + " / " + b)
""")
        old = self.start(panel)
        stale = self.wait(panel, True)
        panel.on_action(panel.action("cancel"))
        self.assertTrue(old._done.wait(3))
        self.assertIsNone(panel.frame)
        self.assertFalse(panel.output)
        child = self.start(panel)
        token = self.wait(panel, True)
        buttons = next(row for row in panel.view()["main"] if row.props["key"] == "reply-" + token)
        self.assertEqual([b.props["text"] for b in buttons.children], ["Quick", "Full"])
        self.assertEqual([b.props["role"] for b in buttons.children], ["mint.option-0", "mint.option-1"])
        panel.on_action("choose-0-" + stale)
        panel.on_action("yes-" + token)
        panel.on_action("choose-9-" + token)
        for wrong in (True, False, "Full", -1, 2, None):
            child.answer(token, wrong)
        self.assertEqual(child.snapshot().prompt[0], token)
        panel.on_action("choose-1-" + token)
        second = self.wait(panel, True)
        panel.on_action("choose-0-" + token)
        self.assertEqual(child.snapshot().prompt[0], second)
        panel.on_action("choose-0-" + second)
        self.wait(panel)
        self.assertEqual(panel.output, "Full / Quick")
        self.assertNotIn("Full", panel.receipt)

    def test_choice_localizes_the_host_without_changing_labels_or_event_data(self):
        for locale, expected in (("en", "permissions"), ("zh-Hans", "权限"), ("zh-Hant", "權限")):
            with self.subTest(locale=locale):
                token = language.set(locale)
                try:
                    panel = self.panel("run.result(run.choose('Test mode?', ['Slow','快速','Full']))")
                    self.start(panel)
                    key = self.wait(panel, True)
                    main = {n.props["key"]: n for n in panel.view()["main"]}
                    self.assertIn(expected, main["origin"].props["text"])
                    self.assertEqual(main["question"].props["text"], "Test mode?")
                    choice = main["reply-" + key].children[1].props
                    self.assertEqual(choice["text"], "快速")
                    self.assertEqual(choice["actions"]["click"], "choose-1-" + key)
                    panel.on_action(choice["actions"]["click"])
                    self.wait(panel)
                    self.assertEqual(panel.output, "快速")
                    self.assertNotIn("快速", panel.receipt)
                finally:
                    language.reset(token)

    def test_choose_shares_the_question_limit_and_deadline(self):
        panel = self.panel("""
for i in range(2):
    run.ask("Ready?")
    run.choose("Mode?", ["A","B"])
run.choose("Too many?", ["A","B"])
""")
        self.start(panel)
        for _ in range(2):
            panel.on_action("yes-" + self.wait(panel, True))
            panel.on_action("choose-0-" + self.wait(panel, True))
        self.wait(panel)
        self.assertEqual(panel.status, "Protocol error")

    def test_late_click_before_next_poll_still_finishes_the_expired_run(self):
        for script, click in (("run.choose('Mode?', ['A', 'B'])", "choose-1-"),
                              ("run.ask('Continue?')", "yes-")):
            with self.subTest(script=script), patch.object(rpc, "TIMEOUT", 1):
                panel = self.panel(script)
                child = self.start(panel)
                token = self.wait(panel, True)
                self.assertTrue(child._done.wait(4))
                panel.on_action(click + token)
                panel.poll()
                self.assertFalse(panel.output)
                self.assertIsNone(child.snapshot().prompt)
                self.assertIn(".timeout.", panel.receipt)

    def test_decisions_belong_to_one_run_and_one_question(self):
        panel = self.panel("""
import os, sys
assert sys.argv[1:] == ["two words", "&"]
assert not os.getenv("MINT_SYNTHETIC")
assert sys.stdin is None and os.read(0, 1) == b''
print("PRIVATE_DIAGNOSTIC")
sys.stderr.write("z"*150000)
run.progress(37)
a = run.ask("包含范围？")
b = run.ask("Question 2?")
run.result(f"{run.run_id} {a} {b}")
""")
        with patch("mint_job.os.environ", dict(os.environ, MINT_SYNTHETIC="private")):
            self.start(panel)
        first = self.wait(panel, True)
        self.assertIn("37%", panel.status)
        progress = next(n for n in panel.view()["main"] if n.props.get("role") == "mint.progress")
        self.assertEqual(progress.props["value"], 0.37)
        self.assertEqual(panel.view()["main"][2].props["role"], "mint.rpc")
        panel.on_action("yes-" + first)
        second = self.wait(panel, True)
        self.assertNotEqual(first, second)
        panel.on_action("yes-" + first)
        self.assertEqual(panel.process.snapshot().prompt[0], second)
        panel.on_action("no-" + second)
        self.wait(panel)
        self.assertEqual(panel.output, f"{panel.run_id} True False")
        self.assertTrue(panel.receipt.endswith(".p.exit.0"))
        self.assertNotIn("PRIVATE_DIAGNOSTIC", str(panel.view()))
        self.assertNotIn("True", panel.receipt)

    def test_data_is_transient_and_does_not_enter_results(self):
        panel = self.panel("run.trend('Signal', [2, 1, 3])\n"
                           "run.table(['A', 'B'], [['x', 'y']])\n"
                           "for i in range(80): run.log(f'only-here-{i}')\nrun.result('done')")
        self.start(panel)
        self.wait(panel)
        data = panel.completed_display
        self.assertEqual(data.lines[-1], "only-here-79")
        self.assertEqual(len(data.lines), 8)
        self.assertEqual(data.table, (("A", "B"), (("x", "y"),)))
        self.assertEqual(panel.output, "done")
        self.assertNotIn("only-here", panel.receipt)
        roles = {n.props.get("role") for n in panel.view()["main"]}
        self.assertTrue({"mint.trend", "mint.table", "mint.log"} <= roles)
        panel.on_action(panel.action("action-0"))
        self.assertIsNone(panel.completed_display)
        panel = self.panel("run.log('sensitive')\nrun.table(['A'], [['x','y']])")
        self.start(panel)
        self.wait(panel)
        self.assertIsNone(panel.completed_display)
        self.assertNotIn("sensitive", str(panel.view()))

    def test_abandoned_request_cannot_control_a_new_process(self):
        panel = open_tool(HERE / "interactive.json")
        old = self.start(panel)
        token = self.wait(panel, True)
        cancel = panel.action("cancel")
        panel.on_action(cancel)
        self.assertTrue(old._done.wait(3))
        self.assertTrue(panel.receipt.endswith(".cancel.0"))
        self.start(panel)
        current = self.wait(panel, True)
        panel.on_action(cancel)
        panel.on_action("yes-" + token)
        self.assertEqual(panel.process.snapshot().prompt[0], current)
        panel.on_action("no-" + current)
        self.wait(panel)
        self.assertEqual(panel.output, "Mean 2.0")

    def test_timeout_is_independent_of_surface_refresh(self):
        for body in ("run.ask('Continue?')", "import time; time.sleep(30)"):
            with self.subTest(body=body), patch.object(rpc, "TIMEOUT", 0.7):
                panel = self.panel(body)
                child = self.start(panel)
                self.assertTrue(child._done.wait(4))
                panel.poll()
                self.assertTrue(panel.receipt.endswith(".timeout.0"))
                self.assertIsNone(panel.frame)

    def test_no_handshake_times_out_without_rendering(self):
        with patch.object(rpc, "HELLO_TIMEOUT", 0.5):
            child = rpc.Invocation(
                [sys.executable, "-I", "-S", "-c", "import time; time.sleep(10)"],
                self.directory, "demo", bytes(32))
            self.addCleanup(child.revoke)
            self.assertTrue(child._done.wait(4))
            self.assertEqual(child.snapshot().stopped, "Timed out")

    @unittest.skipUnless(os.name == "nt", "Windows job lifetime")
    def test_abrupt_viewer_exit_reaps_the_script(self):
        self.panel("""
import time
open("started", "w").close()
time.sleep(1.2)
open("still-running", "w").close()
""")
        parent = """
import os, sys, time
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from mint_tool import open_tool
panel = open_tool(Path(sys.argv[2]))
panel.on_action(panel.action("run"))
deadline = time.monotonic() + 5
while not Path("started").is_file():
    if time.monotonic() > deadline:
        os._exit(1)
    time.sleep(0.01)
os._exit(0)
"""
        subprocess.run([sys.executable, "-I", "-B", "-c", parent, str(HERE), str(self.path)],
                       cwd=self.directory, check=True, timeout=10)
        time.sleep(1.4)
        self.assertFalse((self.directory / "still-running").exists())

    def test_bad_or_over_budget_messages_never_become_output(self):
        for body in (
                "import os; os.write(1,b'PRIVATE_RAW\\n')",
                "import os; os.write(1,b'x'*200000)",
                "run.result('first'); run.result('second')",
                "run.result('bad\\x1b')",
                "for i in range(130): run.progress(42)",
                "pass"):
            with self.subTest(body=body):
                panel = self.panel(body)
                self.start(panel)
                self.wait(panel)
                self.assertEqual(panel.status, "Protocol error")
                self.assertTrue(panel.receipt.endswith(".p.protocol.0"))
                self.assertFalse(panel.output)
                self.assertNotIn("PRIVATE_RAW", str(panel.view()))

    def test_question_budget_and_exit_status(self):
        panel = self.panel("for i in range(5): run.ask('Question?')")
        self.start(panel)
        for _ in range(4):
            panel.on_action("no-" + self.wait(panel, True))
        self.wait(panel)
        self.assertEqual(panel.status, "Protocol error")
        panel = self.panel("run.result('discard'); raise SystemExit(11)")
        self.start(panel)
        self.wait(panel)
        self.assertTrue(panel.receipt.endswith(".exit.11"))
        self.assertEqual(panel.output, "")

    def test_partial_and_coalesced_wire_frames(self):
        packet = frame(2, "run.progress", percent=45) + frame(3, "run.result", text="ok")
        panel = self.panel(f"""
import os, sys
data = {packet!r}
os.write(1, data[:13])
os.write(1, data[13:])
run._reader.readline()
run._reader.readline()
""")
        self.start(panel)
        self.wait(panel)
        self.assertEqual(panel.output, "ok")

    @unittest.skipUnless(os.name == "nt", "Windows job ownership")
    def test_unassignable_job_never_admits_user_code(self):
        panel = self.panel("open('unexpected','w').close()")
        with patch("mint_job._windows_job", side_effect=OSError("synthetic")):
            panel.on_action(panel.action("run"))
        self.assertTrue(panel.receipt.endswith(".denied.0"))
        self.assertFalse((self.directory / "unexpected").exists())

    def test_cancel_reaps_a_descendant_holding_the_pipes(self):
        panel = self.panel("""
import subprocess, sys
subprocess.Popen([sys.executable,"-I","-S","-c",
    "import time; open('ready','w').close(); time.sleep(1.5); open('leftover','w').close()"],
    stdout=sys.__stdout__, stderr=sys.__stderr__)
run.ask("Continue?")
""")
        child = self.start(panel)
        self.wait(panel, True)
        deadline = time.monotonic() + 4
        while not (self.directory / "ready").exists():
            self.assertLess(time.monotonic(), deadline)
            time.sleep(.01)
        panel.finish("Cancelled")
        self.assertTrue(child._done.wait(3))
        time.sleep(1.7)
        self.assertFalse((self.directory / "leftover").exists())


if __name__ == "__main__":
    unittest.main()
