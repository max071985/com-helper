"""Tests for reactive scripting: conditions, smart waits, branching, loops, checks, dry run, docs."""

from __future__ import annotations

import gc
import json
import queue
import re
import sys
import textwrap
import threading
import time
import tkinter as tk
from pathlib import Path
from typing import Callable

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from diff_engine import DiffOptions
from script_conditions import ConditionError, explain_condition, parse_condition
from script_helper import SNIPPETS
from workflow_engine import (
    DEFAULT_TIMEOUT_MS,
    DEFAULT_WAIT_MS,
    UNTIL_SETTLE_MAX_MS,
    UNTIL_SETTLE_MS,
    DryRunSession,
    RunnerAction,
    ScriptError,
    Workflow,
    WorkflowRunner,
    WorkflowStep,
    WorkflowStore,
    carry_over_baselines,
    compile_program,
    evaluate_run,
    format_script_text,
    format_test_report,
    parse_script_text,
    script_matches_steps,
)


def _wf(script: str, **kwargs) -> Workflow:
    return Workflow(id="w", name="W", steps=parse_script_text(textwrap.dedent(script)), **kwargs)


class _Sim:
    """Drive a WorkflowRunner with a fake clock and a scripted fake board."""

    def __init__(self, replies: dict[str, list[tuple[float, str]]] | Callable[[str, int], list[tuple[float, str]]]):
        self.now = 0.0
        self.runner = WorkflowRunner(clock=lambda: self.now)
        self.replies = replies
        self.sent: list[str] = []
        self.pending: list[tuple[float, str]] = []
        self.counts: dict[str, int] = {}

    def _on_send(self, action: RunnerAction) -> None:
        cmd = action.command
        self.sent.append(cmd)
        n = self.counts.get(cmd, 0)
        self.counts[cmd] = n + 1
        if callable(self.replies):
            chunks = self.replies(cmd, n)
        else:
            chunks = self.replies.get(cmd, [])
        for delay, text in chunks:
            self.pending.append((self.now + delay, text))
        self.pending.sort(key=lambda x: x[0])

    def run(self, wf: Workflow, mode: str = "check", step: float = 0.01, limit: float = 3600.0) -> RunnerAction:
        action = self.runner.start(wf, mode=mode, now=self.now)
        while True:
            if action.kind == "send":
                self._on_send(action)
            if action.kind == "complete":
                return action
            assert self.now < limit, "simulation did not finish"
            self.now += step
            while self.pending and self.pending[0][0] <= self.now:
                _, text = self.pending.pop(0)
                self.runner.feed_output(text, now=self.now)
            action = self.runner.tick(self.now)


# ----------------------------------------------------------------------
# Conditions
# ----------------------------------------------------------------------


def test_condition_forms_and_evaluation() -> None:
    out = "ver\r\n\x1b[32mFW v2.1.0\x1b[0m\r\nTemp=41.5C\r\nV=3.30V\r\nV=3.31V\r\n> "
    assert parse_condition('"FW v2"').evaluate(out)
    assert parse_condition('contains "Temp="').evaluate(out)
    assert parse_condition("Temp=41.5C").evaluate(out)  # bare word
    assert not parse_condition('"fw v2"').evaluate(out)  # case-sensitive
    assert parse_condition('regex "(?i)fw v2"').evaluate(out)
    assert parse_condition(r'regex "^FW v\d+\.\d+\.\d+$"').evaluate(out)  # ANSI stripped, multiline
    assert parse_condition(r'matches "v2\.[0-9]+"').evaluate(out)
    assert parse_condition(r'value "Temp=([0-9.]+)" > 40').evaluate(out)
    assert not parse_condition(r'value "Temp=([0-9.]+)" >= 50').evaluate(out)
    assert parse_condition(r'value "V=([0-9.]+)V" == 3.31').evaluate(out)  # last match wins
    assert parse_condition(r'value "V=([0-9.]+)V" >3.3').evaluate(out)  # glued operator
    assert not parse_condition(r'value "Missing=([0-9]+)" > 0').evaluate(out)
    assert parse_condition('not "ERROR"').evaluate(out)
    assert parse_condition('"FW" and "Temp" and not "ERROR"').evaluate(out)
    assert parse_condition('"NOPE" or "Temp"').evaluate(out)
    assert not parse_condition('"NOPE" or "NADA"').evaluate(out)
    assert parse_condition("timeout").evaluate("", timed_out=True)
    assert not parse_condition("timeout").evaluate("x", timed_out=False)
    assert parse_condition("empty").evaluate(" \r\n ")
    assert parse_condition("not empty").evaluate(out)
    assert parse_condition(r'"say \"hi\""').evaluate('he said: say "hi"')
    assert parse_condition("'single quoted'").evaluate("a single quoted text")
    assert parse_condition('"C:\\dir"').evaluate("path C:\\dir ok")

    ok, lines = explain_condition('"FW" and not "ERROR"', out)
    assert ok is True
    assert len(lines) == 3 and "TRUE" in lines[0] and "Combined" in lines[2]


