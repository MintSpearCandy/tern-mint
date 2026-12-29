"""Only synthetic Windows jobs and local pipes owned by this test."""

import os
import subprocess
import sys
import time
import unittest
from contextlib import ExitStack
from unittest.mock import patch

import mint_report as report
from mint_tool import HERE, open_tool


class Schema(unittest.TestCase):
    def test_pairing_input_never_selects_a_path(self):
        self.assertEqual(report._pid(report._code()), os.getpid())
        for bad in ("", "1234", "0001-ABCD-EFGH-JKMN", "4294967296-ABCD-EFGH-JKMN",
                    "1234-ABCD-EFGH-JKMN\n", r"\\localhost\pipe\name", "9-ABCD-EFGH-0123"):
            with self.assertRaises(report.ReportError):
                report._pid(bad)

    def test_numeric_payload_only(self):
        for raw in (b"", b"[]", b'{"a":NaN}', b'{"a":1.0}', b'{"hello":1,"hello":1}', b'{"a":2}' + b" " * 250,
                    b'{"test":"\xff"}', b'{}{}'):
            with self.assertRaises(report.ReportError):
                report._decode(raw)
        counts = dict(passed=1, failed=0, skipped=2)
        for wrong in (True, -1, 1000000, 0.1, "mint-action:{}", None, [], {}, float("nan")):
            with self.assertRaises(report.ReportError):
                report._counts(dict(counts, failed=wrong))
            with self.assertRaises(report.ReportError):
                report._percent(wrong)
        for key in ("command", "path", "question", "suggestion", "message"):
            with self.assertRaises(report.ReportError):
                report._counts(dict(counts, **{key: "PRIVATE"}))
        for version in (True, 2, "1", 1.0):
            with self.assertRaises(report.ReportError):
                report._ready(dict(ready="a" * 24, version=version))


