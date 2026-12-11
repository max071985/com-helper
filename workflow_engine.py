"""Pure-Python workflow, script, recording, replay, and unit-test engine.

A workflow is a list of steps. Most steps are board commands; scripts can also
contain control steps (@if / @elif / @else / @end, @repeat / @break, @sleep,
@log, @fail, @stop) that react to what the board printed. See
docs/scripting-guide.html (people) and
.claude/skills/board-scripting/SKILL.md (agents) for the language guide.
"""

from __future__ import annotations

from dataclasses import dataclass, field, replace
from datetime import datetime, timezone
import difflib
import json
import os
from pathlib import Path
import re
import tempfile
import time
from typing import Any, Callable, Literal
import uuid

from diff_engine import (
    DiffOptions,
    DiffResult,
    compute_side_by_side_diff,
    format_unified_diff,
    split_log_lines,
)
from script_conditions import Condition, ConditionError, normalize_output, parse_condition


DEFAULT_WAIT_MS = 500
MIN_RECORDED_WAIT_MS = 300
MAX_RECORDED_WAIT_MS = 10000
RECORDED_SETTLE_MARGIN_MS = 250
WORKFLOW_SCHEMA_VERSION = 2

DEFAULT_TIMEOUT_MS = 10000
# After an @until pattern matches, keep collecting until the board is quiet this long,
# so a trailing prompt does not leak into the next step's output...
UNTIL_SETTLE_MS = 150
# ...but never wait longer than this after the match (boards that stream forever).
UNTIL_SETTLE_MAX_MS = 2000
MAX_REPEAT_COUNT = 100000
MAX_DURATION_MS = 24 * 60 * 60 * 1000
# Guard against runaway scripts that loop without ever sending a command or sleeping.
MAX_CONTROL_OPS_PER_TICK = 1_000_000

COMMAND_KIND = "command"
BLOCK_OPEN_KINDS = ("if", "repeat")
CONTROL_KINDS = ("if", "elif", "else", "end", "repeat", "break", "sleep", "log", "fail", "stop")
ON_TIMEOUT_MODES = ("fail", "continue", "stop")


def _utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


@dataclass
class WorkflowStep:
    """A single script step: a CLI command (with its expected output) or a control step.

    Command steps finish either after a fixed ``wait_ms`` (the classic mode), or,
    when ``until`` and/or ``idle_ms`` are set, as soon as the board output matches /
    goes quiet, capped by ``timeout_ms``.
    """

    command: str
    wait_ms: int = DEFAULT_WAIT_MS
    expected_output: str = ""
    line_ending: str | None = None
    note: str = ""
    kind: str = COMMAND_KIND
    arg: str = ""  # control steps: condition / repeat count / sleep ms / message
    until: str = ""  # condition that ends the wait early
    idle_ms: int = 0  # finish once no output arrived for this long
    timeout_ms: int = 0  # 0 = DEFAULT_TIMEOUT_MS (only for @until / @idle steps)
    on_timeout: str = "fail"
    expects: list[str] = field(default_factory=list)
    compare: bool = True  # diff against the Known-Good baseline
    has_baseline: bool | None = None  # None = legacy / unknown (inferred from workflow)

    @property
    def is_command(self) -> bool:
        return self.kind == COMMAND_KIND

    @property
    def uses_smart_wait(self) -> bool:
        return self.is_command and (bool(self.until) or self.idle_ms > 0)

    @property
    def effective_timeout_ms(self) -> int:
        return self.timeout_ms if self.timeout_ms > 0 else DEFAULT_TIMEOUT_MS

    def copy(self, **changes: Any) -> WorkflowStep:
        """Return an independent copy (all fields preserved), optionally with changes."""
        changes.setdefault("expects", list(self.expects))
        return replace(self, **changes)

    def to_dict(self) -> dict[str, Any]:
        data: dict[str, Any] = {
            "command": self.command,
            "wait_ms": max(0, int(self.wait_ms)),
            "expected_output": self.expected_output,
            "line_ending": self.line_ending,
            "note": self.note,
        }
        if self.kind != COMMAND_KIND:
            data["kind"] = self.kind
        if self.arg:
            data["arg"] = self.arg
        if self.until:
            data["until"] = self.until
        if self.idle_ms:
            data["idle_ms"] = int(self.idle_ms)
        if self.timeout_ms:
            data["timeout_ms"] = int(self.timeout_ms)
        if self.on_timeout != "fail":
            data["on_timeout"] = self.on_timeout
        if self.expects:
            data["expects"] = list(self.expects)
        if not self.compare:
            data["compare"] = False
        if self.has_baseline is not None:
            data["has_baseline"] = bool(self.has_baseline)
        return data

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> WorkflowStep:
        def _int(key: str, default: int) -> int:
            try:
                return max(0, int(data.get(key, default)))
            except (TypeError, ValueError):
                return default

        line_ending = data.get("line_ending")
        if line_ending is not None:
            line_ending = str(line_ending)
        kind = str(data.get("kind") or COMMAND_KIND)
        arg = str(data.get("arg", ""))
        if kind != COMMAND_KIND and kind not in CONTROL_KINDS:
            # Written by a newer version: never send it to the board as a command.
            arg = f"Unsupported step type '{kind}' was skipped"
            kind = "log"
        on_timeout = str(data.get("on_timeout", "fail"))
        if on_timeout not in ON_TIMEOUT_MODES:
            on_timeout = "fail"
        raw_expects = data.get("expects", [])
        expects = [str(e) for e in raw_expects] if isinstance(raw_expects, list) else []
        has_baseline = data.get("has_baseline")
        return cls(
            command=str(data.get("command", "")),
            wait_ms=_int("wait_ms", DEFAULT_WAIT_MS),
            expected_output=str(data.get("expected_output", "")),
            line_ending=line_ending,
            note=str(data.get("note", "")),
            kind=kind,
            arg=arg,
            until=str(data.get("until", "")),
            idle_ms=_int("idle_ms", 0),
            timeout_ms=_int("timeout_ms", 0),
            on_timeout=on_timeout,
            expects=expects,
            compare=bool(data.get("compare", True)),
            has_baseline=None if has_baseline is None else bool(has_baseline),
        )


@dataclass
class Workflow:
    """A named, reusable sequence of CLI commands and optional known-good baseline."""

    id: str
    name: str
    steps: list[WorkflowStep] = field(default_factory=list)
    description: str = ""
    line_ending: str = "\r\n"
    known_good_log: str = ""
    baseline_captured: bool = False
    created_at: str = field(default_factory=_utc_now_iso)
    updated_at: str = field(default_factory=_utc_now_iso)
    script_text: str = ""  # the script as the user last wrote it (keeps @default, layout)

    @property
    def has_baseline(self) -> bool:
        return (
            self.baseline_captured
            or bool(self.known_good_log)
            or any(bool(s.expected_output) for s in self.steps)
        )

    @property
    def command_count(self) -> int:
        return sum(1 for s in self.steps if s.is_command)

    def combined_expected_output(self) -> str:
        return "".join(s.expected_output for s in self.steps)

    def to_dict(self) -> dict[str, Any]:
        data = {
            "id": self.id,
            "name": self.name,
            "description": self.description,
            "line_ending": self.line_ending,
            "known_good_log": self.known_good_log,
            "baseline_captured": self.baseline_captured,
            "created_at": self.created_at,
            "updated_at": self.updated_at,
            "steps": [step.to_dict() for step in self.steps],
        }
        if self.script_text:
            data["script_text"] = self.script_text
        return data

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> Workflow:
        raw_steps = data.get("steps", [])
        steps = [
            WorkflowStep.from_dict(item)
            for item in raw_steps
            if isinstance(item, dict)
        ]
        now = _utc_now_iso()
        return cls(
            id=str(data.get("id") or uuid.uuid4().hex[:12]),
            name=str(data.get("name") or "Untitled Workflow"),
            steps=steps,
            description=str(data.get("description", "")),
            line_ending=str(data.get("line_ending", "\r\n")),
            known_good_log=str(data.get("known_good_log", "")),
            baseline_captured=bool(data.get("baseline_captured", False)),
            created_at=str(data.get("created_at") or now),
            updated_at=str(data.get("updated_at") or now),
            script_text=str(data.get("script_text", "")),
        )

    def clone(self, new_name: str | None = None) -> Workflow:
        now = _utc_now_iso()
        return Workflow(
            id=uuid.uuid4().hex[:12],
            name=new_name if new_name is not None else self.name,
            steps=[s.copy() for s in self.steps],
            description=self.description,
            line_ending=self.line_ending,
            known_good_log=self.known_good_log,
            baseline_captured=self.baseline_captured,
            created_at=now,
            updated_at=now,
            script_text=self.script_text,
        )


def step_has_baseline(step: WorkflowStep, workflow: Workflow) -> bool:
    """Whether a command step has a captured Known-Good output to diff against."""
    if step.has_baseline is not None:
        return step.has_baseline
    return workflow.has_baseline