@pytest.mark.parametrize(
    "bad",
    [
        "",
        '"unterminated',
        '"a" and "b" or "c"',
        'regex "([unclosed"',
        'value "x=([0-9]+)" ~ 3',
        'value "x=([0-9]+)" > abc',
        '"a" "b"',
        "and",
        "contains",
    ],
)
def test_condition_errors(bad: str) -> None:
    with pytest.raises(ConditionError):
        parse_condition(bad)


# ----------------------------------------------------------------------
# Parser / formatter / compiler
# ----------------------------------------------------------------------


ALL_DIRECTIVES_SCRIPT = textwrap.dedent(
    r"""
    @default timeout 5s
    # version check
    ver
    @until "> "
    @expect regex "v[0-9]+"
    @if contains "v2."
      @log new firmware
      selftest --full
      @until "DONE" or "ERROR"
      @timeout 2m
      @on_timeout stop
      @expect not "ERROR"
    @elif regex "v1\.[0-9]+"
      selftest
      @idle 300
    @else
      @fail "Unknown firmware"
    @end
    @repeat 5
      status
      @until regex "state=\w+"
      @on_timeout continue
      @nocompare
      @if "READY"
        @break
      @end
      @sleep 1s
    @end
    @if not "READY" and not timeout
      @stop
    @end
    @ctrl c
    @send "@raw text"
    @send "#hash"
    @send ""
    reset
    @wait 1500
    @log "quoted" and "more"
    @fail  spaced message
    """
)


def test_parse_all_directives_and_round_trip() -> None:
    steps = parse_script_text(ALL_DIRECTIVES_SCRIPT)
    kinds = [s.kind for s in steps]
    assert kinds.count("command") == 9
    ver = steps[0]
    assert ver.command == "ver" and ver.until == '"> "' and ver.timeout_ms == 5000
    assert ver.note == "version check"
    assert ver.expects == ['regex "v[0-9]+"']
    full = next(s for s in steps if s.command == "selftest --full")
    assert full.timeout_ms == 120000 and full.on_timeout == "stop" and full.until == '"DONE" or "ERROR"'
    st = next(s for s in steps if s.command == "selftest")
    assert st.idle_ms == 300 and st.until == "" and st.timeout_ms == 5000
    status = next(s for s in steps if s.command == "status")
    assert status.compare is False and status.on_timeout == "continue"
    ctrl = next(s for s in steps if s.command == "\x03")
    assert ctrl.line_ending == "" and ctrl.timeout_ms == 0  # default timeout only for smart waits
    assert any(s.command == "@raw text" for s in steps)
    assert any(s.command == "#hash" for s in steps)
    assert any(s.command == "" and s.is_command for s in steps)
    reset = next(s for s in steps if s.command == "reset")
    assert reset.wait_ms == 1500
    sleep = next(s for s in steps if s.kind == "sleep")
    assert sleep.arg == "1000"
    logs = [s.arg for s in steps if s.kind == "log"]
    assert logs == ["new firmware", '"quoted" and "more"']
    fails = [s.arg for s in steps if s.kind == "fail"]
    assert fails == ["Unknown firmware", "spaced message"]

    text = format_script_text(steps)
    again = parse_script_text(text)
    assert [s.to_dict() for s in again] == [s.to_dict() for s in steps]
    assert "  selftest --full" in text  # indented inside @if
    assert script_matches_steps(ALL_DIRECTIVES_SCRIPT, steps)
    assert script_matches_steps(text, steps)
    assert not script_matches_steps("ver\n", steps)


def test_legacy_script_behaviour_unchanged() -> None:
    steps = parse_script_text("@wait 250\nver\nstatus\n@wait 900\n")
    assert [(s.command, s.wait_ms, s.uses_smart_wait) for s in steps] == [
        ("ver", 250, False),
        ("status", 900, False),
    ]
    assert format_script_text([WorkflowStep(command="ver")]) == "ver\n"


def test_defaults_apply_only_to_following_commands() -> None:
    steps = parse_script_text(
        textwrap.dedent(
            """
            first
            @default until "> "
            @default timeout 3000
            second
            third
            @wait 100
            fourth
            @idle 200
            @default wait 700
            fifth
            @default nocompare
            sixth
            """
        )
    )
    by = {s.command: s for s in steps}
    assert by["first"].until == "" and by["first"].wait_ms == DEFAULT_WAIT_MS
    assert by["second"].until == '"> "' and by["second"].timeout_ms == 3000
    assert by["third"].until == "" and by["third"].wait_ms == 100  # explicit wait wins
    assert by["fourth"].idle_ms == 200 and by["fourth"].until == ""  # explicit idle replaces default until
    assert by["fifth"].until == "" and by["fifth"].wait_ms == 700
    assert by["fifth"].compare is True and by["sixth"].compare is False


