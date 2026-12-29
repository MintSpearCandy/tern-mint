"""Offline native field, confirmation and Windows loopback tests."""
import io
import os
import socket
import sys
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
from mint_device import DISPLAY_BYTES, Panel, capture, request, tern_sdk


def action(name):
    return tern_sdk.wire.decode_event({"ev": "action", "act": name, "sf": "tcp"})


class DeviceTests(unittest.TestCase):
    def test_validate_endpoint_and_payload(self):
        self.assertEqual(request("serial", "com8", "115200").target, "COM8")
        self.assertEqual(request("tcp", "::1", "080").endpoint, "[::1]:80")
        self.assertEqual(request("tcp", "::1", "80", "00 FF 0d", True).payload, b"\x00\xff\r")
        self.assertEqual(request("tcp", "::1", "80", "中文").payload, "中文".encode())
        for params in (
            ("serial", "COM0", "50"), ("serial", "COM10000", "50"), ("serial", "COM1", "49"),
            ("serial", "COM1", "4000001"), ("serial", "COM1 -Send", "115200"),
            ("tcp", "localhost", "80"), ("tcp", "::1%zone", "80"), ("tcp", "127.0.0.1", "65536"),
            ("tcp", "::1", "0"), ("tcp", "::1", "+80"), ("tcp", "::1", "80", "01 2", True),
            ("tcp", "::1", "80", "双" * 342), ("tcp", "::1", "80", "AA" * 1025, True),
            ("tcp", "::1", "80", " " * 3073, True),
        ):
            with self.subTest(params=params), self.assertRaises(ValueError):
                request(*params)

    def test_serial_profile_carries_frame_and_handshake_into_the_approved_request(self):
        panel = Panel("serial", "7E2", "rtscts")
        panel.values.update(target="COM9", data="hello")
        panel.dispatch(action("preview"))
        self.assertEqual(panel.preview.endpoint, "COM9 · 115200 baud · 7E2 · RTS/CTS")
        for frame, flow in (("7E0", ""), ("8Q1", ""), ("X", "rtscts"), ("8N1", "other")):
            with self.assertRaises(ValueError):
                request("serial", "COM1", "115200", frame=frame, flow=flow)
        with self.assertRaises(ValueError):
            request("tcp", "127.0.0.1", "80", frame="7E2")

    def test_focus_keys_native_selection_and_length(self):
        panel = Panel("tcp")
        self.assertIn(panel.focus, tern_sdk.View.build(panel.view()).nodes())
        panel.dispatch(tern_sdk.Key("tab"))
        self.assertEqual(panel.focus, "main.number")
        with self.assertRaises(ValueError):
            panel.dispatch(action("receive"))
        panel.dispatch(tern_sdk.Key("paste", "7000"))
        panel.dispatch(tern_sdk.wire.decode_event({"ev": "action", "act": "clear", "id": "main.number"}))
        self.assertEqual(panel.values["number"], "")
        panel.dispatch(tern_sdk.wire.decode_event({"ev": "focus", "id": "main.data"}))
        for key in (tern_sdk.Key("q", "q"), tern_sdk.Key("paste", "😀ab"), tern_sdk.Key("left"),
                    tern_sdk.Key("delete"), tern_sdk.Key("backspace")):
            panel.dispatch(key)
        self.assertEqual(panel.values["data"], "q😀")
        edit = {"ev": "edit", "id": panel.focus, "from": 1, "to": 3, "text": "中", "cursor": 2, "len": 3}
        panel.dispatch(tern_sdk.wire.decode_event(edit))
        panel.dispatch(tern_sdk.wire.decode_event({**edit, "text": "stale"}))
        self.assertEqual(panel.values["data"], "q中")
        with self.assertRaises(ValueError):
            panel.dispatch(tern_sdk.Key("paste", "a" * 3071))
        self.assertEqual(panel.values["data"], "q中")

    def test_serial_preview_is_inert_until_confirmed(self):
        panel = Panel("serial")
        panel.values.update(target="COM8", data="41 0D")
        with patch.object(panel, "start") as start:
            for key in ("confirm", "hex", "preview", "preview", "receive"):
                panel.dispatch(action(key))
            self.assertIsNone(panel.focus)
            self.assertEqual(panel.preview.payload, b"A\r")
            panel.dispatch(tern_sdk.Key("escape"))
            panel.dispatch(action("confirm"))
            start.assert_not_called()
            panel.dispatch(action("preview"))
            panel.dispatch(action("confirm"))
            panel.dispatch(action("confirm"))
            start.assert_called_once_with(request("serial", "COM8", "115200", "41 0D", True))

    def test_capture_uses_hex_column_and_reports_total(self):
        line = b"2026 RX 2 HEX 00 FF ASCII ..\r\n"
        reply, count = capture(io.BytesIO(line * (DISPLAY_BYTES // 2 + 1)), 0)
        self.assertEqual(reply, b"\x00\xff" * (DISPLAY_BYTES // 2))
        self.assertEqual(count, DISPLAY_BYTES + 2)
        with self.assertRaisesRegex(ValueError, "rejected"):
            capture(io.BytesIO(b"rejected\r\n"), 1)


@unittest.skipUnless(os.name == "nt", "Uses Windows PowerShell 5.1")
class LoopbackTests(unittest.TestCase):
    def setUp(self):
        self.panel = Panel("tcp")
        self.addCleanup(self.panel.finish, "stop")
        self.listener = socket.socket()
        self.addCleanup(self.listener.close)
        self.listener.bind(("127.0.0.1", 0))
        self.listener.listen()
        self.listener.settimeout(10)
        self.panel.values["number"] = str(self.listener.getsockname()[1])

    def accept(self):
        peer, _ = self.listener.accept()
        self.addCleanup(peer.close)
        peer.settimeout(5)
        return peer

    def complete(self):
        self.panel.process.wait(timeout=10)
        self.assertTrue(self.panel.poll())
        self.assertIsNone(self.panel.process)

    def test_send_literal_utf8_and_read_binary(self):
        content = "中文 -Send & ' $()"
        self.panel.values["data"] = content
        self.panel.dispatch(action("preview"))
        self.panel.dispatch(action("confirm"))
        peer = self.accept()
        expected = content.encode()
        data = b""
        while len(data) < len(expected):
            chunk = peer.recv(1024)
            self.assertTrue(chunk)
            data += chunk
        self.assertEqual(data, expected)
        peer.sendall(b"\x00\xff ASCII \x1b\n")
        peer.shutdown(socket.SHUT_WR)
        self.complete()
        self.assertEqual(self.panel.reply, b"\x00\xff ASCII \x1b\n")
        self.panel.dispatch(action("hex"))
        tree = tern_sdk.View.build(self.panel.view())
        self.assertEqual(tree.nodes()["main.reply"].props["text"], self.panel.reply.hex(" ").upper())

    def test_receive_never_sends_draft_or_inherited_payload(self):
        self.panel.values["data"] = "FF"
        with patch.dict(os.environ, MINT_DEVICE_HEX="DEAD"):
            self.panel.dispatch(action("receive"))
        peer = self.accept()
        peer.sendall("回环".encode())
        peer.shutdown(socket.SHUT_WR)
        self.assertEqual(peer.recv(100), b"")
        self.complete()
        self.assertEqual(self.panel.reply, "回环".encode())

    def test_hex_send_no_implicit_terminator(self):
        self.panel.values["data"] = "ff00 0A"
        self.panel.dispatch(action("hex"))
        self.panel.dispatch(action("preview"))
        self.panel.dispatch(action("confirm"))
        peer = self.accept()
        with peer.makefile("rb") as incoming:
            self.assertEqual(incoming.read(3), b"\xff\x00\x0a")
            peer.shutdown(socket.SHUT_WR)
            self.assertEqual(incoming.read(), b"")
        self.complete()

    def test_connection_refusal_surfaces_and_releases_child(self):
        # Keep the destination reserved but never listen. Closing an ephemeral
        # listener lets a concurrent process reuse the address before connect.
        with socket.socket() as refused:
            refused.setsockopt(socket.SOL_SOCKET, socket.SO_EXCLUSIVEADDRUSE, 1)
            refused.bind(("127.0.0.1", 0))
            self.panel.values["number"] = str(refused.getsockname()[1])
            self.panel.dispatch(action("receive"))
            child = self.panel.process
            # Exercise the real panel deadline, including a cold PowerShell
            # startup. A timed-out operation or successful read must fail.
            watchdog = self.panel.deadline + 1
            with self.assertRaises(ValueError) as failed:
                while not self.panel.poll():
                    self.assertLess(time.monotonic(), watchdog, "panel deadline was not enforced")
                    time.sleep(0.025)
        self.assertIsNotNone(child.poll())
        self.assertNotEqual(child.returncode, 0)
        self.assertTrue(str(failed.exception))
        self.assertIsNone(self.panel.process)
        self.assertTrue(self.panel.sink.closed)

    def test_stop_reaps_active_connection(self):
        self.panel.dispatch(action("receive"))
        child = self.panel.process
        self.accept()
        self.panel.dispatch(action("stop"))
        self.assertIsNotNone(child.poll())
        self.assertIsNone(self.panel.process)
        self.assertTrue(self.panel.sink.closed)


if __name__ == "__main__":
    unittest.main()