@dataclass
class RecordedSession:
    """Recorded interactive CLI commands and board responses."""

    steps: list[WorkflowStep]
    preamble_output: str = ""
    full_output: str = ""
    line_ending: str = "\r\n"

    def to_workflow(self, name: str, description: str = "") -> Workflow:
        """Convert this recorded session into a named Workflow with baseline."""
        now = _utc_now_iso()
        copied_steps = [s.copy(has_baseline=True) for s in self.steps]
        return Workflow(
            id=uuid.uuid4().hex[:12],
            name=name.strip() or "Recorded Workflow",
            steps=copied_steps,
            description=description,
            line_ending=self.line_ending,
            known_good_log="".join(s.expected_output for s in copied_steps),
            baseline_captured=True,
            created_at=now,
            updated_at=now,
        )


# ----------------------------------------------------------------------
# Results
# ----------------------------------------------------------------------


@dataclass(frozen=True)
class StepTestResult:
    """Unit test result for a single workflow step."""

    step_index: int
    command: str
    expected_output: str
    actual_output: str
    passed: bool
    diff_result: DiffResult
    duration_ms: int = 0
    error: str | None = None
    skipped: bool = False  # not executed (branch not taken / run stopped early)
    kind: str = COMMAND_KIND
    compared: bool = True  # whether the output was diffed against the baseline

    @property
    def counted(self) -> bool:
        """Whether this step counts towards the passed/failed totals."""
        if self.skipped:
            return False
        return self.kind == COMMAND_KIND or self.kind == "fail"


@dataclass(frozen=True)
class WorkflowTestResult:
    """Aggregated unit test result across all steps of a workflow."""

    workflow_name: str
    step_results: list[StepTestResult]
    full_expected_log: str
    full_actual_log: str
    full_diff: DiffResult
    passed_steps: int
    failed_steps: int
    total_steps: int
    passed: bool
    aborted: bool = False
    abort_reason: str = ""
    skipped_steps: int = 0
    trace: tuple[str, ...] = ()


@dataclass(frozen=True)
class RunRecord:
    """Everything a run observed, kept so results can be re-evaluated (e.g. new diff filters)."""

    outputs: tuple[str | None, ...]  # per step index: output of its last execution, None = never ran
    errors: tuple[str | None, ...]
    durations: tuple[int, ...]
    executed: tuple[bool, ...]
    full_log: str
    trace: tuple[str, ...] = ()
    aborted: bool = False
    abort_reason: str = ""

    @property
    def check_failures(self) -> int:
        return sum(1 for e in self.errors if e)


@dataclass(frozen=True)
class RunnerAction:
    """Action returned by WorkflowRunner.start / tick / abort."""

    kind: Literal["idle", "send", "wait", "complete"]
    step_index: int = -1
    command: str = ""
    line_ending: str = "\r\n"
    result: WorkflowTestResult | None = None
    captured_steps: list[WorkflowStep] | None = None
    captured_full_log: str = ""
    detail: str = ""  # human-readable wait status, e.g. 'waiting for "DONE" · 3s / 60s'
    messages: tuple[str, ...] = ()  # @log messages emitted since the last action
    record: RunRecord | None = None


def _filtered_lines(text: str, opts: DiffOptions) -> list[str]:
    lines = split_log_lines(text, strip_ansi_codes=opts.strip_ansi)
    if opts.ignore_blank_lines:
        lines = [line for line in lines if line.strip()]
    return lines


def evaluate_step(
    step_index: int,
    command: str,
    expected_output: str,
    actual_output: str,
    options: DiffOptions | None = None,
    duration_ms: int = 0,
    error: str | None = None,
    compare: bool = True,
) -> StepTestResult:
    """Compare one step's actual board output against its known-good expected output.

    With ``compare=False`` the output is not diffed; the step passes unless it has an
    error (timeout, failed @expect, ...).
    """
    opts = options or DiffOptions()
    diff_result = compute_side_by_side_diff(expected_output, actual_output, opts)

    if error is not None:
        passed = False
    elif not compare:
        passed = True
    else:
        expected_lines = _filtered_lines(expected_output, opts)
        actual_lines = _filtered_lines(actual_output, opts)
        if not expected_lines and not actual_lines:
            # compute_side_by_side_diff("", "") reports is_identical=False because has_both=False.
            passed = True
        else:
            passed = diff_result.stats.is_identical

    return StepTestResult(
        step_index=step_index,
        command=command,
        expected_output=expected_output,
        actual_output=actual_output,
        passed=passed,
        diff_result=diff_result,
        duration_ms=duration_ms,
        error=error,
        compared=compare,
    )


def evaluate_run(
    workflow: Workflow,
    record: RunRecord,
    options: DiffOptions | None = None,
    compare_baseline: bool = True,
) -> WorkflowTestResult:
    """Evaluate a run record against the workflow's Known-Good baseline and script checks."""
    opts = options or DiffOptions()
    step_results: list[StepTestResult] = []
    empty_diff = compute_side_by_side_diff("", "", opts)

    for idx, step in enumerate(workflow.steps):
        executed = idx < len(record.executed) and record.executed[idx]
        output = record.outputs[idx] if idx < len(record.outputs) else None
        err = record.errors[idx] if idx < len(record.errors) else None
        dur = record.durations[idx] if idx < len(record.durations) else 0
        label = step.command if step.is_command else step_display_text(step)

        if not step.is_command:
            step_results.append(
                StepTestResult(
                    step_index=idx,
                    command=label,
                    expected_output="",
                    actual_output="",
                    passed=not (executed and step.kind == "fail"),
                    diff_result=empty_diff,
                    duration_ms=dur,
                    error=err if executed else None,
                    skipped=not executed,
                    kind=step.kind,
                    compared=False,
                )
            )
            continue

        if not executed:
            step_results.append(
                StepTestResult(
                    step_index=idx,
                    command=label,
                    expected_output=step.expected_output,
                    actual_output="",
                    passed=True,
                    diff_result=empty_diff,
                    skipped=True,
                    compared=False,
                )
            )
            continue

        compare = compare_baseline and step.compare and step_has_baseline(step, workflow)
        step_results.append(
            evaluate_step(
                step_index=idx,
                command=label,
                expected_output=step.expected_output,
                actual_output=output or "",
                options=opts,
                duration_ms=dur,
                error=err,
                compare=compare,
            )
        )

    full_expected_log = (
        workflow.known_good_log
        if workflow.known_good_log
        else workflow.combined_expected_output()
    )
    full_actual_log = record.full_log
    full_diff = compute_side_by_side_diff(full_expected_log, full_actual_log, opts)

    counted = [r for r in step_results if r.counted]
    passed_steps = sum(1 for r in counted if r.passed)
    failed_steps = len(counted) - passed_steps
    skipped_steps = sum(1 for r in step_results if r.skipped and r.kind == COMMAND_KIND)
    passed = (not record.aborted) and (len(step_results) > 0) and (failed_steps == 0)

    return WorkflowTestResult(
        workflow_name=workflow.name,
        step_results=step_results,
        full_expected_log=full_expected_log,
        full_actual_log=full_actual_log,
        full_diff=full_diff,
        passed_steps=passed_steps,
        failed_steps=failed_steps,
        total_steps=len(counted),
        passed=passed,
        aborted=record.aborted,
        abort_reason=record.abort_reason,
        skipped_steps=skipped_steps,
        trace=record.trace,
    )


def evaluate_workflow_results(
    workflow: Workflow,
    actual_outputs: list[str | None],
    options: DiffOptions | None = None,
    step_durations: list[int] | None = None,
    step_errors: list[str | None] | None = None,
    aborted: bool = False,
    abort_reason: str = "",
) -> WorkflowTestResult:
    """Evaluate all steps of a workflow against captured actual outputs (by step index).

    ``None`` entries mean the step never ran (skipped). Steps beyond the end of
    ``actual_outputs`` are reported as failed "Not executed (aborted)".
    """
    durations = step_durations or []
    errors = step_errors or []
    outs: list[str | None] = []
    errs: list[str | None] = []
    executed: list[bool] = []
    for idx, step in enumerate(workflow.steps):
        if idx < len(actual_outputs):
            out = actual_outputs[idx]
            outs.append(out)
            executed.append(out is not None)
            errs.append(errors[idx] if idx < len(errors) else None)
        else:
            outs.append("")
            executed.append(True)
            errs.append(abort_reason or "Not executed (aborted)")
    record = RunRecord(
        outputs=tuple(outs),
        errors=tuple(errs),
        durations=tuple(durations[i] if i < len(durations) else 0 for i in range(len(workflow.steps))),
        executed=tuple(executed),
        full_log="".join(o for o in actual_outputs if o),
        aborted=aborted,
        abort_reason=abort_reason,
    )
    return evaluate_run(workflow, record, options)


# ----------------------------------------------------------------------
# Script text: display, parse, format, compile
# ----------------------------------------------------------------------