@pytest.mark.parametrize(
    "script, line, fragment",
    [
        ("ver\n@if \"x\"\nreset\n", 2, "never closed"),
        ("ver\n@else\n", 2, "without a matching @if"),
        ("@if \"a\"\n@else\n@elif \"b\"\n@end\n", 3, "after @else"),
        ("@end\n", 1, "without a matching"),
        ("@break\n", 1, "inside a @repeat"),
        ("@repeat 2\n@if \"a\"\n@end\n", 1, "never closed"),
        ("ver\n@if \"a\"\n@until \"x\"\n@end\n", 3, "right after a command"),
        ("@sleep 10\n@wait 5\n", 2, "@sleep"),
        ("ver\n@until \"x\"\n@wait 100\n", 3, "cannot be combined"),
        ("ver\n@timeout 100\n", 2, "only applies"),
        ("ver\n@on_timeout explode\n", 2, "must be one of"),
        ("ver\n@until timeout\n", 2, "only look for text"),
        ("ver\n@until \"a\" or \"b\" and \"c\"\n", 2, "Mixing"),
        ("ver\n@frobnicate\n", 2, "unknown directive"),
        ("@repeat lots\n@end\n", 1, "whole number"),
        ("ver\n@wait abc\n", 2, "invalid wait"),
        ("ver\n@idle 0\n", 2, "greater than 0"),
        ("@ctrl cc\n", 1, "one letter"),
        ("@\n", 1, "directive name"),
        ("ver\n@until \"x\"\n@until \"y\"\n", 3, "set twice"),
        ("@default banana 3\n", 1, "unknown @default"),
    ],
)
def test_parse_errors_report_line_numbers(script: str, line: int, fragment: str) -> None:
    with pytest.raises(ScriptError) as info:
        parse_script_text(script)
    assert info.value.line == line
    assert str(info.value).startswith(f"Line {line}:")
    assert fragment in str(info.value)


def test_compile_program_errors_carry_step_index() -> None:
    steps = [WorkflowStep(command="ver"), WorkflowStep(command="", kind="else")]
    with pytest.raises(ScriptError) as info:
        compile_program(steps)
    assert info.value.step_index == 1


def test_durations_accept_units() -> None:
    steps = parse_script_text("a\n@wait 2s\nb\n@until \"x\"\n@timeout 1.5m\n@sleep 250ms\n")
    assert steps[0].wait_ms == 2000
    assert steps[1].timeout_ms == 90000
    assert steps[2].arg == "250"


# ----------------------------------------------------------------------
# Runner: smart waits
# ----------------------------------------------------------------------


def test_until_matches_text_split_across_chunks_and_collects_trailing_prompt() -> None:
    wf = _wf(
        """
        build
        @until "DONE"
        @timeout 5000
        next
        """
    )
    sim = _Sim(
        {
            "build": [(0.10, "building...\r\nDO"), (0.50, "NE\r\n"), (0.55, "> ")],
            "next": [(0.05, "n\r\n")],
        }
    )
    done = sim.run(wf)
    rec = done.record
    assert rec is not None
    assert rec.outputs[0] == "building...\r\nDONE\r\n> "  # trailing prompt stayed with its step
    assert rec.errors[0] is None
    # finished ~UNTIL_SETTLE_MS after the last chunk, not after the 5 s timeout
    assert 550 + UNTIL_SETTLE_MS - 20 <= rec.durations[0] <= 550 + UNTIL_SETTLE_MS + 40
    assert rec.outputs[1] == "n\r\n"
    assert done.result is not None and done.result.passed


def test_until_with_streaming_output_finishes_after_settle_cap() -> None:
    def replies(cmd: str, _n: int) -> list[tuple[float, str]]:
        if cmd == "stream":
            return [(0.1, "READY\n")] + [(0.1 + 0.05 * i, "tick\n") for i in range(1, 200)]
        return []

    wf = _wf('stream\n@until "READY"\n@timeout 60000\n')
    done = _Sim(replies).run(wf)
    assert done.record is not None
    dur = done.record.durations[0]
    assert 100 + UNTIL_SETTLE_MAX_MS - 20 <= dur <= 100 + UNTIL_SETTLE_MAX_MS + 40
    assert done.record.errors[0] is None


def test_idle_waits_for_quiet_and_long_commands_are_not_clamped() -> None:
    wf = _wf(
        """
        dump
        @idle 400
        @timeout 30m
        """
    )
    chunks = [(0.2 * i, f"line{i}\n") for i in range(1, 50)]  # prints for ~10 s
    done = _Sim({"dump": chunks}).run(wf, step=0.02)
    rec = done.record
    assert rec is not None and rec.errors[0] is None
    assert rec.outputs[0].count("line") == 49
    assert 9800 + 400 - 30 <= rec.durations[0] <= 9800 + 400 + 60


def test_timeout_modes_fail_continue_stop() -> None:
    base = """
        slow
        @until "never"
        @timeout 300
        {mode}
        @if timeout
          @log reacted to timeout
          after_timeout
        @end
        last
        """
    # fail (default): step fails, script continues
    done = _Sim({}).run(_wf(base.format(mode="")))
    res = done.result
    assert res is not None and not res.passed
    assert "Timed out after 300 ms" in (res.step_results[0].error or "")
    assert res.step_results[0].duration_ms >= 300
    names = [r.command for r in res.step_results if r.counted]
    assert "after_timeout" in names and "last" in names

    # continue: not a failure, @if timeout reacts
    sim = _Sim({})
    done = sim.run(_wf(base.format(mode="@on_timeout continue")))
    res = done.result
    assert res is not None and res.passed
    assert sim.sent == ["slow", "after_timeout", "last"]
    assert "reacted to timeout" in done.messages or any("reacted to timeout" in t for t in res.trace)

    # stop: fails and nothing else runs
    sim = _Sim({})
    done = sim.run(_wf(base.format(mode="@on_timeout stop")))
    res = done.result
    assert res is not None and not res.passed
    assert sim.sent == ["slow"]
    assert res.skipped_steps == 2


