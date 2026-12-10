"""Unit and GUI integration tests for per-board CLI, workflows, recording/replay, and unit testing."""

from __future__ import annotations

import gc
import queue
import sys
import textwrap
import time
import tkinter as tk
from pathlib import Path
from typing import Callable

import pytest
import serial

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from app import BoardDiffApp
from diff_engine import DiffOptions
from serial_manager import SerialConfig, SerialManager
from workflow_engine import (
    DEFAULT_WAIT_MS,
    MAX_RECORDED_WAIT_MS,
    MIN_RECORDED_WAIT_MS,
    SessionRecorder,
    Workflow,
    WorkflowRunner,
    WorkflowStep,
    WorkflowStore,
    evaluate_step,
    evaluate_workflow_results,
    format_script_text,
    format_test_report,
    parse_script_text,
)


class _WritableFakeSerial:
    """In-memory serial port mock supporting read, write, flush, and disconnect simulation."""

    def __init__(
        self,
        responder: Callable[[bytes], bytes | list[bytes]] | None = None,
        fail_on_write: Exception | None = None,
    ) -> None:
        self._rx: queue.Queue[bytes | Exception] = queue.Queue()
        self.written: list[bytes] = []
        self.flushed_count = 0
        self.is_open = True
        self._responder = responder
        self._fail_on_write = fail_on_write

    @property
    def in_waiting(self) -> int:
        return 0

    def push_rx(self, data: bytes | Exception) -> None:
        self._rx.put(data)

    def read(self, size: int = 1) -> bytes:
        try:
            item = self._rx.get(timeout=0.01)
        except queue.Empty:
            return b""
        if isinstance(item, Exception):
            raise item
        return item

    def write(self, data: bytes) -> int:
        if self._fail_on_write is not None:
            raise self._fail_on_write
        self.written.append(data)
        if self._responder is not None:
            reply = self._responder(data)
            if isinstance(reply, list):
                for chunk in reply:
                    if chunk:
                        self._rx.put(chunk)
            elif reply:
                self._rx.put(reply)
        return len(data)

    def flush(self) -> None:
        self.flushed_count += 1

    def close(self) -> None:
        self.is_open = False


def _pump_ui(root: tk.Tk, duration_s: float = 0.08) -> None:
    deadline = time.monotonic() + duration_s
    while time.monotonic() < deadline:
        root.update()
        time.sleep(0.01)


# ----------------------------------------------------------------------
# SerialManager write / send_command tests
# ----------------------------------------------------------------------


def test_serial_manager_write_and_send_command() -> None:
    fake = _WritableFakeSerial()
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)

    with pytest.raises(serial.SerialException):
        mgr.send_command("ver")

    mgr.connect(SerialConfig(port="COM10", baudrate=115200))
    try:
        assert mgr.send_command("ver", line_ending="\r\n") == 5
        assert mgr.send_command("info", line_ending="\n") == 5
        assert mgr.send_command("ping", line_ending="\r") == 5
        assert mgr.send_command("raw", line_ending="") == 3
        assert fake.written == [b"ver\r\n", b"info\n", b"ping\r", b"raw"]
        assert fake.flushed_count == 4
    finally:
        mgr.disconnect()


def test_serial_manager_write_error_emits_disconnect() -> None:
    fake = _WritableFakeSerial(fail_on_write=serial.SerialException("Write timeout"))
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)
    mgr.connect(SerialConfig(port="COM10"))
    with pytest.raises(serial.SerialException):
        mgr.send_command("ver")
    events = mgr.drain_events()
    assert any(kind == "disconnected" for kind, _ in events)
    assert mgr.is_connected is False


# ----------------------------------------------------------------------
# SessionRecorder tests
# ----------------------------------------------------------------------