class ScriptError(ValueError):
    """A script structure or syntax error. ``step_index`` / ``line`` locate it when known."""

    def __init__(self, message: str, step_index: int | None = None, line: int | None = None) -> None:
        super().__init__(message)
        self.message = message
        self.step_index = step_index
        self.line = line


def _quote_text(text: str) -> str:
    return '"' + text.replace('"', '\\"') + '"'


_QUOTED_RE = {
    '"': re.compile(r'"((?:\\"|[^"])*)"'),
    "'": re.compile(r"'((?:\\'|[^'])*)'"),
}


def _unquote_text(text: str) -> str:
    """Strip one pair of surrounding quotes (with \\" escapes) if the text is a single quoted string."""
    t = text.strip()
    if len(t) >= 2 and t[0] in _QUOTED_RE:
        m = _QUOTED_RE[t[0]].fullmatch(t)
        if m is not None:
            return m.group(1).replace("\\" + t[0], t[0])
    return t


def _message_text(text: str) -> str:
    """Quote a @log/@fail message only when needed to round-trip it exactly."""
    if text != text.strip() or (text[:1] in ("'", '"') and _unquote_text(text) != text):
        return _quote_text(text)
    return text


def _ctrl_letter(command: str) -> str | None:
    if len(command) == 1 and 1 <= ord(command) <= 31:
        return chr(ord(command) + 64).lower()
    return None


def _command_needs_send(command: str) -> bool:
    if command == "" or command != command.lstrip():
        return True
    if command.startswith("@") or command.startswith("#"):
        return True
    return any(ord(c) < 32 and c != "\t" for c in command)


def step_display_text(step: WorkflowStep) -> str:
    """One-line script representation of a step (the command, or the @directive)."""
    if step.is_command:
        letter = _ctrl_letter(step.command)
        if letter is not None and step.line_ending == "":
            return f"@ctrl {letter}"
        if _command_needs_send(step.command):
            return f"@send {_quote_text(step.command)}"
        return step.command
    if step.kind in ("else", "end", "break", "stop"):
        return f"@{step.kind}"
    if step.kind in ("log", "fail"):
        return f"@{step.kind} {_message_text(step.arg)}".rstrip()
    return f"@{step.kind} {step.arg}".rstrip()


def _fmt_ms(ms: int) -> str:
    if ms >= 1000 and ms % 1000 == 0:
        return f"{ms // 1000}s"
    if ms >= 1000:
        return f"{ms / 1000:.1f}s"
    return f"{ms}ms"


def describe_wait(step: WorkflowStep) -> str:
    """Short human-readable description of how a command step decides it's finished."""
    if not step.is_command:
        if step.kind == "sleep":
            try:
                return f"sleep {_fmt_ms(int(step.arg))}"
            except ValueError:
                return "sleep"
        return ""
    if not step.uses_smart_wait:
        return f"{step.wait_ms}"
    parts: list[str] = []
    if step.until:
        parts.append("until")
    if step.idle_ms:
        parts.append(f"idle {_fmt_ms(step.idle_ms)}")
    parts.append(f"≤{_fmt_ms(step.effective_timeout_ms)}")
    return " ".join(parts)


def describe_wait_long(step: WorkflowStep) -> str:
    if not step.is_command:
        return describe_wait(step)
    if not step.uses_smart_wait:
        return f"fixed wait {step.wait_ms} ms"
    parts: list[str] = []
    if step.until:
        parts.append(f"until {step.until}")
    if step.idle_ms:
        parts.append(f"quiet for {step.idle_ms} ms")
    return " and ".join(parts) + f", timeout {step.effective_timeout_ms} ms"


@dataclass(frozen=True)
class Program:
    """Compiled jump tables for a step list."""

    next_branch: dict[int, int]  # if/elif -> next elif/else/end when the condition is false
    chain_end: dict[int, int]  # elif/else -> @end of its if-chain (when falling into it)
    loop_end: dict[int, int]  # repeat -> its @end
    loop_start: dict[int, int]  # @end of a repeat -> the repeat
    break_target: dict[int, int]  # break -> @end of the innermost repeat
    conditions: dict[int, Condition]  # if/elif -> parsed condition
    until: dict[int, Condition]  # command -> parsed @until
    expects: dict[int, tuple[Condition, ...]]  # command -> parsed @expect list
    numbers: dict[int, int]  # repeat count / sleep ms


def _parse_cond(text: str, idx: int, what: str) -> Condition:
    try:
        return parse_condition(text)
    except ConditionError as exc:
        raise ScriptError(f"{what}: {exc}", step_index=idx) from exc


def _parse_nonneg_int(text: str, idx: int, what: str, maximum: int) -> int:
    try:
        val = int(str(text).strip())
    except ValueError as exc:
        raise ScriptError(f"{what} needs a whole number, got '{text}'.", step_index=idx) from exc
    if val < 0:
        raise ScriptError(f"{what} cannot be negative.", step_index=idx)
    if val > maximum:
        raise ScriptError(f"{what} is too large (max {maximum}).", step_index=idx)
    return val


def compile_program(steps: list[WorkflowStep]) -> Program:
    """Validate block structure and conditions, returning jump tables. Raises ScriptError."""
    next_branch: dict[int, int] = {}
    chain_end: dict[int, int] = {}
    loop_end: dict[int, int] = {}
    loop_start: dict[int, int] = {}
    break_target: dict[int, int] = {}
    conditions: dict[int, Condition] = {}
    until: dict[int, Condition] = {}
    expects: dict[int, tuple[Condition, ...]] = {}
    numbers: dict[int, int] = {}

    # Stack entries: (kind, open_index, branch indices, pending breaks, seen_else)
    stack: list[dict[str, Any]] = []

    for idx, step in enumerate(steps):
        kind = step.kind
        if kind == COMMAND_KIND:
            if step.until:
                cond = _parse_cond(step.until, idx, "@until")
                if cond.uses_status_terms:
                    raise ScriptError(
                        "@until can only look for text (timeout/empty make no sense while waiting).",
                        step_index=idx,
                    )
                until[idx] = cond
            if step.expects:
                expects[idx] = tuple(_parse_cond(e, idx, "@expect") for e in step.expects)
            if step.on_timeout not in ON_TIMEOUT_MODES:
                raise ScriptError(
                    f"@on_timeout must be one of: {', '.join(ON_TIMEOUT_MODES)}.", step_index=idx
                )
            continue
        if kind == "if":
            conditions[idx] = _parse_cond(step.arg, idx, "@if")
            stack.append({"kind": "if", "open": idx, "branches": [idx], "seen_else": False})
        elif kind in ("elif", "else"):
            if not stack or stack[-1]["kind"] != "if":
                where = " (inside a @repeat — close it with @end first)" if stack else ""
                raise ScriptError(f"@{kind} without a matching @if{where}.", step_index=idx)
            top = stack[-1]
            if top["seen_else"]:
                raise ScriptError(f"@{kind} cannot come after @else in the same @if block.", step_index=idx)
            if kind == "elif":
                conditions[idx] = _parse_cond(step.arg, idx, "@elif")
            else:
                top["seen_else"] = True
            top["branches"].append(idx)
        elif kind == "end":
            if not stack:
                raise ScriptError("@end without a matching @if or @repeat.", step_index=idx)
            top = stack.pop()
            if top["kind"] == "if":
                branches: list[int] = top["branches"]
                for i, b in enumerate(branches):
                    if b in conditions:  # if / elif
                        next_branch[b] = branches[i + 1] if i + 1 < len(branches) else idx
                    if i > 0:
                        chain_end[b] = idx
            else:
                loop_end[top["open"]] = idx
                loop_start[idx] = top["open"]
                for b in top["breaks"]:
                    break_target[b] = idx
        elif kind == "repeat":
            numbers[idx] = _parse_nonneg_int(step.arg, idx, "@repeat", MAX_REPEAT_COUNT)
            stack.append({"kind": "repeat", "open": idx, "breaks": []})
        elif kind == "break":
            for entry in reversed(stack):
                if entry["kind"] == "repeat":
                    entry["breaks"].append(idx)
                    break
            else:
                raise ScriptError("@break can only be used inside a @repeat block.", step_index=idx)
        elif kind == "sleep":
            numbers[idx] = _parse_nonneg_int(step.arg, idx, "@sleep", MAX_DURATION_MS)

    if stack:
        top = stack[-1]
        raise ScriptError(
            f"@{top['kind']} is never closed — add an @end line after its block.",
            step_index=top["open"],
        )

    return Program(
        next_branch=next_branch,
        chain_end=chain_end,
        loop_end=loop_end,
        loop_start=loop_start,
        break_target=break_target,
        conditions=conditions,
        until=until,
        expects=expects,
        numbers=numbers,
    )


_DIRECTIVE_RE = re.compile(r"@([A-Za-z_]+)(?:\s+(.*))?$", re.DOTALL)

# Directives that modify the command written just above them.
_STEP_MODIFIERS = ("wait", "until", "idle", "timeout", "on_timeout", "expect", "nocompare", "compare")
_WAIT_MODE_DIRECTIVES = ("wait", "until", "idle")