def test_default_timeout_applies_when_unspecified() -> None:
    wf = _wf('slow\n@until "x"\n')
    done = _Sim({}).run(wf, step=0.5)
    assert done.record is not None
    assert DEFAULT_TIMEOUT_MS <= done.record.durations[0] <= DEFAULT_TIMEOUT_MS + 600


# ----------------------------------------------------------------------
# Runner: branching, loops, checks
# ----------------------------------------------------------------------


BRANCH_SCRIPT = """
    version
    @until "> "
    @if contains "v2."
      full
    @elif contains "v1."
      basic
    @else
      @fail Unknown firmware
    @end
    done
    """


@pytest.mark.parametrize(
    "reply, expected_sent, passed",
    [
        ("FW v2.3\r\n> ", ["version", "full", "done"], True),
        ("FW v1.9\r\n> ", ["version", "basic", "done"], True),
        ("FW v0.1\r\n> ", ["version"], False),
    ],
)
def test_if_elif_else_branching(reply: str, expected_sent: list[str], passed: bool) -> None:
    sim = _Sim({"version": [(0.05, reply)]})
    done = sim.run(_wf(BRANCH_SCRIPT))
    assert sim.sent == expected_sent
    res = done.result
    assert res is not None and res.passed is passed
    skipped = {r.command for r in res.step_results if r.skipped and r.kind == "command"}
    assert skipped == {"full", "basic", "done"} - set(expected_sent)
    if not passed:
        fail = next(r for r in res.step_results if r.kind == "fail")
        assert not fail.passed and fail.error == "Unknown firmware"
        assert res.failed_steps == 1


def test_nested_if_and_chained_else_skips_to_end() -> None:
    wf = _wf(
        """
        a
        @if "x"
          @if "y"
            xy
          @else
            x_only
          @end
        @elif "z"
          z
        @end
        tail
        """
    )
    sim = _Sim({"a": [(0.01, "x y")]})
    sim.run(wf)
    assert sim.sent == ["a", "xy", "tail"]
    sim = _Sim({"a": [(0.01, "x")]})
    sim.run(wf)
    assert sim.sent == ["a", "x_only", "tail"]
    sim = _Sim({"a": [(0.01, "z")]})
    sim.run(wf)
    assert sim.sent == ["a", "z", "tail"]
    sim = _Sim({"a": [(0.01, "none")]})
    sim.run(wf)
    assert sim.sent == ["a", "tail"]


def test_repeat_with_break_polls_until_ready() -> None:
    wf = _wf(
        """
        @repeat 10
          status
          @until "state="
          @nocompare
          @if "READY"
            @break
          @end
          @sleep 1000
        @end
        @if not "READY"
          @fail never ready
        @end
        after
        """
    )

    def replies(cmd: str, n: int) -> list[tuple[float, str]]:
        if cmd == "status":
            return [(0.02, "state=READY\n" if n == 3 else "state=BUSY\n")]
        return []

    sim = _Sim(replies)
    done = sim.run(wf)
    assert sim.sent == ["status"] * 4 + ["after"]
    assert done.result is not None and done.result.passed
    status_res = next(r for r in done.result.step_results if r.command == "status")
    assert "READY" in status_res.actual_output  # last execution counts
    assert any("@repeat iteration 4/10" in t for t in done.result.trace)


def test_repeat_exhausted_then_fail_and_repeat_zero() -> None:
    wf = _wf(
        """
        @repeat 3
          status
          @if "READY"
            @break
          @end
        @end
        @if not "READY"
          @fail never ready
        @end
        @repeat 0
          never_sent
        @end
        """
    )
    sim = _Sim({"status": [(0.01, "BUSY")]})
    done = sim.run(wf)
    assert sim.sent == ["status"] * 3
    assert done.result is not None and not done.result.passed
    assert any(r.kind == "fail" and r.error == "never ready" for r in done.result.step_results)


def test_nested_loops_break_innermost_only() -> None:
    wf = _wf(
        """
        @repeat 2
          outer
          @repeat 5
            inner
            @break
          @end
        @end
        """
    )
    sim = _Sim({})
    sim.run(wf)
    assert sim.sent == ["outer", "inner", "outer", "inner"]


def test_expect_checks_stop_and_messages() -> None:
    wf = _wf(
        """
        selftest
        @until "> "
        @expect "ALL PASS"
        @expect not "ERROR"
        @expect value "T=([0-9.]+)" < 80
        @log checked
        @stop
        unreachable
        """
    )
    sim = _Sim({"selftest": [(0.05, "ALL PASS\nERROR: fan\nT=85\n> ")]})
    done = sim.run(wf)
    res = done.result
    assert res is not None and not res.passed
    err = res.step_results[0].error or ""
    assert '@expect not "ERROR" failed' in err
    assert '@expect value "T=([0-9.]+)" < 80 failed' in err
    assert '@expect "ALL PASS"' not in err
    assert sim.sent == ["selftest"]
    assert res.skipped_steps == 1
    assert "checked" in done.messages


