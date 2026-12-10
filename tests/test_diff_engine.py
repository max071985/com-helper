"""Unit and GUI smoke tests for COM Board Diff."""

from __future__ import annotations

import queue
import sys
import threading
import time
import tkinter as tk
from pathlib import Path

import pytest
import serial

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app import BoardDiffApp
from diff_engine import (
    DiffOptions,
    compute_side_by_side_diff,
    format_unified_diff,
    normalize_line_endings,
    strip_ansi,
)
from serial_manager import SerialConfig, SerialManager


def test_identical_logs() -> None:
    log = "Boot v1.0\nInit I2C: OK\nSelf-test: PASS\n"
    res = compute_side_by_side_diff(log, log)
    assert res.stats.has_both is True
    assert res.stats.is_identical is True
    assert res.stats.equal_lines == 3
    assert res.stats.changed_lines == 0
    assert res.stats.missing_lines == 0
    assert res.stats.extra_lines == 0
    assert res.hunk_indices == []


def test_empty_and_one_sided_logs() -> None:
    empty_res = compute_side_by_side_diff("", "")
    assert empty_res.stats.has_both is False
    assert empty_res.stats.is_identical is False
    assert empty_res.rows == []

    one_sided = compute_side_by_side_diff("Boot ok\nReady\n", "")
    assert one_sided.stats.has_both is False
    assert one_sided.stats.missing_lines == 2


def test_delete_insert_replace_and_inline_spans() -> None:
    good = "line1\nvoltage=3.30V\nonly_in_good\nline4\n"
    test = "line1\nvoltage=2.10V\nline4\nextra_err\n"
    res = compute_side_by_side_diff(good, test)

    assert res.stats.is_identical is False
    assert res.stats.equal_lines == 2
    assert res.stats.changed_lines == 1
    assert res.stats.missing_lines == 1
    assert res.stats.extra_lines == 1

    replace_rows = [r for r in res.rows if r.kind == "replace"]
    assert len(replace_rows) == 1
    row = replace_rows[0]
    assert row.good_spans
    assert row.test_spans
    good_diff_chars = "".join(row.good_text[s:e] for s, e in row.good_spans)
    test_diff_chars = "".join(row.test_text[s:e] for s, e in row.test_spans)
    assert "3" in good_diff_chars
    assert "2" in test_diff_chars


def test_ansi_and_line_ending_normalization() -> None:
    raw = "\x1b[32mOK\x1b[0m\r\nNext\rDone\n"
    assert normalize_line_endings(strip_ansi(raw)) == "OK\nNext\nDone\n"

    res = compute_side_by_side_diff("\x1b[31mFAIL\x1b[0m\r\n", "FAIL\n")
    assert res.stats.is_identical is True


def test_ignore_timestamps_whitespace_and_blank_lines() -> None:
    good = "[0.123]  Boot   OK\n\n12:00:01.000 Sensor: 42\n"
    test = "[9.876] Boot OK\n12:00:05.500 Sensor: 42\n"

    res_strict = compute_side_by_side_diff(good, test)
    assert res_strict.stats.is_identical is False

    opts = DiffOptions(
        ignore_timestamps=True,
        ignore_whitespace=True,
        ignore_blank_lines=True,
    )
    res_relaxed = compute_side_by_side_diff(good, test, opts)
    assert res_relaxed.stats.is_identical is True


def test_diffs_only_keeps_context_and_accurate_stats() -> None:
    good_lines = [f"line {i}" for i in range(1, 15)]
    test_lines = list(good_lines)
    test_lines[1] = "line 2 BAD"
    test_lines[12] = "line 13 BAD"

    opts = DiffOptions(diffs_only=True, context_lines=1)
    res = compute_side_by_side_diff("\n".join(good_lines), "\n".join(test_lines), opts)

    assert res.stats.changed_lines == 2
    assert res.stats.equal_lines == 12
    assert any(r.is_separator for r in res.rows)
    assert len(res.hunk_indices) == 2


def test_format_unified_diff() -> None:
    report = format_unified_diff("a\nb\n", "a\nc\n")
    assert "Known-Good Board" in report
    assert "Test Board" in report
    assert "-b" in report
    assert "+c" in report


class _FakeSerial:
    """In-memory serial port mock for testing SerialManager."""

    def __init__(self, chunks: list[bytes | Exception]) -> None:
        self._chunks: queue.Queue[bytes | Exception] = queue.Queue()
        for item in chunks:
            self._chunks.put(item)
        self.is_open = True

    @property
    def in_waiting(self) -> int:
        return 0

    def read(self, size: int = 1) -> bytes:
        try:
            item = self._chunks.get(timeout=0.02)
        except queue.Empty:
            return b""
        if isinstance(item, Exception):
            raise item
        return item

    def close(self) -> None:
        self.is_open = False


def test_serial_manager_reads_utf8_and_handles_disconnect() -> None:
    # Split a multibyte UTF-8 character (€ = \xe2\x82\xac) and CRLF across chunks.
    release_disconnect = threading.Event()

    class _GatedFakeSerial(_FakeSerial):
        def read(self, size: int = 1) -> bytes:
            try:
                item = self._chunks.get(timeout=0.02)
            except queue.Empty:
                if release_disconnect.is_set():
                    raise serial.SerialException("Device unplugged")
                return b""
            if isinstance(item, Exception):
                raise item
            return item

    chunks: list[bytes | Exception] = [
        b"OK \xe2\x82",
        b"\xac\r",
        b"\nNext\r\n",
    ]
    fake = _GatedFakeSerial(chunks)
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)

    mgr.connect(SerialConfig(port="COM99", baudrate=115200))
    assert mgr.is_connected is True
    release_disconnect.set()

    collected: list[tuple[str, str]] = []
    deadline = time.monotonic() + 2.0
    while time.monotonic() < deadline:
        collected.extend(mgr.drain_events())
        if any(kind == "disconnected" for kind, _ in collected):
            break
        time.sleep(0.02)

    mgr.disconnect()

    text = "".join(payload for kind, payload in collected if kind == "data")
    assert "OK €\nNext\n" in text
    assert any(kind == "disconnected" for kind, _ in collected)


def test_gui_smoke_diff_and_navigation() -> None:
    root = tk.Tk()
    root.withdraw()
    try:
        app = BoardDiffApp(root)
        app.good_log = "[0.100] Boot OK\nVoltage=3.3V\nSensor=PASS\n"
        app.test_log = "[0.200] Boot OK\nVoltage=1.8V\nSensor=PASS\nExtra=ERR\n"
        app.refresh_diff()

        assert "differences" in app.verdict_var.get()
        assert app.hunk_pos_var.get() == "1/2"

        app.next_hunk()
        assert app.hunk_pos_var.get() == "2/2"

        app.ignore_ts_var.set(True)
        app.diffs_only_var.set(True)
        app.refresh_diff()
        assert app.diffs_only_var.get() is True
    finally:
        app.on_close()