@dataclass
class _Defaults:
    wait_ms: int
    until: str = ""
    idle_ms: int = 0
    timeout_ms: int = 0
    on_timeout: str = "fail"
    compare: bool = True


def _parse_ms(value: str, lineno: int, what: str) -> int:
    text = (value or "").strip().lower()
    mult = 1
    for suffix, factor in (("ms", 1), ("s", 1000), ("m", 60000)):
        if text.endswith(suffix) and text[: -len(suffix)].strip().replace(".", "", 1).isdigit():
            text = text[: -len(suffix)].strip()
            mult = factor
            break
    try:
        val = float(text) * mult
        if val < 0 or val != val:
            raise ValueError
    except ValueError as exc:
        raise ScriptError(
            f"invalid {what} duration '{(value or '').strip()}' (use milliseconds, e.g. 1500, or 2s / 1m).",
            line=lineno,
        ) from exc
    if val > MAX_DURATION_MS:
        raise ScriptError(f"{what} duration is too large (max 24 hours).", line=lineno)
    return int(round(val))


def _check_condition_line(text: str, lineno: int, what: str) -> str:
    try:
        cond = parse_condition(text)
    except ConditionError as exc:
        raise ScriptError(f"{what}: {exc}", line=lineno) from exc
    if what == "@until" and cond.uses_status_terms:
        raise ScriptError("@until can only look for text (timeout/empty make no sense while waiting).", line=lineno)
    return cond.source