def test_runaway_control_loop_is_aborted() -> None:
    steps = [
        WorkflowStep(command="", kind="repeat", arg="100000"),
        WorkflowStep(command="", kind="repeat", arg="100000"),
        WorkflowStep(command="", kind="log", arg="x"),
        WorkflowStep(command="", kind="end"),
        WorkflowStep(command="", kind="end"),
    ]
    wf = Workflow(id="w", name="W", steps=steps)
    runner = WorkflowRunner(clock=lambda: 0.0)
    action = runner.start(wf, mode="check", now=0.0)
    assert action.kind == "complete"
    assert action.result is not None and action.result.aborted


def test_start_rejects_broken_structure() -> None:
    wf = Workflow(id="w", name="W", steps=[WorkflowStep(command="", kind="if", arg='"x"')])
    with pytest.raises(ScriptError):
        WorkflowRunner(clock=lambda: 0.0).start(wf, mode="test", now=0.0)


# ----------------------------------------------------------------------
# Baseline / test integration
# ----------------------------------------------------------------------


def test_baseline_then_test_with_branches_and_reevaluation() -> None:
    script = """
        ver
        @until "> "
        @if "v2"
          new_cmd
          @until "> "
        @else
          old_cmd
          @until "> "
        @end
        uptime
        @until "> "
        @nocompare
        @expect "up"
        """
    wf = _wf(script)

    good = _Sim(
        {
            "ver": [(0.01, "[0.100] v2\n> ")],
            "new_cmd": [(0.01, "NEW OK\n> ")],
            "uptime": [(0.01, "up 5 min\n> ")],
        }
    )
    base = good.run(wf, mode="baseline")
    assert base.captured_steps is not None
    by = {s.command: s for s in base.captured_steps if s.is_command}
    assert by["new_cmd"].expected_output == "NEW OK\n> " and by["new_cmd"].has_baseline is True
    assert by["old_cmd"].has_baseline is False and by["old_cmd"].expected_output == ""
    wf.steps = base.captured_steps
    wf.known_good_log = base.captured_full_log
    wf.baseline_captured = True

    # Same branch, different uptime (not compared) and different timestamp
    dut = _Sim(
        {
            "ver": [(0.01, "[9.999] v2\n> ")],
            "new_cmd": [(0.01, "NEW OK\n> ")],
            "uptime": [(0.01, "up 99 days\n> ")],
        }
    )
    done = dut.run(wf, mode="test")
    res = done.result
    assert res is not None
    assert not res.passed  # timestamp differs
    assert res.step_results[0].passed is False
    uptime_res = next(r for r in res.step_results if r.command == "uptime")
    assert uptime_res.passed and uptime_res.compared is False
    assert res.skipped_steps == 1

    relaxed = evaluate_run(wf, done.record, options=DiffOptions(ignore_timestamps=True))
    assert relaxed.passed and relaxed.passed_steps == 3 and relaxed.total_steps == 3

    # Other branch on the DUT: old_cmd has no baseline -> not diffed, but checks still apply
    dut2 = _Sim(
        {
            "ver": [(0.01, "[0.100] v1\n> ")],
            "old_cmd": [(0.01, "OLD\n> ")],
            "uptime": [(0.01, "booting\n> ")],
        }
    )
    done2 = dut2.run(wf, mode="test")
    res2 = done2.result
    assert res2 is not None
    old_res = next(r for r in res2.step_results if r.command == "old_cmd")
    assert old_res.passed and old_res.compared is False
    new_res = next(r for r in res2.step_results if r.command == "new_cmd")
    assert new_res.skipped
    uptime2 = next(r for r in res2.step_results if r.command == "uptime")
    assert not uptime2.passed and '@expect "up" failed' in (uptime2.error or "")
    # The @expect failure survives re-evaluation with different diff options
    again = evaluate_run(wf, done2.record, options=DiffOptions(ignore_whitespace=True))
    assert not again.passed

    report = format_test_report(res2)
    assert "[SKIP] `new_cmd`" in report
    assert "not compared to baseline" in report
    assert "# Run Trace" in report


def test_baseline_rerun_keeps_baselines_of_skipped_branch() -> None:
    wf = _wf(
        """
        ver
        @if "v2"
          a
        @else
          b
        @end
        """
    )
    first = _Sim({"ver": [(0.01, "v2")], "a": [(0.01, "A")]}).run(wf, mode="baseline")
    wf.steps = first.captured_steps
    second = _Sim({"ver": [(0.01, "v1")], "b": [(0.01, "B")]}).run(wf, mode="baseline")
    by = {s.command: s for s in second.captured_steps if s.is_command}
    assert by["a"].expected_output == "A" and by["a"].has_baseline is True
    assert by["b"].expected_output == "B" and by["b"].has_baseline is True


def test_legacy_runner_full_log_matches_joined_outputs() -> None:
    wf = Workflow(
        id="w",
        name="W",
        steps=[WorkflowStep(command="c1", wait_ms=100), WorkflowStep(command="c2", wait_ms=100)],
    )
    done = _Sim({"c1": [(0.01, "o1\n")], "c2": [(0.01, "o2\n")]}).run(wf, mode="baseline")
    assert done.captured_full_log == "o1\no2\n"