def test_session_recorder_captures_preamble_and_clamped_waits() -> None:
    now = [10.0]
    rec = SessionRecorder(line_ending="\r\n", clock=lambda: now[0])
    rec.start()
    rec.record_output("Booting...\n")

    rec.record_command("ver")
    now[0] += 0.1  # 100 ms -> +250 = 350 ms
    rec.record_output("FW v1.2\n")

    now[0] += 1.0
    rec.record_command("diag")
    now[0] += 20.0  # clamped to MAX_RECORDED_WAIT_MS
    rec.record_output("DIAG OK\n")

    now[0] += 1.0
    rec.record_command("noop")  # no output -> DEFAULT_WAIT_MS

    session = rec.stop()
    assert session.preamble_output == "Booting...\n"
    assert len(session.steps) == 3
    assert session.steps[0].command == "ver"
    assert session.steps[0].expected_output == "FW v1.2\n"
    assert MIN_RECORDED_WAIT_MS <= session.steps[0].wait_ms <= MAX_RECORDED_WAIT_MS
    assert session.steps[1].wait_ms == MAX_RECORDED_WAIT_MS
    assert session.steps[2].wait_ms == DEFAULT_WAIT_MS

    wf = session.to_workflow("Smoke Check")
    assert wf.name == "Smoke Check"
    assert wf.has_baseline is True
    assert wf.known_good_log == "FW v1.2\nDIAG OK\n"


# ----------------------------------------------------------------------
# Script parser / formatter tests
# ----------------------------------------------------------------------


def test_script_parse_and_format_round_trip() -> None:
    script = textwrap.dedent(
        """
        # Check firmware version
        ver
        @wait 250

        # Run self test
        selftest
        @wait 1500
        """
    )
    steps = parse_script_text(script)
    assert len(steps) == 2
    assert steps[0].command == "ver"
    assert steps[0].wait_ms == 250
    assert steps[0].note == "Check firmware version"
    assert steps[1].command == "selftest"
    assert steps[1].wait_ms == 1500
    assert steps[1].note == "Run self test"

    formatted = format_script_text(steps)
    reparsed = parse_script_text(formatted)
    assert [(s.command, s.wait_ms, s.note) for s in reparsed] == [
        (s.command, s.wait_ms, s.note) for s in steps
    ]

    with pytest.raises(ValueError):
        parse_script_text("ver\n@wait abc\n")


# ----------------------------------------------------------------------
# Step & workflow unit test evaluation
# ----------------------------------------------------------------------


def test_evaluate_step_and_workflow_options() -> None:
    empty_pass = evaluate_step(0, "noop", "", "")
    assert empty_pass.passed is True

    empty_fail = evaluate_step(0, "noop", "", "ERR\n")
    assert empty_fail.passed is False

    ts_strict = evaluate_step(0, "status", "[0.100] OK\n", "[9.999] OK\n")
    assert ts_strict.passed is False

    ts_ignored = evaluate_step(
        0,
        "status",
        "[0.100] OK\n",
        "[9.999] OK\n",
        options=DiffOptions(ignore_timestamps=True),
    )
    assert ts_ignored.passed is True

    wf = Workflow(
        id="wf1",
        name="Board Test",
        steps=[
            WorkflowStep(command="ver", expected_output="v1.0\n"),
            WorkflowStep(command="adc", expected_output="3.30V\n"),
        ],
        known_good_log="v1.0\n3.30V\n",
        baseline_captured=True,
    )
    ok_res = evaluate_workflow_results(wf, ["v1.0\n", "3.30V\n"])
    assert ok_res.passed is True
    assert ok_res.passed_steps == 2
    assert ok_res.failed_steps == 0

    fail_res = evaluate_workflow_results(wf, ["v1.0\n", "1.80V\n"])
    assert fail_res.passed is False
    assert fail_res.passed_steps == 1
    assert fail_res.failed_steps == 1
    report = format_test_report(fail_res)
    assert "FAIL" in report
    assert "adc" in report
    assert "-3.30V" in report
    assert "+1.80V" in report


# ----------------------------------------------------------------------
# WorkflowRunner state machine tests
# ----------------------------------------------------------------------


