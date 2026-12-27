"""Offline tests. TCP on loopback only. No serial enumeration or hardware access."""

from concurrent.futures import ThreadPoolExecutor
from dataclasses import FrozenInstanceError
from queue import Empty, Queue
import socket
from threading import Event
import time
import unittest

from mint_streams import Lease, Stream


class FakePort:
    is_open = True
    timeout = 0.02
    write_timeout = 1
    xonxoff = False
    short = False

    def __init__(self):
        self.inbound = Queue()
        self.written = []
        self.started = Event()
        self.resume = Event()

    def read(self, size):
        try:
            return self.inbound.get(timeout=self.timeout)
        except Empty:
            return b""

    def write(self, data):
        self.started.set()
        if not self.resume.wait(self.write_timeout):
            raise TimeoutError
        self.written.append(data)
        return len(data) - int(self.short)

    def close(self):
        self.is_open = False


class StreamTests(unittest.TestCase):
    def read_bytes(self, subscription, start, count):
        data = bytearray()
        while len(data) < count:
            record = subscription.read(timeout=2)
            self.assertEqual(record.kind, "data")
            self.assertEqual(record.start, start + len(data))
            self.assertEqual(record.stop - record.start, len(record.data))
            data.extend(record.data)
        self.assertEqual(len(data), count)
        return bytes(data)

    def test_five_subscribers_and_tcp_eof(self):
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(2)
            with Stream.tcp(*listener.getsockname(), capacity=48) as stream:
                peer, _ = listener.accept()
                with peer:
                    peer.settimeout(2)
                    slow = stream.subscribe()
                    fast = [stream.subscribe() for _ in range(4)]
                    # Include binary data, a split UTF-8 sequence and a terminal query.
                    payload = (b"\x00\xff\x1b[6n" + "你好".encode()) * 32
                    for offset in range(0, len(payload), 8):
                        data = payload[offset:offset + 8]
                        peer.sendall(data)
                        for sub in fast:
                            self.assertEqual(self.read_bytes(sub, offset, len(data)), data)
                    lost = slow.read()
                    self.assertEqual((lost.kind, lost.start, lost.stop), ("gap", 0, len(payload) - 48))
                    self.assertEqual(self.read_bytes(slow, lost.stop, 48), payload[-48:])
                    replay = stream.subscribe(len(payload) - 5)
                    self.assertEqual(self.read_bytes(replay, len(payload) - 5, 5), payload[-5:])
                    self.assertEqual(stream.snapshot().gaps, 1)
                    with self.assertRaises(TimeoutError):
                        slow.read(timeout=0)

                    initial = stream.claim()
                    with self.assertRaises(PermissionError):
                        stream.claim()
                    fresh = stream.claim(takeover=True)
                    for stale in (None, initial, Lease(fresh.epoch, fresh.expires)):
                        with self.assertRaises(PermissionError):
                            stream.send(stale, b"forbidden")
                    secret = b"private-test-string"
                    self.assertEqual(stream.send(fresh, secret).kind, "sent")
                    peer.shutdown(socket.SHUT_WR)
                    for sub in [*fast, slow, replay]:
                        end = sub.read(timeout=2)
                        self.assertEqual((end.kind, end.reason, end.start), ("end", "eof", len(payload)))
                        with self.assertRaises(StopIteration):
                            sub.read()
                    with peer.makefile("rb") as reply:
                        self.assertEqual(reply.read(), secret)
                    self.assertEqual(stream.snapshot().subscriptions, 0)
                    self.assertFalse(stream.snapshot().writer_active)
                    self.assertTrue(all(not r.data for r in stream.log()))
                    self.assertNotIn(secret.decode(), repr(stream.snapshot()) + repr(stream.log()))
                    with self.assertRaises(FrozenInstanceError):
                        stream.snapshot().sent = 12
                    with self.assertRaises(RuntimeError):
                        stream.claim()

    def test_serial_handoff_waits_for_current_frame(self):
        port = FakePort()
        with Stream.serial(port) as stream, ThreadPoolExecutor(max_workers=2) as pool:
            initial = stream.claim()
            watch = stream.subscribe()
            write = pool.submit(stream.send, initial, b"one")
            self.assertTrue(port.started.wait(1))
            takeover = pool.submit(stream.claim, takeover=True)
            deadline = time.monotonic() + 0.75
            try:
                while stream.snapshot().writer_active and time.monotonic() < deadline:
                    time.sleep(0.002)
                with self.assertRaises(PermissionError):
                    stream.send(initial, b"stale")
                self.assertFalse(takeover.done())
                port.inbound.put(b"rx")
                self.assertEqual(watch.read().data, b"rx")
            finally:
                port.resume.set()
            self.assertEqual(write.result(2).kind, "sent")
            owner = takeover.result(2)
            stream.send(owner, b"two")
            self.assertEqual(port.written, [b"one", b"two"])
            stream.release(owner)
            with self.assertRaises(PermissionError):
                stream.send(owner, b"stale")
        self.assertFalse(port.is_open)
        self.assertEqual(watch.read().reason, "closed")
        stream.close()

    def test_expiry_partial_write_and_shutdown(self):
        port = FakePort()
        port.short = True
        port.resume.set()
        with Stream.serial(port) as stream:
            sub = stream.subscribe()
            expired = stream.claim(seconds=0.005)
            time.sleep(0.02)
            with self.assertRaises(PermissionError):
                stream.send(expired, b"too late")
            with self.assertRaises(OSError):
                stream.send(stream.claim(), b"only once")
            self.assertEqual(sub.read().reason, "write_error")
            self.assertEqual(port.written, [b"only once"])
            self.assertEqual(stream.snapshot().sent, 0)
            self.assertIn("unknown", [r.kind for r in stream.log()])
        self.assertFalse(port.is_open)

    def test_replay_and_limits(self):
        port = FakePort()
        with Stream.serial(port, capacity=4) as stream:
            subs = [stream.subscribe() for _ in range(32)]
            with self.assertRaises(RuntimeError):
                stream.subscribe()
            for sub in subs:
                sub.close()
            with self.assertRaises(StopIteration):
                subs[0].read()
            replay = stream.subscribe()
            port.inbound.put(b"abcdef")
            self.assertEqual(replay.read().stop, 2)
            self.assertEqual(replay.read().data, b"cdef")
            for _ in range(150):
                stream.release(stream.claim())
            self.assertEqual(len(stream.log()), 256)
            with self.assertRaises(ValueError):
                stream.send(stream.claim(), b"x" * 65537)


if __name__ == "__main__":
    unittest.main()