# ----------------------------------------------------------------------
# Persistence & editor helpers
# ----------------------------------------------------------------------


def test_legacy_json_loads_and_new_fields_round_trip(tmp_path: Path) -> None:
    legacy = {
        "schema_version": 1,
        "workflows": [
            {
                "id": "old1",
                "name": "Old",
                "baseline_captured": True,
                "known_good_log": "v1\n",
                "steps": [{"command": "ver", "wait_ms": 300, "expected_output": "v1\n", "line_ending": "\r\n", "note": ""}],
            }
        ],
    }
    path = tmp_path / "workflows.json"
    path.write_text(json.dumps(legacy), encoding="utf-8")
    store = WorkflowStore(path)
    [wf] = store.load_all()
    step = wf.steps[0]
    assert step.kind == "command" and step.has_baseline is None and step.compare is True
    assert step.wait_ms == 300 and not step.uses_smart_wait

    wf.steps = parse_script_text(ALL_DIRECTIVES_SCRIPT)
    wf.script_text = ALL_DIRECTIVES_SCRIPT
    store.upsert(wf)
    raw = json.loads(path.read_text(encoding="utf-8"))
    assert raw["schema_version"] == 2
    [reloaded] = store.load_all()
    assert [s.to_dict() for s in reloaded.steps] == [s.to_dict() for s in wf.steps]
    assert reloaded.script_text == ALL_DIRECTIVES_SCRIPT


def test_unknown_step_kind_from_newer_version_is_never_sent() -> None:
    step = WorkflowStep.from_dict({"command": "", "kind": "teleport", "arg": "x"})
    assert step.kind == "log" and "teleport" in step.arg


def test_carry_over_baselines_aligns_by_command_sequence() -> None:
    old = [
        WorkflowStep(command="ver", expected_output="V\n", has_baseline=True),
        WorkflowStep(command="status", expected_output="S\n", has_baseline=True),
    ]
    new = parse_script_text('ver\n@if "x"\n  extra\n@end\nstatus\n')
    carry_over_baselines(old, new)
    by = {s.command: s for s in new if s.is_command}
    assert by["ver"].expected_output == "V\n" and by["ver"].has_baseline is True
    assert by["status"].expected_output == "S\n" and by["status"].has_baseline is True
    assert by["extra"].expected_output == "" and by["extra"].has_baseline is False


# ----------------------------------------------------------------------
# Dry run
# ----------------------------------------------------------------------


def test_dry_run_session_walks_branches_and_timeouts() -> None:
    wf = _wf(
        """
        ver
        @until "> "
        @if "v2"
          long_job
          @until "DONE"
          @timeout 10m
          @on_timeout continue
          @if timeout
            @ctrl c
          @end
        @end
        """
    )
    d = DryRunSession(wf)
    p = d.start()
    assert p is not None and p.command == "ver" and 'until "> "' in p.wait_description
    p = d.reply("v2.0\n> ")
    assert p is not None and p.command == "long_job"
    p = d.reply("still working...\n")  # never says DONE -> simulated 10 minute timeout, instantly
    assert p is not None and p.command == "@ctrl c"
    p = d.reply("")
    assert p is None and d.finished
    assert d.result is not None and d.result.passed
    assert any("timed out" in t for t in d.trace)

    d2 = DryRunSession(wf)
    d2.start()
    d2.stop()
    assert d2.finished and d2.result is not None and d2.result.aborted


# ----------------------------------------------------------------------
# Documentation examples
# ----------------------------------------------------------------------


def test_every_snippet_parses() -> None:
    for title, _desc, body in SNIPPETS:
        assert parse_script_text(body), title


def test_quick_reference_examples_parse() -> None:
    from script_helper import QUICK_REFERENCE

    for line in QUICK_REFERENCE.splitlines():
        stripped = line.strip()
        if not stripped.startswith("@"):
            continue
        example = re.split(r"\s{2,}", stripped)[0]
        if "<" in example or "..." in example:
            continue  # placeholder lines such as "@if <condition>" or "@directive ..."
        if example.split()[0] in ("@else", "@end", "@break", "@stop", "@sleep", "@log", "@fail", "@send",
                                  "@ctrl", "@default", "@if", "@elif"):
            parse_script_text(example, validate_blocks=False)
        elif example.startswith(("@timeout", "@on_timeout")):
            parse_script_text('cmd\n@until "x"\n' + example)
        else:
            parse_script_text("cmd\n" + example)


# ----------------------------------------------------------------------
# GUI integration
# ----------------------------------------------------------------------


