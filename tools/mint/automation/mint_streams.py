"""One byte source, independent bounded subscriptions and one cooperative writer."""

from collections import deque
from dataclasses import dataclass, field
from ipaddress import ip_address
from math import isfinite
from socket import create_connection
from threading import Condition, Thread
from time import monotonic, monotonic_ns
from uuid import uuid4


@dataclass(frozen=True, slots=True)
class Record:
    generation: str
    kind: str
    start: int
    stop: int
    time_ns: int
    data: bytes = field(default=b"", repr=False)
    reason: str = ""


@dataclass(frozen=True, slots=True)
class Snapshot:
    generation: str
    retained_from: int
    received: int
    sent: int
    subscriptions: int
    gaps: int
    writer_epoch: int
    writer_active: bool
    writing: bool
    state: str


@dataclass(frozen=True, slots=True, eq=False)
class Lease:
    epoch: int
    expires: float


class Subscription:
    """A cursor, not an input capability. Treat raw records as sensitive."""

    def __init__(self, source, cursor):
        self._source = source
        self._cursor = cursor
        self._closed = False

    def close(self):
        with self._source._changed:
            if not self._closed:
                self._closed = True
                self._source._subscribers -= 1
                self._source._changed.notify_all()

    def read(self, timeout=1.0):
        """Return data, gap or one final end record. A timeout consumes nothing."""
        if not 0 <= timeout <= 60:
            raise ValueError("timeout must be 0-60 seconds")
        source = self._source
        with source._changed:
            ready = source._changed.wait_for(
                lambda: self._closed or self._cursor < source._received or source._ended, timeout
            )
            if not ready:
                raise TimeoutError("No record available")
            if self._closed:
                raise StopIteration
            start = self._cursor
            if start < source._floor():
                self._cursor = source._floor()
                source._gaps += 1
                return source._audit("gap", start, self._cursor, "evicted")
            for chunk in source._ring:
                if chunk.stop > start:
                    self._cursor = chunk.stop
                    if chunk.start == start:
                        return chunk
                    return Record(source.generation, "data", start, chunk.stop, chunk.time_ns,
                                  chunk.data[start - chunk.start:])
            self.close()
            return Record(source.generation, "end", start, start, source._ended, reason=source._reason)


class _Tcp:
    def __init__(self, address, port):
        self.socket = create_connection((str(ip_address(address)), port), timeout=2)
        self.socket.settimeout(0.5)

    def read(self):
        try:
            return self.socket.recv(4096)
        except TimeoutError:
            return None

    def write(self, data):
        self.socket.sendall(data)

    def close(self):
        self.socket.close()


class _Serial:
    def __init__(self, port):
        if not port.is_open or port.xonxoff or not all(
            isinstance(t, (int, float)) and 0 < t <= 1 for t in (port.timeout, port.write_timeout)
        ):
            raise ValueError("Expected an open, binary serial port with finite timeouts and XON/XOFF off")
        self.port = port

    def read(self):
        # An empty serial read is a timeout. On TCP it would mean EOF.
        return self.port.read(4096) or None

    def write(self, data):
        if self.port.write(data) != len(data):
            raise OSError("Partial serial write")

    def close(self):
        self.port.close()