def test_workflow_runner_baseline_and_test_modes() -> None:
    now = [0.0]
    runner = WorkflowRunner(clock=lambda: now[0])
    wf = Workflow(
        id="wf_run",
        name="Run Check",
        steps=[
            WorkflowStep(command="cmd1", wait_ms=100),
            WorkflowStep(command="cmd2", wait_ms=200),
        ],
    )

    # Baseline capture
    a0 = runner.start(wf, mode="baseline", now=now[0])
    assert a0.kind == "send" and a0.command == "cmd1"
    runner.feed_output("out1\n")
    now[0] += 0.05
    assert runner.tick(now[0]).kind == "wait"
    now[0] += 0.06
    a1 = runner.tick(now[0])
    assert a1.kind == "send" and a1.command == "cmd2"
    runner.feed_output("out2\n")
    now[0] += 0.25
    a2 = runner.tick(now[0])
    assert a2.kind == "complete"
    assert a2.captured_steps is not None
    assert a2.captured_steps[0].expected_output == "out1\n"
    assert a2.captured_steps[1].expected_output == "out2\n"

    wf.steps = a2.captured_steps
    wf.known_good_log = a2.captured_full_log
    wf.baseline_captured = True

    # Test mode pass
    now[0] = 10.0
    assert runner.start(wf, mode="test", now=now[0]).command == "cmd1"
    runner.feed_output("out1\n")
    now[0] += 0.15
    assert runner.tick(now[0]).command == "cmd2"
    runner.feed_output("out2\n")
    now[0] += 0.25
    done = runner.tick(now[0])
    assert done.kind == "complete"
    assert done.result is not None
    assert done.result.passed is True

    # Test mode abort
    now[0] = 20.0
    runner.start(wf, mode="test", now=now[0])
    runner.feed_output("out1\n")
    aborted = runner.abort("Unplugged", now=now[0] + 0.05)
    assert aborted.kind == "complete"
    assert aborted.result is not None
    assert aborted.result.aborted is True
    assert aborted.result.passed is False


# ----------------------------------------------------------------------
# WorkflowStore persistence tests
# ----------------------------------------------------------------------


def test_workflow_store_crud_and_import_export(tmp_path: Path) -> None:
    store = WorkflowStore(tmp_path / "workflows.json")
    assert store.load_all() == []

    wf = Workflow(
        id="w1",
        name="Power Test",
        steps=[WorkflowStep(command="pwr", wait_ms=300, expected_output="PWR OK\n")],
        known_good_log="PWR OK\n",
        baseline_captured=True,
    )
    loaded = store.upsert(wf)
    assert len(loaded) == 1
    assert loaded[0].name == "Power Test"

    export_path = tmp_path / "power_test.json"
    store.export_workflow(wf, export_path)
    imported = store.import_workflow(export_path)
    assert imported.name == "Power Test"
    assert imported.steps[0].expected_output == "PWR OK\n"

    after_del = store.delete("w1")
    assert after_del == []


# ----------------------------------------------------------------------
# GUI integration tests
# ----------------------------------------------------------------------


def test_gui_cli_disabled_when_disconnected_and_enabled_when_connected(tmp_path: Path) -> None:
    fake = _WritableFakeSerial(responder=lambda data: b"REPLY: " + data)
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)
    store = WorkflowStore(tmp_path / "workflows.json")

    gc.collect()
    root = tk.Tk()
    root.withdraw()
    try:
        app = BoardDiffApp(root, serial_manager=mgr, workflow_store=store)

        # Disconnected: CLI and run buttons must be disabled
        assert str(app.good_cli_entry.cget("state")) == tk.DISABLED
        assert str(app.good_send_btn.cget("state")) == tk.DISABLED
        assert str(app.test_cli_entry.cget("state")) == tk.DISABLED
        assert str(app.test_send_btn.cget("state")) == tk.DISABLED
        assert str(app.run_good_btn.cget("state")) == tk.DISABLED
        assert str(app.run_test_btn.cget("state")) == tk.DISABLED
        assert app.send_board_command("good") is False

        # Connect
        app._port_map = {"COM99": "COM99"}
        app.port_var.set("COM99")
        assert app.connect_serial() is True

        assert str(app.good_cli_entry.cget("state")) == tk.NORMAL
        assert str(app.good_send_btn.cget("state")) == tk.NORMAL
        assert str(app.test_cli_entry.cget("state")) == tk.NORMAL
        assert str(app.test_send_btn.cget("state")) == tk.NORMAL

        # Send command on Good terminal
        app.good_cli_entry.insert(0, "ver")
        assert app.send_board_command("good") is True
        _pump_ui(root, 0.12)
        assert b"ver\r\n" in fake.written
        assert "REPLY: ver" in app.good_log

        # Send command on Test terminal
        app.test_cli_entry.insert(0, "status")
        assert app.send_board_command("test") is True
        _pump_ui(root, 0.12)
        assert b"status\r\n" in fake.written
        assert "REPLY: status" in app.test_log

        # Disconnect disables CLI again
        app.disconnect_serial()
        assert str(app.good_cli_entry.cget("state")) == tk.DISABLED
        assert str(app.test_cli_entry.cget("state")) == tk.DISABLED
    finally:
        app.on_close()