class _TimedFakeSerial:
    """Fake port whose replies can arrive later (to exercise smart waits in the real app loop)."""

    def __init__(self, responder: Callable[[str], list[tuple[float, bytes]]]) -> None:
        self._rx: queue.Queue[bytes] = queue.Queue()
        self.written: list[bytes] = []
        self.is_open = True
        self._responder = responder
        self._timers: list[threading.Timer] = []

    @property
    def in_waiting(self) -> int:
        return 0

    def read(self, size: int = 1) -> bytes:
        try:
            return self._rx.get(timeout=0.01)
        except queue.Empty:
            return b""

    def write(self, data: bytes) -> int:
        self.written.append(data)
        cmd = data.decode("utf-8", errors="replace").strip()
        for delay, chunk in self._responder(cmd):
            if delay <= 0:
                self._rx.put(chunk)
            else:
                t = threading.Timer(delay, self._rx.put, args=(chunk,))
                t.daemon = True
                t.start()
                self._timers.append(t)
        return len(data)

    def flush(self) -> None:
        pass

    def close(self) -> None:
        self.is_open = False
        for t in self._timers:
            t.cancel()


def _pump_until(root: tk.Tk, cond: Callable[[], bool], timeout_s: float = 5.0) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        root.update()
        if cond():
            return
        time.sleep(0.01)
    raise AssertionError("condition not reached in time")


def test_gui_smart_wait_branching_checks_and_helpers(tmp_path: Path) -> None:
    from app import BoardDiffApp
    from serial_manager import SerialManager
    from script_helper import DryRunDialog

    fw = ["v2.0"]

    def responder(cmd: str) -> list[tuple[float, bytes]]:
        if cmd == "ver":
            return [(0, f"ver\r\nFW {fw[0]}\r\n".encode()), (0.05, b"> ")]
        if cmd == "pipeline":
            return [(0, b"pipeline\r\nstage 1\r\n"), (0.25, b"stage 2\r\n"), (0.45, b"PIPELINE DONE\r\n> ")]
        if cmd == "legacy":
            return [(0, b"legacy ok\r\n> ")]
        if cmd == "uptime":
            return [(0, f"up {time.monotonic():.3f}\r\n> ".encode())]
        return [(0, b"?\r\n> ")]

    fake = _TimedFakeSerial(responder)
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)
    store = WorkflowStore(tmp_path / "workflows.json")
    script = textwrap.dedent(
        """
        @default until "> "
        @default timeout 3000
        ver
        @if contains "v2."
          pipeline
          @until "PIPELINE DONE"
          @expect not "ERROR"
        @else
          legacy
        @end
        uptime
        @nocompare
        @expect "up"
        """
    )

    gc.collect()
    root = tk.Tk()
    root.withdraw()
    app = BoardDiffApp(root, serial_manager=mgr, workflow_store=store)
    try:
        app._port_map = {"COM99": "COM99"}
        app.port_var.set("COM99")
        assert app.connect_serial() is True

        app.new_workflow()
        app.wf_name_var.set("Smart Flow")

        # Script editor: check, apply, helpers
        editor = app.open_script_editor()
        editor.text.delete("1.0", tk.END)
        editor.text.insert("1.0", "ver\n@if \"x\"\n")
        assert editor.check(quiet=True) is None
        assert "never closed" in editor.status_lbl.cget("text")
        editor.text.delete("1.0", tk.END)
        editor.text.insert("1.0", script)
        steps = editor.check(quiet=True)
        assert steps is not None and "@if block" in editor.status_lbl.cget("text")
        editor.cond_var.set('regex "v[0-9]+"')
        editor.sample_text.delete("1.0", tk.END)
        editor.sample_text.insert("1.0", "FW v2.0\n")
        assert editor.test_pattern() is True
        editor.cond_var.set('"nope"')
        assert editor.test_pattern() is False
        editor.cond_var.set('"a" and "b" or "c"')
        assert editor.test_pattern() is None
        dry = editor.dry_run()
        assert isinstance(dry, DryRunDialog)
        dry.reply_text.insert("1.0", "FW v1.0\n> ")
        dry.send_reply()
        assert dry.session is not None and dry.session.prompt is not None
        assert dry.session.prompt.command == "legacy"
        dry.win.destroy()
        import script_helper

        opened: list[str] = []
        orig_open = script_helper.webbrowser.open
        script_helper.webbrowser.open = lambda url, *a, **k: opened.append(url)
        try:
            guide_file = app.open_scripting_guide()
        finally:
            script_helper.webbrowser.open = orig_open
        assert guide_file is not None and guide_file.name == "scripting-guide.html"
        assert opened and opened[0].startswith("file:///") and opened[0].endswith("scripting-guide.html")
        editor.apply()
        assert not editor.win.winfo_exists()
        assert app._editing_script_text == script
        assert sum(1 for s in app._editing_steps if s.is_command) == 4
        assert len(app.steps_tree.get_children()) == len(app._editing_steps)

        saved = app.save_current_workflow()
        assert saved is not None and saved.script_text == script

        # Baseline on the Known-Good board (v2 branch)
        assert app.run_selected_workflow("baseline") is True
        _pump_until(root, lambda: not app.runner.is_running)
        assert "Baseline captured" in app.workflow_status_var.get()
        by = {s.command: s for s in app._editing_steps if s.is_command}
        assert "PIPELINE DONE" in by["pipeline"].expected_output  # waited past the 0.45 s delay
        assert by["legacy"].has_baseline is False
        assert str(app.trace_btn.cget("state")) == tk.NORMAL
        reopened = app._find_saved_workflow(saved.id)
        assert reopened is not None and reopened.script_text == script

        # Test run on DUT with the same firmware -> PASS (uptime not compared)
        assert app.run_selected_workflow("test") is True
        _pump_until(root, lambda: not app.runner.is_running)
        res = app.last_test_result
        assert res is not None and res.passed, format_test_report(res)
        assert res.skipped_steps == 1
        assert "PASS" in app.workflow_status_var.get()
        values = [app.steps_tree.item(i, "values") for i in app.steps_tree.get_children()]
        statuses = {str(v[1]).strip("\u2003 "): v[4] for v in values}
        assert statuses["legacy"] == "SKIP"
        assert statuses["pipeline"] == "PASS"

        # DUT with old firmware -> other branch; legacy has no baseline so it isn't diffed
        fw[0] = "v1.0"
        assert app.run_selected_workflow("test") is True
        _pump_until(root, lambda: not app.runner.is_running)
        res = app.last_test_result
        assert res is not None
        assert not res.passed  # 'ver' output differs from Known-Good
        legacy_res = next(r for r in res.step_results if r.command == "legacy")
        assert legacy_res.passed and not legacy_res.compared
        # Toggling a diff filter re-evaluates but keeps the run record
        app.ignore_ws_var.set(True)
        app.refresh_diff()
        assert app.last_test_result is not None
        assert any(r.command == "legacy" and not r.compared for r in app.last_test_result.step_results)

        # Single-line @directive in the step table
        app.step_cmd_var.set("@sleep 50")
        app.add_step()
        assert app._editing_steps[-1].kind == "sleep"
        app.step_cmd_var.set('@until "x"')
        before = len(app._editing_steps)
        import tkinter.messagebox as mb

        orig = mb.showwarning
        mb.showwarning = lambda *a, **k: None
        try:
            app.add_step()
        finally:
            mb.showwarning = orig
        assert len(app._editing_steps) == before
    finally:
        app.on_close()