@unittest.skipUnless(os.name == "nt", "Windows named pipes")
class Pairing(unittest.TestCase):
    def wait(self, condition):
        end = time.monotonic() + 6
        while time.monotonic() < end:
            self.panel.poll()
            if condition():
                return
            time.sleep(.01)
        self.fail("Expected report state was not reached")

    def receive(self):
        p = self.panel = open_tool(HERE / "report.json")
        self.assertIsNone(p.process)
        p.on_action(p.action("run"))
        self.addCleanup(p.finish, "Cancelled")
        self.wait(lambda: p.frame and p.frame.display.table)
        self.code = p.frame.display.table[1][0][0]
        self.assertEqual(report._pid(self.code), p.process._job.child.pid)

    def client(self, script=None):
        cmd = [sys.executable, "-I", "-B", "-X", "utf8"]
        if script is None:
            cmd += ["mint_report.py", "--demo"]
        else:
            cmd += ["-c", "import sys;sys.path.insert(0,'.');import mint_report as r\n" + script]
        child = subprocess.Popen(cmd, cwd=HERE, stdin=subprocess.PIPE,
                                 stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                 text=True, creationflags=subprocess.CREATE_NO_WINDOW)

        def cleanup():
            if child.poll() is None:
                child.kill()  # Only this test's own client, never the SDK.
            child.communicate(timeout=5)

        self.addCleanup(cleanup)
        child.stdin.write(self.code + "\n")
        child.stdin.flush()
        return child

    def decide(self, child, yes):
        self.wait(lambda: self.panel.frame and self.panel.frame.prompt)
        token, prompt = self.panel.frame.prompt
        self.assertIn(f"PID {child.pid} ", prompt)
        self.assertIn(self.code[-4:], prompt)
        self.assertIsNone(child.poll())
        self.assertIsNone(self.panel.frame.progress)
        self.panel.on_action(("yes-" if yes else "no-") + token)

    def test_demo_asks_for_system_pid_and_cannot_be_reused(self):
        self.receive()
        child = self.client()
        self.decide(child, True)
        self.wait(lambda: not self.panel.process)
        out, err = child.communicate(timeout=5)
        self.assertEqual((child.returncode, err), (0, ""))
        self.assertNotIn(self.code, out)
        self.assertEqual(self.panel.output, "Passed 7 · Failed 1 · Skipped 2")
        self.assertNotIn(self.code, str(self.panel.view()))
        self.assertTrue(self.panel.receipt.endswith(".p.exit.0"))

    def test_second_client_and_decline(self):
        self.receive()
        first = self.client()
        self.wait(lambda: self.panel.frame and self.panel.frame.prompt)
        second = self.client()
        second.communicate(timeout=4)
        self.assertNotEqual(second.returncode, 0)
        self.decide(first, False)
        self.wait(lambda: not self.panel.process)
        first.communicate(timeout=4)
        self.assertNotEqual(first.returncode, 0)
        self.assertEqual(self.panel.output, "Report declined.")

    def test_cancel_revokes_but_external_test_keeps_its_stdio_and_lifetime(self):
        self.receive()
        child = self.client("""
with r.attach(input()) as link:
    link.progress(31)
    print("original stdout", flush=True)
    assert input() == 'continue'
    try:
        link.summary(passed=1, failed=0)
    except r.ReportError:
        print("still alive", file=sys.stderr)
    else:
        raise AssertionError
""")
        self.decide(child, True)
        self.wait(lambda: self.panel.frame and self.panel.frame.progress == 31)
        job = self.panel.process
        self.panel.on_action(self.panel.action("cancel"))
        self.assertTrue(job._done.wait(4))
        self.assertTrue(self.panel.receipt.endswith(".p.cancel.0"))
        self.assertIsNone(child.poll())
        out, err = child.communicate("continue\n", timeout=4)
        self.assertEqual((child.returncode, out.strip(), err.strip()), (0, "original stdout", "still alive"))

    def test_client_abandons_before_result(self):
        self.receive()
        child = self.client("""
with r.attach(input()) as link:
    link.progress(1)
""")
        self.decide(child, True)
        self.wait(lambda: not self.panel.process)
        self.assertIn("No report received", self.panel.output)

    def test_progress_budget_and_final_message(self):
        self.receive()
        child = self.client("""
with r.attach(input()) as link:
    for i in range(32):
        link.progress(i)
    try:
        link.progress(33)
    except r.ReportError:
        pass
    else:
        raise AssertionError
    link.summary(passed=9, failed=0)
    try:
        link.summary(passed=10, failed=0)
    except r.ReportError:
        pass
    else:
        raise AssertionError
""")
        self.decide(child, True)
        self.wait(lambda: not self.panel.process)
        child.communicate(timeout=5)
        self.assertEqual(child.returncode, 0)
        self.assertEqual(self.panel.output, "Passed 9 · Failed 0 · Skipped 0")

    def test_preapproval_disconnect_cannot_admit_a_late_reply(self):
        self.receive()
        child = self.client()
        self.wait(lambda: self.panel.frame and self.panel.frame.prompt)
        token, _ = self.panel.frame.prompt
        child.kill()
        child.communicate(timeout=4)
        self.panel.on_action("yes-" + token)
        self.wait(lambda: not self.panel.process)
        self.assertIn("No report received", self.panel.output)

    def test_untrusted_client_cannot_send_commands_or_replay_a_ticket(self):
        for send in (
            "wire.send(dict(ticket=t, passed=1, failed=0, skipped=0, command='mint-action:PRIVATE'))",
            "link.progress(7); wire.send(dict(ticket=t, passed=1, failed=0, skipped=0))",
        ):
            with self.subTest(kind=send[:4]):
                self.receive()
                child = self.client("""
with r.attach(input()) as link:
    wire, t = link._wire, link._ticket
    """ + send + """
    try:
        wire.read()
    except (r.ReportError, OSError):
        pass
    else:
        raise AssertionError
""")
                self.decide(child, True)
                self.wait(lambda: not self.panel.process)
                child.communicate(timeout=4)
                self.assertEqual(child.returncode, 0)
                self.assertIn("No report received", self.panel.output)
                self.assertNotIn("PRIVATE", str(self.panel.view()))

    def test_final_receipt_follows_result_and_failed_receipt_never_replaces_it(self):
        order = []
        def send(obj):
            if obj == {"done": True}:
                order.append("receipt")
                raise BrokenPipeError
            wire.ticket = obj["ready"]

        from unittest.mock import Mock
        wire = Mock(ticket=None)
        wire.send.side_effect = send
        wire.read.side_effect = lambda: ({"hello": 1} if wire.ticket is None else
                                         {"ticket": wire.ticket, "passed": 3, "failed": 0, "skipped": 1})

        host = Mock(ui_language="en")
        host.result.side_effect = lambda text: order.append(text)
        with patch.object(report, "_listen"), patch.object(report, "_alive"), \
                patch.object(report, "_accept", return_value=(100, wire)):
            report._receive(host)
        self.assertEqual(order, ["Passed 3 · Failed 0 · Skipped 1", "receipt"])
        self.assertEqual(host.result.call_count, 1)

    def test_gui_language_reaches_the_receiver_without_changing_the_wire(self):
        from mint_text import language
        for tag, label, result in (("zh-Hans", "配对码", "通过 7 · 失败 1 · 跳过 2"),
                                   ("zh-Hant", "配對碼", "通過 7 · 失敗 1 · 跳過 2")):
            with self.subTest(tag=tag):
                before = language.set(tag)
                try:
                    self.receive()
                    self.assertEqual(self.panel.frame.display.table[0][0], label)
                    child = self.client()
                    self.wait(lambda: self.panel.frame and self.panel.frame.prompt)
                    token, question = self.panel.frame.prompt
                    self.assertIn(f"PID {child.pid}", question)
                    self.assertIn(self.code[-4:], question)
                    self.panel.on_action("yes-" + token)
                    self.wait(lambda: not self.panel.process)
                    out, err = child.communicate(timeout=5)
                    self.assertEqual((child.returncode, err), (0, ""))
                    self.assertNotIn(self.code, out)
                    self.assertEqual(self.panel.output, result)
                finally:
                    language.reset(before)

    def test_localized_receiver_with_early_client(self):
        # An IDE may open the existing pipe before ConnectNamedPipe is called.
        test = self
        class Localized:
            def table(self, headers, rows):
                if headers[0] in ("配对码", "配對碼"):
                    test.code = rows[0][0]
                    self.child = test.client()
                    time.sleep(.18)

            def ask(self, question):
                test.assertIn(str(self.child.pid), question)
                test.assertIn(test.code[-4:], question)
                return True

            def progress(self, n):
                test.assertEqual(n, 50)

            def result(self, text):
                self.summary = text

        for locale, expected in (("zh-Hans", "通过 7 · 失败 1 · 跳过 2"),
                                 ("zh-Hant", "通過 7 · 失敗 1 · 跳過 2")):
            host = Localized()
            host.ui_language = locale
            with patch.object(report, "_SECONDS", 3):
                report._receive(host)
            self.assertEqual(host.summary, expected)
            host.child.communicate(timeout=4)
            self.assertEqual(host.child.returncode, 0)

    def test_listener_timeout_and_first_instance(self):
        code = report._code()
        with ExitStack() as stack:
            handle = report._listen(stack, code)
            with self.assertRaises(OSError):
                report._listen(stack, code)
            with self.assertRaises((report.ReportError, OSError)):
                report._accept(stack, handle, time.monotonic() + .04)

    def test_account_mismatch_before_exchange(self):
        self.receive()
        with patch.object(report, "_account", side_effect=[("a", 1, 1, 0), ("a", 2, 1, 0)]):
            with self.assertRaises(report.ReportError), report.attach(self.code):
                self.fail("authenticated with a different logon")
        self.assertIsNone(self.panel.frame.prompt)

    def test_client_checks_pipe_owner_and_disables_impersonation(self):
        self.receive()
        original = report.win.CreateFile
        with patch.object(report.win, "CreateFile", wraps=original) as create, \
                patch.object(report, "_pipe_pid", return_value=os.getpid()):
            with self.assertRaises(report.ReportError), report.attach(self.code):
                self.fail("wrong pipe owner")
        flags = create.call_args.args[5]
        self.assertEqual(flags & 0x1f0000, 0x100000)
        self.wait(lambda: not self.panel.process)
        self.assertIn("No report received", self.panel.output)


if __name__ == "__main__":
    unittest.main()