def test_gui_record_save_workflow_and_unit_test_pass_fail_and_abort(tmp_path: Path) -> None:
    board_mode = ["good"]

    def responder(data: bytes) -> bytes:
        cmd = data.decode("utf-8", errors="replace").strip()
        if cmd == "ver":
            return b"[0.100] FW=1.0\r\n" if board_mode[0] == "good" else b"[9.500] FW=1.0\r\n"
        if cmd == "volt":
            if board_mode[0] == "good":
                return b"V=3.30V\r\n"
            if board_mode[0] == "dut_pass":
                return b"V=3.30V\r\n"
            return b"V=1.80V\r\n"
        return b"OK\r\n"

    fake = _WritableFakeSerial(responder=responder)
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)
    store = WorkflowStore(tmp_path / "workflows.json")

    gc.collect()
    root = tk.Tk()
    root.withdraw()
    try:
        app = BoardDiffApp(root, serial_manager=mgr, workflow_store=store)
        app._port_map = {"COM99": "COM99"}
        app.port_var.set("COM99")
        assert app.connect_serial() is True

        # 1. Record commands on Known-Good board
        app.start_capture("good")
        assert str(app.good_cli_entry.cget("state")) == tk.NORMAL
        assert str(app.test_cli_entry.cget("state")) == tk.DISABLED

        app.good_cli_entry.insert(0, "ver")
        app.send_board_command("good")
        _pump_ui(root, 0.10)

        app.good_cli_entry.insert(0, "volt")
        app.send_board_command("good")
        _pump_ui(root, 0.10)

        app.stop_capture()
        assert app.recorded_session is not None
        assert len(app.recorded_session.steps) == 2

        # 2. Save recorded session as named custom workflow & verify commands are shown
        saved_wf = app.save_recorded_as_workflow(name="Power & Version")
        assert saved_wf is not None
        assert "Power & Version" in app.workflow_select_var.get()
        assert len(app.steps_tree.get_children()) == 2

        # Clamp step wait times low for fast deterministic GUI test
        for step in app._editing_steps:
            step.wait_ms = 50
        app.save_current_workflow()

        # 3. Replay on Test Board with failing voltage
        board_mode[0] = "dut_fail"
        assert app.run_selected_workflow("test") is True
        _pump_ui(root, 0.30)

        assert app.last_test_result is not None
        assert app.last_test_result.passed is False
        assert app.last_test_result.passed_steps == 0
        assert "FAIL" in app.workflow_status_var.get()

        # 4. Toggle Ignore Timestamps -> step 1 ('ver') should now PASS, step 2 ('volt') still FAIL
        app.ignore_ts_var.set(True)
        app.refresh_diff()
        assert app.last_test_result.step_results[0].passed is True
        assert app.last_test_result.step_results[1].passed is False
        assert app.last_test_result.passed_steps == 1

        # 5. Replay on Test Board with matching voltage -> full PASS
        board_mode[0] = "dut_pass"
        assert app.run_selected_workflow("test") is True
        _pump_ui(root, 0.30)

        assert app.last_test_result.passed is True
        assert app.last_test_result.passed_steps == 2
        assert "PASS (2/2)" in app.workflow_status_var.get()

        # 6. Unexpected serial disconnect during run aborts workflow and disables CLI
        for step in app._editing_steps:
            step.wait_ms = 500
        assert app.run_selected_workflow("test") is True
        fake.push_rx(serial.SerialException("Cable unplugged"))
        _pump_ui(root, 0.20)
        assert app.runner.is_running is False
        assert app.last_test_result.aborted is True
        assert str(app.good_cli_entry.cget("state")) == tk.DISABLED
        assert str(app.test_cli_entry.cget("state")) == tk.DISABLED
    finally:
        app.on_close()