class Stream:
    """Own one transport. Use tcp() or serial() inside a with statement."""

    @classmethod
    def tcp(cls, address, port, *, capacity=65536):
        return cls(capacity, _Tcp, address, port)

    @classmethod
    def serial(cls, port, *, capacity=65536):
        """Take ownership of an open pySerial-compatible port with bounded I/O."""
        return cls(capacity, _Serial, port)

    def __init__(self, capacity, factory, *args):
        if type(capacity) is not int or not 1 <= capacity <= 1048576:
            raise ValueError("capacity must be 1 byte to 1 MiB")
        self.generation = uuid4().hex
        self._capacity = capacity
        self._ring = deque(maxlen=1024)
        self._log = deque(maxlen=256)
        self._received = self._sent = self._subscribers = self._gaps = self._epoch = 0
        self._changed = Condition()
        self._owner = None
        self._writing = self._handoff = False
        self._reason = ""
        self._ended = 0
        self._reader = Thread(target=self._pump, name="mint-stream-reader", daemon=True)
        self._transport = factory(*args)
        try:
            self._reader.start()
        except BaseException:
            self._transport.close()
            raise

    def _floor(self):
        return self._ring[0].start if self._ring else self._received

    def _audit(self, kind, start=0, stop=0, reason=""):
        entry = Record(self.generation, kind, start, stop, monotonic_ns(), reason=reason)
        self._log.append(entry)
        return entry

    def _append(self, data):
        now = monotonic_ns()
        start = self._received
        self._received += len(data)
        self._ring.append(Record(self.generation, "data", start, self._received, now, data))
        floor = self._received - self._capacity
        while self._ring[0].stop <= floor:
            self._ring.popleft()
        head = self._ring[0]
        if head.start < floor:
            self._ring[0] = Record(self.generation, "data", floor, head.stop, head.time_ns,
                                   head.data[floor - head.start:])
        self._audit("received", start, self._received)
        self._changed.notify_all()

    def _finish(self, reason):
        self._reason = self._reason or reason
        self._owner = None
        self._changed.notify_all()

    def _pump(self):
        reason = "read_error"
        try:
            while True:
                with self._changed:
                    if self._reason:
                        break
                data = self._transport.read()
                if data is None:
                    continue
                if not data:
                    reason = "eof"
                    break
                with self._changed:
                    self._append(bytes(data))
        except Exception:
            # Transport errors can include endpoint names. Keep the audit metadata-only.
            reason = "read_error"
        finally:
            with self._changed:
                self._finish(reason)
                self._changed.wait_for(lambda: not self._writing)
            try:
                self._transport.close()
            except Exception:
                with self._changed:
                    self._reason = "close_error"
            with self._changed:
                self._ended = self._audit("end", self._received, self._received, self._reason).time_ns
                self._changed.notify_all()

    def subscribe(self, start=None):
        """Omit start to subscribe at the current high-water mark."""
        with self._changed:
            if self._subscribers >= 32:
                raise RuntimeError("Subscription limit reached")
            if start is None:
                start = self._received
            if type(start) is not int or not 0 <= start <= self._received:
                raise ValueError("Invalid receive offset")
            self._subscribers += 1
            return Subscription(self, start)

    def snapshot(self):
        with self._changed:
            active = self._owner is not None and self._owner.expires > monotonic()
            return Snapshot(self.generation, self._floor(), self._received, self._sent,
                            self._subscribers, self._gaps, self._epoch, active, self._writing,
                            self._reason or "open")

    def log(self):
        with self._changed:
            return tuple(self._log)

    def claim(self, *, seconds=30, takeover=False):
        if not isfinite(seconds) or not 0 < seconds <= 300 or type(takeover) is not bool:
            raise ValueError("Invalid lease duration or takeover flag")
        with self._changed:
            if self._reason or self._handoff:
                raise RuntimeError("Stream closed or handoff pending")
            if not takeover and (self._writing or self.snapshot().writer_active):
                raise PermissionError("Writer busy")
            self._owner = None
            self._handoff = True
            try:
                if not self._changed.wait_for(lambda: not self._writing, timeout=2):
                    raise TimeoutError("An earlier frame is still in flight")
                if self._reason:
                    raise RuntimeError("Stream closed")
                self._epoch += 1
                self._owner = Lease(self._epoch, monotonic() + seconds)
                self._audit("takeover" if takeover else "claim")
                return self._owner
            finally:
                self._handoff = False

    def _check(self, lease):
        if lease is None or self._owner is not lease or lease.expires <= monotonic():
            raise PermissionError("Lease missing, expired or revoked")

    def release(self, lease):
        with self._changed:
            self._check(lease)
            self._owner = None
            self._audit("release")

    def send(self, lease, data):
        if type(data) is not bytes or not 1 <= len(data) <= 65536:
            raise ValueError("A frame must contain 1-65536 bytes")
        with self._changed:
            self._check(lease)
            if self._writing:
                raise RuntimeError("Write in progress")
            self._writing = True
            self._audit("attempt", self._sent, self._sent + len(data))
        try:
            self._transport.write(data)
        except BaseException:
            with self._changed:
                self._audit("unknown", self._sent, self._sent + len(data))
                self._finish("write_error")
            raise
        else:
            with self._changed:
                start = self._sent
                self._sent += len(data)
                return self._audit("sent", start, self._sent)
        finally:
            with self._changed:
                self._writing = False
                self._changed.notify_all()

    def close(self):
        with self._changed:
            self._finish("closed")
        self._reader.join(3)
        if self._reader.is_alive():
            raise TimeoutError("Transport is still closing")

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