def parse_script_text(
    script_text: str,
    default_wait_ms: int = DEFAULT_WAIT_MS,
    validate_blocks: bool = True,
) -> list[WorkflowStep]:
    """Parse a plain-text CLI script into WorkflowStep objects.

    See .claude/skills/board-scripting/SKILL.md for the full language. In short:

    - one board command per line; blank lines ignored; leading indentation ignored
    - ``# comment`` is attached as ``note`` to the following step
    - command modifiers (apply to the command above): ``@wait <ms>``, ``@until <condition>``,
      ``@idle <ms>``, ``@timeout <ms>``, ``@on_timeout fail|continue|stop``,
      ``@expect <condition>``, ``@nocompare``
    - control: ``@if`` / ``@elif <condition>``, ``@else``, ``@end``, ``@repeat <n>``,
      ``@break``, ``@sleep <ms>``, ``@log <text>``, ``@fail <text>``, ``@stop``
    - ``@send <text>`` sends text literally, ``@ctrl <letter>`` sends Ctrl+letter
    - ``@default wait|until|idle|timeout|on_timeout|compare <value>`` sets defaults
      for the commands that follow

    Raises ValueError (ScriptError) with a "Line N: ..." message on mistakes.
    """
    steps: list[WorkflowStep] = []
    step_lines: list[int] = []
    defaults = _Defaults(wait_ms=max(0, int(default_wait_ms)))
    pending_note = ""

    # Per-command parse state for the command currently accepting modifiers.
    cur: WorkflowStep | None = None
    cur_explicit: set[str] = set()
    cur_defaults: _Defaults | None = None
    cur_directive_lines: dict[str, int] = {}

    def finalize() -> None:
        nonlocal cur, cur_explicit, cur_defaults, cur_directive_lines
        if cur is None or cur_defaults is None:
            return
        d = cur_defaults
        if not (cur_explicit & set(_WAIT_MODE_DIRECTIVES)):
            if d.until or d.idle_ms:
                cur.until = d.until
                cur.idle_ms = d.idle_ms
            else:
                cur.wait_ms = d.wait_ms
        smart = bool(cur.until) or cur.idle_ms > 0
        if smart and "timeout" not in cur_explicit and d.timeout_ms:
            cur.timeout_ms = d.timeout_ms
        if smart and "on_timeout" not in cur_explicit:
            cur.on_timeout = d.on_timeout
        if "compare" not in cur_explicit:
            cur.compare = d.compare

        if "wait" in cur_explicit and ("until" in cur_explicit or "idle" in cur_explicit):
            line = max(cur_directive_lines.get(k, 0) for k in ("wait", "until", "idle"))
            raise ScriptError(
                "@wait cannot be combined with @until/@idle on the same command "
                "(use @timeout to cap @until/@idle instead).",
                line=line,
            )
        if not smart:
            for key in ("timeout", "on_timeout"):
                if key in cur_explicit:
                    raise ScriptError(
                        f"@{key} only applies to a command that uses @until or @idle.",
                        line=cur_directive_lines[key],
                    )
        cur = None
        cur_explicit = set()
        cur_defaults = None
        cur_directive_lines = {}

    def add_step(step: WorkflowStep, lineno: int, is_cmd: bool) -> None:
        nonlocal cur, cur_explicit, cur_defaults, pending_note
        finalize()
        step.note = pending_note
        pending_note = ""
        steps.append(step)
        step_lines.append(lineno)
        if is_cmd:
            cur = step
            cur_explicit = set()
            cur_defaults = replace(defaults)

    for lineno, raw_line in enumerate(script_text.splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped:
            continue
        if stripped.startswith("#"):
            note_text = stripped.lstrip("#").strip()
            pending_note = f"{pending_note}; {note_text}" if pending_note else note_text
            continue

        m = _DIRECTIVE_RE.match(stripped) if stripped.startswith("@") else None
        if stripped.startswith("@") and m is None:
            raise ScriptError(
                f"Line {lineno}: '@' must be followed by a directive name. To send text that starts "
                'with \'@\' to the board, write: @send "@text"',
                line=lineno,
            )
        name = m.group(1).lower() if m is not None else ""
        rest = (m.group(2) or "").strip() if m is not None else ""

        try:
            if m is None:
                command = raw_line.rstrip("\r\n").lstrip()
                add_step(WorkflowStep(command=command, wait_ms=defaults.wait_ms), lineno, True)
                continue

            if name in _STEP_MODIFIERS:
                if name == "wait" and not steps and cur is None:
                    # Legacy: @wait before any command sets the default wait.
                    if not rest:
                        raise ScriptError("expected '@wait <milliseconds>'.", line=lineno)
                    defaults.wait_ms = _parse_ms(rest, lineno, "wait")
                    continue
                if cur is None:
                    if name == "wait":
                        hint = " To pause without sending anything, use @sleep <ms>."
                    else:
                        hint = " To set it for all following commands, use @default."
                    raise ScriptError(
                        f"@{name} must come right after a command (it changes that command).{hint}",
                        line=lineno,
                    )
                if name in ("nocompare", "compare"):
                    if rest:
                        raise ScriptError(f"@{name} takes no value.", line=lineno)
                    cur.compare = name == "compare"
                    cur_explicit.add("compare")
                    continue
                if name == "expect":
                    cur.expects.append(_check_condition_line(rest, lineno, "@expect"))
                    continue
                if not rest:
                    example = {
                        "wait": "@wait 1000",
                        "until": '@until "Done"',
                        "idle": "@idle 300",
                        "timeout": "@timeout 60000",
                        "on_timeout": "@on_timeout continue",
                    }[name]
                    raise ScriptError(f"@{name} needs a value, e.g. {example}", line=lineno)
                if name in cur_explicit:
                    raise ScriptError(f"@{name} is set twice for the same command.", line=lineno)
                cur_explicit.add(name)
                cur_directive_lines[name] = lineno
                if name == "wait":
                    cur.wait_ms = _parse_ms(rest, lineno, "wait")
                elif name == "until":
                    cur.until = _check_condition_line(rest, lineno, "@until")
                elif name == "idle":
                    cur.idle_ms = _parse_ms(rest, lineno, "idle")
                    if cur.idle_ms == 0:
                        raise ScriptError("@idle must be greater than 0.", line=lineno)
                elif name == "timeout":
                    cur.timeout_ms = _parse_ms(rest, lineno, "timeout")
                    if cur.timeout_ms == 0:
                        raise ScriptError("@timeout must be greater than 0.", line=lineno)
                elif name == "on_timeout":
                    mode = rest.lower()
                    if mode == "abort":
                        mode = "stop"
                    if mode not in ON_TIMEOUT_MODES:
                        raise ScriptError(
                            f"@on_timeout must be one of: {', '.join(ON_TIMEOUT_MODES)}.", line=lineno
                        )
                    cur.on_timeout = mode
                continue

            if name == "default":
                finalize()
                parts = rest.split(None, 1)
                if not parts:
                    raise ScriptError(
                        "@default needs a setting, e.g. @default until \"> \"  or  @default timeout 5000",
                        line=lineno,
                    )
                key = parts[0].lower()
                value = parts[1].strip() if len(parts) > 1 else ""
                if key == "nocompare":
                    defaults.compare = False
                    continue
                if not value:
                    raise ScriptError(f"@default {key} needs a value.", line=lineno)
                off = value.lower() in ("off", "none")
                if key == "wait":
                    defaults.wait_ms = _parse_ms(value, lineno, "wait")
                    defaults.until = ""
                    defaults.idle_ms = 0
                elif key == "until":
                    defaults.until = "" if off else _check_condition_line(value, lineno, "@until")
                elif key == "idle":
                    defaults.idle_ms = 0 if off else _parse_ms(value, lineno, "idle")
                elif key == "timeout":
                    defaults.timeout_ms = 0 if off else _parse_ms(value, lineno, "timeout")
                elif key == "on_timeout":
                    mode = value.lower()
                    mode = "stop" if mode == "abort" else mode
                    if mode not in ON_TIMEOUT_MODES:
                        raise ScriptError(
                            f"@default on_timeout must be one of: {', '.join(ON_TIMEOUT_MODES)}.", line=lineno
                        )
                    defaults.on_timeout = mode
                elif key == "compare":
                    if value.lower() not in ("on", "off", "yes", "no", "true", "false"):
                        raise ScriptError("@default compare must be 'on' or 'off'.", line=lineno)
                    defaults.compare = value.lower() in ("on", "yes", "true")
                else:
                    raise ScriptError(
                        f"unknown @default setting '{key}'. "
                        "Use one of: wait, until, idle, timeout, on_timeout, compare.",
                        line=lineno,
                    )
                continue

            if name == "send":
                text = _unquote_text(rest) if rest else ""
                add_step(WorkflowStep(command=text, wait_ms=defaults.wait_ms), lineno, True)
                continue

            if name == "ctrl":
                key = rest.strip()
                if len(key) != 1 or not ("@" <= key.upper() <= "_"):
                    raise ScriptError("@ctrl needs one letter, e.g. @ctrl c  (sends Ctrl+C).", line=lineno)
                code = chr(ord(key.upper()) - 64)
                add_step(
                    WorkflowStep(command=code, wait_ms=defaults.wait_ms, line_ending=""),
                    lineno,
                    True,
                )
                continue

            if name in ("if", "elif"):
                cond = _check_condition_line(rest, lineno, f"@{name}")
                add_step(WorkflowStep(command="", kind=name, arg=cond), lineno, False)
                continue
            if name in ("else", "end", "break", "stop"):
                if rest:
                    raise ScriptError(f"@{name} takes no value.", line=lineno)
                add_step(WorkflowStep(command="", kind=name), lineno, False)
                continue
            if name == "endif" or name == "endrepeat":
                add_step(WorkflowStep(command="", kind="end"), lineno, False)
                continue
            if name == "repeat":
                if not rest:
                    raise ScriptError("@repeat needs a count, e.g. @repeat 10", line=lineno)
                try:
                    count = int(rest)
                    if count < 0 or count > MAX_REPEAT_COUNT:
                        raise ValueError
                except ValueError as exc:
                    raise ScriptError(
                        f"@repeat needs a whole number between 0 and {MAX_REPEAT_COUNT}.", line=lineno
                    ) from exc
                add_step(WorkflowStep(command="", kind="repeat", arg=str(count)), lineno, False)
                continue
            if name == "sleep":
                if not rest:
                    raise ScriptError("@sleep needs a duration, e.g. @sleep 2000", line=lineno)
                ms = _parse_ms(rest, lineno, "sleep")
                add_step(WorkflowStep(command="", kind="sleep", arg=str(ms)), lineno, False)
                continue
            if name in ("log", "echo"):
                add_step(WorkflowStep(command="", kind="log", arg=_unquote_text(rest)), lineno, False)
                continue
            if name == "fail":
                add_step(
                    WorkflowStep(command="", kind="fail", arg=_unquote_text(rest) or "Failed by script"),
                    lineno,
                    False,
                )
                continue
        except ScriptError as exc:
            if exc.line is None:
                exc.line = lineno
            raise ScriptError(f"Line {exc.line}: {exc.message}", line=exc.line) from None

        raise ScriptError(
            f"Line {lineno}: unknown directive '@{name}'. To send text that starts with '@' "
            f'to the board, write: @send "{stripped}"',
            line=lineno,
        )

    try:
        finalize()
    except ScriptError as exc:
        raise ScriptError(f"Line {exc.line}: {exc.message}", line=exc.line) from None

    if validate_blocks:
        try:
            compile_program(steps)
        except ScriptError as exc:
            line = step_lines[exc.step_index] if exc.step_index is not None else None
            prefix = f"Line {line}: " if line is not None else ""
            raise ScriptError(f"{prefix}{exc.message}", step_index=exc.step_index, line=line) from None

    return steps


def format_script_text(
    steps: list[WorkflowStep],
    default_wait_ms: int = DEFAULT_WAIT_MS,
) -> str:
    """Format WorkflowStep objects into an editable plain-text CLI script (round-trips)."""
    lines: list[str] = []
    depth = 0
    for step in steps:
        if step.kind in ("elif", "else", "end"):
            depth = max(0, depth - 1)
        indent = "  " * depth
        if step.note:
            for part in step.note.split("; "):
                lines.append(f"{indent}# {part}")
        lines.append(indent + step_display_text(step))
        if step.is_command:
            if step.uses_smart_wait:
                if step.until:
                    lines.append(f"{indent}@until {step.until}")
                if step.idle_ms:
                    lines.append(f"{indent}@idle {step.idle_ms}")
                if step.timeout_ms:
                    lines.append(f"{indent}@timeout {step.timeout_ms}")
                if step.on_timeout != "fail":
                    lines.append(f"{indent}@on_timeout {step.on_timeout}")
            elif step.wait_ms != default_wait_ms:
                lines.append(f"{indent}@wait {step.wait_ms}")
            for exp in step.expects:
                lines.append(f"{indent}@expect {exp}")
            if not step.compare:
                lines.append(f"{indent}@nocompare")
        if step.kind in ("if", "elif", "else", "repeat"):
            depth += 1
    return "\n".join(lines) + ("\n" if lines else "")


def step_depths(steps: list[WorkflowStep]) -> list[int]:
    """Indentation depth of each step (tolerates broken block structure)."""
    depths: list[int] = []
    depth = 0
    for step in steps:
        if step.kind in ("elif", "else", "end"):
            depth = max(0, depth - 1)
        depths.append(depth)
        if step.kind in ("if", "elif", "else", "repeat"):
            depth += 1
    return depths


def _step_signature(step: WorkflowStep) -> tuple[Any, ...]:
    d = step.to_dict()
    for key in ("expected_output", "has_baseline", "line_ending"):
        d.pop(key, None)
    return tuple(sorted((k, json.dumps(v)) for k, v in d.items()))


def script_matches_steps(script_text: str, steps: list[WorkflowStep]) -> bool:
    """True if ``script_text`` parses to exactly ``steps`` (ignoring baselines)."""
    try:
        parsed = parse_script_text(script_text)
    except ValueError:
        return False
    return [_step_signature(s) for s in parsed] == [_step_signature(s) for s in steps]


def carry_over_baselines(old_steps: list[WorkflowStep], new_steps: list[WorkflowStep]) -> None:
    """Copy expected outputs from old steps onto edited steps whose command is unchanged.

    Commands are aligned by sequence (not index), so inserting an @if block or a new
    command does not shift baselines onto the wrong steps.
    """
    def key(s: WorkflowStep) -> tuple[str, str]:
        return (s.kind, s.command if s.is_command else "")

    old_cmd_idx = [i for i, s in enumerate(old_steps) if s.is_command]
    new_cmd_idx = [i for i, s in enumerate(new_steps) if s.is_command]
    a = [key(old_steps[i]) for i in old_cmd_idx]
    b = [key(new_steps[i]) for i in new_cmd_idx]
    # Commands that are new in the edited script have no baseline yet: don't diff them
    # against an empty expected output until "Run on Good" captures one.
    for j in new_cmd_idx:
        new_steps[j].has_baseline = False
    matcher = difflib.SequenceMatcher(None, a, b, autojunk=False)
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag != "equal":
            continue
        for oi, nj in zip(range(i1, i2), range(j1, j2)):
            old = old_steps[old_cmd_idx[oi]]
            new = new_steps[new_cmd_idx[nj]]
            new.expected_output = old.expected_output
            new.has_baseline = old.has_baseline
            if new.line_ending is None:
                new.line_ending = old.line_ending


def summarize_steps(steps: list[WorkflowStep]) -> str:
    """e.g. '12 commands, 2 @if blocks, 1 @repeat loop'."""
    cmds = sum(1 for s in steps if s.is_command)
    ifs = sum(1 for s in steps if s.kind == "if")
    loops = sum(1 for s in steps if s.kind == "repeat")
    smart = sum(1 for s in steps if s.uses_smart_wait)
    parts = [f"{cmds} command{'s' if cmds != 1 else ''}"]
    if smart:
        parts.append(f"{smart} smart wait{'s' if smart != 1 else ''}")
    if ifs:
        parts.append(f"{ifs} @if block{'s' if ifs != 1 else ''}")
    if loops:
        parts.append(f"{loops} @repeat loop{'s' if loops != 1 else ''}")
    return ", ".join(parts)


def format_test_report(result: WorkflowTestResult) -> str:
    """Format a plain-text unit test report for a WorkflowTestResult."""
    status = "PASS" if result.passed else ("ABORTED" if result.aborted else "FAIL")
    skipped = f", {result.skipped_steps} skipped" if result.skipped_steps else ""
    lines = [
        f"# Workflow Unit Test Report: {result.workflow_name}",
        (
            f"# Result: {status} ({result.passed_steps}/{result.total_steps} steps passed, "
            f"{result.failed_steps} failed{skipped})"
        ),
    ]
    if result.aborted and result.abort_reason:
        lines.append(f"# Abort Reason: {result.abort_reason}")
    lines.append("")

    for step_res in result.step_results:
        if step_res.kind != COMMAND_KIND and not (step_res.kind == "fail" and not step_res.skipped):
            continue
        if step_res.skipped:
            lines.append(f"Step {step_res.step_index + 1}: [SKIP] `{step_res.command}` (not executed)")
            continue
        badge = "PASS" if step_res.passed else "FAIL"
        extra = "" if step_res.compared or step_res.kind != COMMAND_KIND else ", not compared to baseline"
        lines.append(
            f"Step {step_res.step_index + 1}: [{badge}] `{step_res.command}` ({step_res.duration_ms} ms{extra})"
        )
        if step_res.error:
            lines.append(f"  Error: {step_res.error}")
        if not step_res.passed and step_res.compared:
            diff_txt = format_unified_diff(
                step_res.expected_output,
                step_res.actual_output,
                good_label=f"Expected (Step {step_res.step_index + 1})",
                test_label=f"Actual (Step {step_res.step_index + 1})",
            )
            for dline in diff_txt.splitlines():
                lines.append(f"  {dline}")
            lines.append("")

    if result.trace:
        lines.append("")
        lines.append("# Run Trace")
        lines.extend(result.trace)

    return "\n".join(lines).rstrip() + "\n"


# ----------------------------------------------------------------------
# Recording
# ----------------------------------------------------------------------


@dataclass
class _ActiveRecord:
    command: str
    sent_time: float
    line_ending: str | None
    last_data_time: float | None = None
    output_chunks: list[str] = field(default_factory=list)


class SessionRecorder:
    """Records interactive CLI commands and per-command serial responses."""

    def __init__(
        self,
        line_ending: str = "\r\n",
        clock: Callable[[], float] = time.monotonic,
    ) -> None:
        self._default_line_ending = line_ending
        self._clock = clock
        self._recording = False
        self._preamble_chunks: list[str] = []
        self._full_chunks: list[str] = []
        self._records: list[_ActiveRecord] = []

    @property
    def is_recording(self) -> bool:
        return self._recording

    @property
    def command_count(self) -> int:
        return len(self._records)

    @property
    def commands(self) -> list[str]:
        return [r.command for r in self._records]

    def start(self, line_ending: str | None = None) -> None:
        if line_ending is not None:
            self._default_line_ending = line_ending
        self._recording = True
        self._preamble_chunks = []
        self._full_chunks = []
        self._records = []

    def _compute_wait_ms(self, rec: _ActiveRecord) -> int:
        if rec.last_data_time is None:
            raw_ms = DEFAULT_WAIT_MS
        else:
            elapsed_ms = int(max(0.0, rec.last_data_time - rec.sent_time) * 1000)
            raw_ms = elapsed_ms + RECORDED_SETTLE_MARGIN_MS
        return max(MIN_RECORDED_WAIT_MS, min(MAX_RECORDED_WAIT_MS, raw_ms))

    def record_command(self, command: str, line_ending: str | None = None) -> None:
        if not self._recording:
            return
        now = self._clock()
        self._records.append(
            _ActiveRecord(
                command=command,
                sent_time=now,
                line_ending=line_ending,
            )
        )

    def record_output(self, chunk: str) -> None:
        if not self._recording or not chunk:
            return
        self._full_chunks.append(chunk)
        if not self._records:
            self._preamble_chunks.append(chunk)
        else:
            latest = self._records[-1]
            latest.output_chunks.append(chunk)
            latest.last_data_time = self._clock()

    def stop(self) -> RecordedSession:
        self._recording = False
        steps = [
            WorkflowStep(
                command=rec.command,
                wait_ms=self._compute_wait_ms(rec),
                expected_output="".join(rec.output_chunks),
                line_ending=rec.line_ending,
                has_baseline=True,
            )
            for rec in self._records
        ]
        return RecordedSession(
            steps=steps,
            preamble_output="".join(self._preamble_chunks),
            full_output="".join(self._full_chunks),
            line_ending=self._default_line_ending,
        )


# ----------------------------------------------------------------------
# Runner
# ----------------------------------------------------------------------


RunMode = Literal["baseline", "test", "check"]


@dataclass
class _Exec:
    step_index: int
    started_at: float
    chunks: list[str] = field(default_factory=list)
    last_data_at: float | None = None
    match_at: float | None = None
    dirty: bool = True
    normalized: str = ""


def _preview(text: str, limit: int = 60) -> str:
    flat = normalize_output(text).strip().replace("\n", " ⏎ ")
    if len(flat) > limit:
        flat = flat[: limit - 1] + "…"
    return flat


class WorkflowRunner:
    """Deterministic, tick-driven state machine that executes a workflow script.

    The host calls ``start`` once, then ``feed_output`` for every chunk the board
    prints and ``tick`` periodically (e.g. every 40 ms); each returns a RunnerAction
    telling the host to send a command, keep waiting, or that the run completed.
    """

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self._clock = clock
        self._running = False
        self._workflow: Workflow | None = None
        self._program: Program | None = None
        self._mode: RunMode = "test"
        self._options: DiffOptions = DiffOptions()
        self._pc = 0
        self._phase: Literal["idle", "command", "sleep"] = "idle"
        self._exec: _Exec | None = None
        self._sleep_until = 0.0
        self._run_started_at = 0.0
        self._outputs: list[str | None] = []
        self._errors: list[str | None] = []
        self._durations: list[int] = []
        self._executed: list[bool] = []
        self._repeat_iter: dict[int, int] = {}
        self._last_output = ""
        self._last_timed_out = False
        self._full_chunks: list[str] = []
        self._trace: list[str] = []
        self._pending_messages: list[str] = []
        self._command_count = 0

    # -- public state ---------------------------------------------------

    @property
    def is_running(self) -> bool:
        return self._running

    @property
    def mode(self) -> RunMode:
        return self._mode

    @property
    def workflow(self) -> Workflow | None:
        return self._workflow

    @property
    def current_step_index(self) -> int:
        return self._pc

    @property
    def actual_outputs(self) -> list[str | None]:
        return list(self._outputs)

    @property
    def trace(self) -> list[str]:
        return list(self._trace)

    def next_wake_time(self) -> float | None:
        """Earliest time at which tick() could change state without new output."""
        if not self._running:
            return None
        if self._phase == "sleep":
            return self._sleep_until
        if self._phase != "command" or self._exec is None or self._workflow is None:
            return None
        step = self._workflow.steps[self._exec.step_index]
        ex = self._exec
        if not step.uses_smart_wait:
            return ex.started_at + step.wait_ms / 1000.0
        times = [ex.started_at + step.effective_timeout_ms / 1000.0]
        idle_ms = step.idle_ms or (UNTIL_SETTLE_MS if step.until else 0)
        quiet_from = ex.last_data_at if ex.last_data_at is not None else ex.started_at
        times.append(quiet_from + idle_ms / 1000.0)
        if ex.match_at is not None and not step.idle_ms:
            times.append(ex.match_at + UNTIL_SETTLE_MAX_MS / 1000.0)
        return min(times)

    # -- helpers --------------------------------------------------------

    def _now(self, now: float | None) -> float:
        return self._clock() if now is None else now

    def _log(self, now: float, text: str) -> None:
        self._trace.append(f"[{now - self._run_started_at:8.3f}s] {text}")

    def _take_messages(self) -> tuple[str, ...]:
        msgs = tuple(self._pending_messages)
        self._pending_messages = []
        return msgs

    def _line_ending_for(self, step: WorkflowStep) -> str:
        assert self._workflow is not None
        return step.line_ending if step.line_ending is not None else self._workflow.line_ending

    # -- lifecycle ------------------------------------------------------

    def start(
        self,
        workflow: Workflow,
        mode: RunMode,
        options: DiffOptions | None = None,
        now: float | None = None,
    ) -> RunnerAction:
        if not workflow.steps:
            raise ValueError("Workflow has no commands to run.")
        program = compile_program(workflow.steps)  # raises ScriptError on bad structure

        n = len(workflow.steps)
        self._workflow = workflow
        self._program = program
        self._mode = mode
        self._options = options or DiffOptions()
        self._running = True
        self._pc = 0
        self._phase = "idle"
        self._exec = None
        self._outputs = [None] * n
        self._errors = [None] * n
        self._durations = [0] * n
        self._executed = [False] * n
        self._repeat_iter = {}
        self._last_output = ""
        self._last_timed_out = False
        self._full_chunks = []
        self._trace = []
        self._pending_messages = []
        self._command_count = 0
        t = self._now(now)
        self._run_started_at = t
        self._log(t, f"Run started ({mode}) — {summarize_steps(workflow.steps)}")
        return self._advance(t)

    def feed_output(self, chunk: str, now: float | None = None) -> None:
        if not self._running or not chunk:
            return
        self._full_chunks.append(chunk)
        if self._phase == "command" and self._exec is not None:
            self._exec.chunks.append(chunk)
            self._exec.last_data_at = self._now(now)
            self._exec.dirty = True

    def tick(self, now: float | None = None) -> RunnerAction:
        if not self._running or self._workflow is None:
            return RunnerAction(kind="idle")
        t = self._now(now)

        if self._phase == "sleep":
            if t < self._sleep_until:
                remaining = self._sleep_until - t
                return RunnerAction(
                    kind="wait",
                    step_index=self._pc,
                    detail=f"sleeping · {remaining:.0f}s left" if remaining >= 1 else "sleeping",
                    messages=self._take_messages(),
                )
            self._phase = "idle"
            self._pc += 1
            return self._advance(t)

        if self._phase == "command" and self._exec is not None:
            return self._check_command(t)

        return self._advance(t)

    def abort(self, reason: str, now: float | None = None) -> RunnerAction:
        if not self._running or self._workflow is None:
            return RunnerAction(kind="idle")
        t = self._now(now)
        if self._phase == "command" and self._exec is not None:
            ex = self._exec
            idx = ex.step_index
            self._outputs[idx] = "".join(ex.chunks)
            self._durations[idx] = max(0, int(round((t - ex.started_at) * 1000.0)))
            self._errors[idx] = reason
            self._executed[idx] = True
        self._log(t, f"■ Aborted: {reason}")
        return self._finish(t, aborted=True, abort_reason=reason)

    # -- execution ------------------------------------------------------

    def _check_command(self, t: float) -> RunnerAction:
        assert self._workflow is not None and self._program is not None and self._exec is not None
        ex = self._exec
        idx = ex.step_index
        step = self._workflow.steps[idx]
        elapsed_ms = (t - ex.started_at) * 1000.0

        if not step.uses_smart_wait:
            if elapsed_ms < step.wait_ms:
                return RunnerAction(kind="wait", step_index=idx, messages=self._take_messages())
            return self._complete_command(t, timed_out=False, how=f"after {int(round(elapsed_ms))} ms (fixed wait)")

        until = self._program.until.get(idx)
        if until is not None and ex.match_at is None and ex.dirty:
            ex.normalized = normalize_output("".join(ex.chunks))
            ex.dirty = False
            if until.evaluate(ex.normalized, normalized=True):
                ex.match_at = t
        matched = until is None or ex.match_at is not None

        idle_ms = step.idle_ms or (UNTIL_SETTLE_MS if until is not None else 0)
        quiet_from = ex.last_data_at if ex.last_data_at is not None else ex.started_at
        quiet = (t - quiet_from) * 1000.0 >= idle_ms

        if matched and quiet:
            if until is not None:
                how = f"matched {step.until} after {int(round(elapsed_ms))} ms"
            else:
                how = f"output quiet for {step.idle_ms} ms (after {int(round(elapsed_ms))} ms)"
            return self._complete_command(t, timed_out=False, how=how)
        if (
            matched
            and until is not None
            and not step.idle_ms
            and ex.match_at is not None
            and (t - ex.match_at) * 1000.0 >= UNTIL_SETTLE_MAX_MS
        ):
            return self._complete_command(
                t, timed_out=False, how=f"matched {step.until} after {int(round(elapsed_ms))} ms (output still streaming)"
            )
        timeout_ms = step.effective_timeout_ms
        if elapsed_ms >= timeout_ms:
            return self._complete_command(t, timed_out=True, how="")

        if until is not None and ex.match_at is None:
            what = f"waiting for {step.until}"
        elif until is not None:
            what = "matched, collecting trailing output"
        else:
            what = f"waiting for output to go quiet ({step.idle_ms} ms)"
        detail = f"{what} · {elapsed_ms / 1000:.0f}s / {timeout_ms / 1000:.0f}s"
        return RunnerAction(kind="wait", step_index=idx, detail=detail, messages=self._take_messages())

    def _complete_command(self, t: float, timed_out: bool, how: str) -> RunnerAction:
        assert self._workflow is not None and self._program is not None and self._exec is not None
        ex = self._exec
        idx = ex.step_index
        step = self._workflow.steps[idx]
        output = "".join(ex.chunks)
        duration = max(0, int(round((t - ex.started_at) * 1000.0)))
        self._outputs[idx] = output
        self._durations[idx] = duration
        self._executed[idx] = True
        self._exec = None
        self._phase = "idle"
        self._last_output = output
        self._last_timed_out = timed_out

        errors: list[str] = []
        stop_run = False
        if timed_out:
            if step.until and ex.match_at is None:
                waiting_for = f"waiting for {step.until}"
            else:
                waiting_for = f"waiting for the output to go quiet for {step.idle_ms or UNTIL_SETTLE_MS} ms"
            msg = f"Timed out after {step.effective_timeout_ms} ms {waiting_for}"
            if step.on_timeout == "continue":
                self._log(t, f"  ⏱ step {idx + 1} timed out ({waiting_for}) — continuing (@on_timeout continue)")
            else:
                errors.append(msg)
                self._log(t, f"  ✗ step {idx + 1} {msg}")
                stop_run = step.on_timeout == "stop"
        else:
            self._log(t, f"  ✓ step {idx + 1} finished: {how}")

        preview = _preview(output)
        self._log(t, f"    output: {preview!r}" if preview else "    output: (nothing)")

        normalized = normalize_output(output)
        for cond in self._program.expects.get(idx, ()):
            if cond.evaluate(normalized, timed_out, normalized=True):
                self._log(t, f"    ✓ @expect {cond.source}")
            else:
                errors.append(f"@expect {cond.source} failed")
                self._log(t, f"    ✗ @expect {cond.source} — not satisfied")

        self._errors[idx] = "; ".join(errors) if errors else None

        if stop_run:
            self._log(t, "■ Stopping run (@on_timeout stop)")
            return self._finish(t)
        self._pc = idx + 1
        return self._advance(t)

    def _enter_branch_chain(self, b: int, t: float) -> None:
        """Jump into an if-chain at branch ``b`` after the previous condition was false."""
        assert self._workflow is not None and self._program is not None
        steps = self._workflow.steps
        while True:
            kind = steps[b].kind
            self._executed[b] = True
            if kind == "elif":
                cond = self._program.conditions[b]
                ok = cond.evaluate(self._last_output, self._last_timed_out)
                self._log(t, f"@elif {cond.source} → {'TRUE, running this branch' if ok else 'false'}")
                if ok:
                    self._pc = b + 1
                    return
                b = self._program.next_branch[b]
                continue
            if kind == "else":
                self._log(t, "@else → running this branch")
            self._pc = b + 1  # else body, or past @end
            return

    def _advance(self, t: float) -> RunnerAction:
        """Run control steps until a command is sent, a sleep starts, or the script ends."""
        assert self._workflow is not None and self._program is not None
        steps = self._workflow.steps
        prog = self._program
        ops = 0

        while self._pc < len(steps):
            ops += 1
            if ops > MAX_CONTROL_OPS_PER_TICK:
                self._log(t, "■ Aborted: script looped without sending a command or sleeping")
                return self._finish(t, aborted=True, abort_reason="Script loop never sends a command")
            idx = self._pc
            step = steps[idx]
            kind = step.kind

            if kind == COMMAND_KIND:
                self._phase = "command"
                self._exec = _Exec(step_index=idx, started_at=t)
                self._command_count += 1
                shown = step_display_text(step)
                self._log(t, f"▶ step {idx + 1}: send `{shown}` ({describe_wait_long(step)})")
                return RunnerAction(
                    kind="send",
                    step_index=idx,
                    command=step.command,
                    line_ending=self._line_ending_for(step),
                    messages=self._take_messages(),
                )

            if kind not in ("elif", "else"):
                self._executed[idx] = True

            if kind == "if":
                cond = prog.conditions[idx]
                ok = cond.evaluate(self._last_output, self._last_timed_out)
                self._log(t, f"@if {cond.source} → {'TRUE, running this branch' if ok else 'false'}")
                if ok:
                    self._pc = idx + 1
                else:
                    self._enter_branch_chain(prog.next_branch[idx], t)
            elif kind in ("elif", "else"):
                # Reached by finishing the previous branch's body: skip to after @end.
                self._pc = prog.chain_end[idx] + 1
            elif kind == "end":
                start = prog.loop_start.get(idx)
                if start is None:
                    self._pc = idx + 1
                else:
                    total = prog.numbers[start]
                    it = self._repeat_iter.get(start, 1) + 1
                    if it <= total:
                        self._repeat_iter[start] = it
                        self._log(t, f"@repeat iteration {it}/{total}")
                        self._pc = start + 1
                    else:
                        self._log(t, f"@repeat finished ({total} iteration{'s' if total != 1 else ''})")
                        self._pc = idx + 1
            elif kind == "repeat":
                total = prog.numbers[idx]
                if total <= 0:
                    self._log(t, "@repeat 0 → skipping loop")
                    self._pc = prog.loop_end[idx] + 1
                else:
                    self._repeat_iter[idx] = 1
                    self._log(t, f"@repeat iteration 1/{total}")
                    self._pc = idx + 1
            elif kind == "break":
                target = prog.break_target[idx]
                self._log(t, "@break → leaving loop")
                self._pc = target + 1
            elif kind == "sleep":
                ms = prog.numbers[idx]
                self._log(t, f"@sleep {ms} ms")
                self._phase = "sleep"
                self._sleep_until = t + ms / 1000.0
                self._durations[idx] = ms
                return RunnerAction(kind="wait", step_index=idx, detail="sleeping", messages=self._take_messages())
            elif kind == "log":
                self._log(t, f"@log {step.arg}")
                self._pending_messages.append(step.arg)
                self._pc = idx + 1
            elif kind == "fail":
                self._errors[idx] = step.arg or "Failed by script"
                self._log(t, f"✗ @fail {step.arg} — stopping run")
                self._pending_messages.append(f"FAIL: {step.arg}")
                return self._finish(t)
            elif kind == "stop":
                self._log(t, "■ @stop — ending run early")
                return self._finish(t)
            else:  # pragma: no cover - compile_program rejects unknown kinds
                self._pc = idx + 1

        return self._finish(t)

    def _finish(self, t: float, aborted: bool = False, abort_reason: str = "") -> RunnerAction:
        assert self._workflow is not None
        self._running = False
        self._phase = "idle"
        self._exec = None
        wf = self._workflow
        record = RunRecord(
            outputs=tuple(self._outputs),
            errors=tuple(self._errors),
            durations=tuple(self._durations),
            executed=tuple(self._executed),
            full_log="".join(self._full_chunks),
            trace=tuple(self._trace),
            aborted=aborted,
            abort_reason=abort_reason,
        )
        checks = record.check_failures
        self._log(
            t,
            f"Run finished: {self._command_count} command(s) sent"
            + (f", {checks} check(s) failed" if checks else "")
            + (f" — aborted ({abort_reason})" if aborted else ""),
        )
        record = replace(record, trace=tuple(self._trace))
        messages = self._take_messages()

        if self._mode == "baseline":
            if aborted:
                return RunnerAction(
                    kind="complete",
                    captured_steps=None,
                    captured_full_log=record.full_log,
                    record=record,
                    messages=messages,
                )
            captured_steps: list[WorkflowStep] = []
            for idx, s in enumerate(wf.steps):
                if s.is_command and self._executed[idx]:
                    captured_steps.append(
                        s.copy(expected_output=self._outputs[idx] or "", has_baseline=True)
                    )
                elif s.is_command:
                    # Not run this time (other branch): keep any earlier baseline.
                    keep = step_has_baseline(s, wf) and (s.has_baseline is True or bool(s.expected_output))
                    captured_steps.append(s.copy(has_baseline=keep))
                else:
                    captured_steps.append(s.copy())
            return RunnerAction(
                kind="complete",
                captured_steps=captured_steps,
                captured_full_log=record.full_log,
                record=record,
                messages=messages,
            )

        result = evaluate_run(
            wf,
            record,
            options=self._options,
            compare_baseline=self._mode == "test",
        )
        return RunnerAction(kind="complete", result=result, record=record, messages=messages)


# ----------------------------------------------------------------------
# Dry run (simulate a script without a board)
# ----------------------------------------------------------------------


@dataclass(frozen=True)
class DryRunPrompt:
    """The simulated board is being asked to reply to this command."""

    step_index: int
    command: str
    wait_description: str


class DryRunSession:
    """Step through a script with typed-in board replies, using a simulated clock.

    Each reply is delivered instantly; time then jumps forward exactly as the real
    runner would wait (fixed wait, until-match + settle, idle, or timeout).
    """

    def __init__(self, workflow: Workflow) -> None:
        self.workflow = workflow
        self._now = 0.0
        self.runner = WorkflowRunner(clock=lambda: self._now)
        self.result: WorkflowTestResult | None = None
        self.messages: list[str] = []
        self.prompt: DryRunPrompt | None = None

    @property
    def finished(self) -> bool:
        return self.result is not None

    @property
    def trace(self) -> list[str]:
        if self.result is not None:
            return list(self.result.trace)
        return self.runner.trace

    def start(self) -> DryRunPrompt | None:
        action = self.runner.start(self.workflow, mode="check", now=self._now)
        return self._handle(action)

    def reply(self, text: str) -> DryRunPrompt | None:
        """Deliver ``text`` as the board's reply to the current prompt ('' = silence)."""
        if self.result is not None:
            return None
        self._now += 0.001
        if text:
            self.runner.feed_output(text, now=self._now)
        return self._handle(self.runner.tick(self._now))

    def stop(self) -> None:
        if self.result is None:
            action = self.runner.abort("Dry run stopped", now=self._now)
            self._handle(action)

    def _handle(self, action: RunnerAction) -> DryRunPrompt | None:
        guard = 0
        while True:
            guard += 1
            self.messages.extend(action.messages)
            if action.kind == "complete":
                self.result = action.result
                self.prompt = None
                return None
            if action.kind == "send":
                step = self.workflow.steps[action.step_index]
                self.prompt = DryRunPrompt(
                    step_index=action.step_index,
                    command=step_display_text(step),
                    wait_description=describe_wait_long(step),
                )
                return self.prompt
            if action.kind == "idle" or guard > 1_000_000:
                self.prompt = None
                return None
            # "wait": jump the simulated clock to the next moment something can change.
            wake = self.runner.next_wake_time()
            self._now = max(self._now + 0.001, wake if wake is not None else self._now + 0.05)
            action = self.runner.tick(self._now)


# ----------------------------------------------------------------------
# Persistence
# ----------------------------------------------------------------------


def default_workflows_path() -> Path:
    """Return the default persistent workflows JSON path."""
    appdata = os.environ.get("APPDATA")
    if appdata:
        return Path(appdata) / "COMBoardDiff" / "workflows.json"
    return Path.home() / ".comboarddiff" / "workflows.json"


class WorkflowStore:
    """Persistent JSON storage for custom workflows."""

    def __init__(self, path: Path | None = None) -> None:
        self.path = path or default_workflows_path()

    def load_all(self) -> list[Workflow]:
        if not self.path.exists():
            return []
        raw = json.loads(self.path.read_text(encoding="utf-8"))
        items = raw.get("workflows", []) if isinstance(raw, dict) else []
        return [Workflow.from_dict(item) for item in items if isinstance(item, dict)]

    def save_all(self, workflows: list[Workflow]) -> None:
        self.path.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema_version": WORKFLOW_SCHEMA_VERSION,
            "workflows": [wf.to_dict() for wf in workflows],
        }
        fd, tmp_name = tempfile.mkstemp(
            dir=str(self.path.parent),
            prefix="workflows_",
            suffix=".tmp",
        )
        try:
            with os.fdopen(fd, "w", encoding="utf-8") as fh:
                json.dump(payload, fh, indent=2)
            os.replace(tmp_name, self.path)
        except Exception:
            try:
                os.unlink(tmp_name)
            except OSError:
                pass
            raise

    def upsert(self, workflow: Workflow) -> list[Workflow]:
        workflows = self.load_all()
        workflow.updated_at = _utc_now_iso()
        for idx, existing in enumerate(workflows):
            if existing.id == workflow.id:
                workflows[idx] = workflow
                break
        else:
            workflows.append(workflow)
        self.save_all(workflows)
        return workflows

    def delete(self, workflow_id: str) -> list[Workflow]:
        workflows = [wf for wf in self.load_all() if wf.id != workflow_id]
        self.save_all(workflows)
        return workflows

    def export_workflow(self, workflow: Workflow, dest: Path) -> None:
        dest.parent.mkdir(parents=True, exist_ok=True)
        payload = {
            "schema_version": WORKFLOW_SCHEMA_VERSION,
            "workflow": workflow.to_dict(),
        }
        dest.write_text(json.dumps(payload, indent=2), encoding="utf-8")

    def import_workflow(self, src: Path) -> Workflow:
        raw = json.loads(src.read_text(encoding="utf-8"))
        if isinstance(raw, dict) and isinstance(raw.get("workflow"), dict):
            return Workflow.from_dict(raw["workflow"])
        if isinstance(raw, dict) and "steps" in raw:
            return Workflow.from_dict(raw)
        raise ValueError("Invalid workflow JSON format.")