def test_gui_script_editor_apply_safety(tmp_path: Path, monkeypatch: pytest.MonkeyPatch) -> None:
    """The non-modal editor must not lose text or clobber a run, and must survive a first Save."""
    import tkinter.messagebox as mb

    from app import BoardDiffApp
    from serial_manager import SerialManager

    def responder(cmd: str) -> list[tuple[float, bytes]]:
        return [(0, f"{cmd} ok\r\n".encode())]

    fake = _TimedFakeSerial(responder)
    mgr = SerialManager(serial_factory=lambda **kwargs: fake)
    store = WorkflowStore(tmp_path / "workflows.json")
    answers: list[bool] = []
    warnings: list[str] = []
    monkeypatch.setattr(mb, "askyesno", lambda *a, **k: answers.pop(0))
    monkeypatch.setattr(mb, "showwarning", lambda title, *a, **k: warnings.append(title))

    gc.collect()
    root = tk.Tk()
    root.withdraw()
    app = BoardDiffApp(root, serial_manager=mgr, workflow_store=store)
    try:
        app._port_map = {"COM99": "COM99"}
        app.port_var.set("COM99")
        assert app.connect_serial() is True

        # 1. New workflow -> open editor -> first Save (assigns an id) -> Apply still works
        app.new_workflow()
        app.wf_name_var.set("First")
        app.step_cmd_var.set("ver")
        app.add_step()
        editor = app.open_script_editor()
        saved = app.save_current_workflow()
        assert saved is not None and app._editing_workflow_id == saved.id
        editor.text.delete("1.0", tk.END)
        editor.text.insert("1.0", "ver\n@until \"ok\"\nstatus\n")
        editor.apply()
        assert not editor.win.winfo_exists()
        assert [s.command for s in app._editing_steps] == ["ver", "status"]
        assert app._editing_steps[0].until == '"ok"'
        assert warnings == []

        # 2. Apply while a run is in progress is refused and the editor keeps the text
        for s in app._editing_steps:
            s.until = ""
            s.wait_ms = 400
        editor = app.open_script_editor()
        editor.text.delete("1.0", tk.END)
        editor.text.insert("1.0", "changed_during_run\n")
        answers.append(True)  # "No Known-Good baseline — run anyway?"
        assert app.run_selected_workflow("test") is True
        assert app.runner.is_running
        editor.apply()
        assert warnings == ["Run in Progress"]
        assert editor.win.winfo_exists()
        assert editor.get_text() == "changed_during_run\n"
        assert [s.command for s in app._editing_steps] == ["ver", "status"]
        app.stop_workflow_run()

        # 3. A different workflow got selected: refusing keeps the editor open with the text
        app.new_workflow()
        app.wf_name_var.set("Second")
        app.step_cmd_var.set("other")
        app.add_step()
        second = app.save_current_workflow()
        assert second is not None
        answers.append(False)
        editor.apply()
        assert editor.win.winfo_exists() and editor.get_text() == "changed_during_run\n"
        assert [s.command for s in app._editing_steps] == ["other"]
        # ...and accepting applies it to the newly selected workflow
        answers.append(True)
        editor.apply()
        assert not editor.win.winfo_exists()
        assert [s.command for s in app._editing_steps] == ["changed_during_run"]
    finally:
        app.on_close()
