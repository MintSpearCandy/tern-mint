"""Bounded, data-only output for one interactive invocation."""

from dataclasses import dataclass, replace

from mint_text import tr

INTERVAL = 0.2
MAX_LOG = 8


def _text(s, limit):
    if not isinstance(s, str) or not s.strip() or len(s) > limit or not s.isprintable():
        raise ValueError
    return s


def _array(a, lo, hi):
    if not isinstance(a, list) or not lo <= len(a) <= hi:
        raise ValueError
    return a


def parse(data):
    """Accept only plain cells, finite points and single log lines. No node props."""
    if set(data) == {"columns", "rows"}:
        headers = tuple(_text(s, 24) for s in _array(data["columns"], 1, 4))
        n = len(headers)
        if len(set(headers)) != n:
            raise ValueError
        rows = tuple(tuple(_text(s, 64) for s in _array(row, n, n))
                     for row in _array(data["rows"], 1, 10))
        return "table", (headers, rows)
    if set(data) == {"label", "points"}:
        points = _array(data["points"], 2, 64)
        if not all(type(p) in (int, float) and -1e12 <= p <= 1e12 for p in points):
            raise ValueError
        return "trend", (_text(data["label"], 40), tuple(points))
    if set(data) == {"line"}:
        return "log", _text(data["line"], 160)
    raise ValueError


@dataclass(frozen=True)
class Output:
    table: tuple | None = None
    trend: tuple | None = None
    lines: tuple = ()
    total: int = 0

    def update(self, kind, value):
        if kind == "log":
            return replace(self, lines=(*self.lines, value)[-MAX_LOG:], total=self.total + 1)
        if kind == "table":
            return replace(self, table=value)
        if kind == "trend":
            return replace(self, trend=value)
        raise ValueError

    def nodes(self, ui):
        if self.trend:
            label, points = self.trend
            bounds = tr("min {low} · max {high}", low=min(points), high=max(points))
            summary = f"{label} · {points[-1]}  ({bounds})"
            yield ui.text(summary, key="trend-title", role="mint.trend-title")
            yield ui.chart("line", series=list(points), size="sm", last=False,
                           key="trend", role="mint.trend")
        if self.table:
            headers, rows = self.table
            cols = [{"id": f"c{i}", "head": s, "grow": 1} for i, s in enumerate(headers)]
            items = [{"id": f"r{i}", "cells": {c["id"]: s for c, s in zip(cols, row)}}
                     for i, row in enumerate(rows)]
            yield ui.table(cols, items, selectable=False, key="report", role="mint.table")
        if self.lines:
            offset = self.total - len(self.lines)
            label = tr("Tool log · 1 line") if self.total == 1 else tr("Tool log · {count} lines", count=self.total)
            if offset:
                label += " · " + tr("{count} earlier omitted", count=offset)
            yield ui.text(label, key="log-title", role="mint.log-title")
            body = "\n".join(f"{i:>3}  {s}" for i, s in enumerate(self.lines, offset + 1))
            yield ui.code(body, wrap=True, key="log-tail", role="mint.log")


class Stream:
    """Only the reader appends. Polling and appending share the invocation lock."""

    def __init__(self):
        self.latest = self.visible = Output()
        self.next_frame = 0

    def read(self, now, *, final=False):
        if final or now >= self.next_frame:
            if self.latest is not self.visible:
                self.visible = self.latest
                self.next_frame = now + INTERVAL
        return self.visible
