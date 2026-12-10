"""Pure-Python workflow, script, recording, replay, and unit-test engine."""

from __future__ import annotations

from dataclasses import dataclass, field
from datetime import datetime, timezone
import json
import os
from pathlib import Path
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


DEFAULT_WAIT_MS = 500
MIN_RECORDED_WAIT_MS = 300
MAX_RECORDED_WAIT_MS = 10000
RECORDED_SETTLE_MARGIN_MS = 250
WORKFLOW_SCHEMA_VERSION = 1


def _utc_now_iso() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="seconds")


@dataclass
class WorkflowStep:
    """A single CLI command step and its expected board output."""

    command: str
    wait_ms: int = DEFAULT_WAIT_MS
    expected_output: str = ""
    line_ending: str | None = None
    note: str = ""

    def to_dict(self) -> dict[str, Any]:
        return {
            "command": self.command,
            "wait_ms": max(0, int(self.wait_ms)),
            "expected_output": self.expected_output,
            "line_ending": self.line_ending,
            "note": self.note,
        }

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> WorkflowStep:
        raw_wait = data.get("wait_ms", DEFAULT_WAIT_MS)
        try:
            wait_ms = max(0, int(raw_wait))
        except (TypeError, ValueError):
            wait_ms = DEFAULT_WAIT_MS
        line_ending = data.get("line_ending")
        if line_ending is not None:
            line_ending = str(line_ending)
        return cls(
            command=str(data.get("command", "")),
            wait_ms=wait_ms,
            expected_output=str(data.get("expected_output", "")),
            line_ending=line_ending,
            note=str(data.get("note", "")),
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

    @property
    def has_baseline(self) -> bool:
        return (
            self.baseline_captured
            or bool(self.known_good_log)
            or any(bool(s.expected_output) for s in self.steps)
        )

    def combined_expected_output(self) -> str:
        return "".join(s.expected_output for s in self.steps)

    def to_dict(self) -> dict[str, Any]:
        return {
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
        )

    def clone(self, new_name: str | None = None) -> Workflow:
        now = _utc_now_iso()
        return Workflow(
            id=uuid.uuid4().hex[:12],
            name=new_name if new_name is not None else self.name,
            steps=[
                WorkflowStep(
                    command=s.command,
                    wait_ms=s.wait_ms,
                    expected_output=s.expected_output,
                    line_ending=s.line_ending,
                    note=s.note,
                )
                for s in self.steps
            ],
            description=self.description,
            line_ending=self.line_ending,
            known_good_log=self.known_good_log,
            baseline_captured=self.baseline_captured,
            created_at=now,
            updated_at=now,
        )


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
        copied_steps = [
            WorkflowStep(
                command=s.command,
                wait_ms=s.wait_ms,
                expected_output=s.expected_output,
                line_ending=s.line_ending,
                note=s.note,
            )
            for s in self.steps
        ]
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
) -> StepTestResult:
    """Compare one step's actual board output against its known-good expected output."""
    opts = options or DiffOptions()
    diff_result = compute_side_by_side_diff(expected_output, actual_output, opts)

    expected_lines = _filtered_lines(expected_output, opts)
    actual_lines = _filtered_lines(actual_output, opts)

    if error is not None:
        passed = False
    elif not expected_lines and not actual_lines:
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
    )


def evaluate_workflow_results(
    workflow: Workflow,
    actual_outputs: list[str],
    options: DiffOptions | None = None,
    step_durations: list[int] | None = None,
    step_errors: list[str | None] | None = None,
    aborted: bool = False,
    abort_reason: str = "",
) -> WorkflowTestResult:
    """Evaluate all steps of a workflow against captured actual outputs."""
    opts = options or DiffOptions()
    durations = step_durations or []
    errors = step_errors or []

    step_results: list[StepTestResult] = []
    for idx, step in enumerate(workflow.steps):
        if idx < len(actual_outputs):
            actual = actual_outputs[idx]
            err = errors[idx] if idx < len(errors) else None
        else:
            actual = ""
            err = abort_reason or "Not executed (aborted)"
        dur = durations[idx] if idx < len(durations) else 0
        step_results.append(
            evaluate_step(
                step_index=idx,
                command=step.command,
                expected_output=step.expected_output,
                actual_output=actual,
                options=opts,
                duration_ms=dur,
                error=err,
            )
        )

    full_expected_log = (
        workflow.known_good_log
        if workflow.known_good_log
        else workflow.combined_expected_output()
    )
    full_actual_log = "".join(actual_outputs)
    full_diff = compute_side_by_side_diff(full_expected_log, full_actual_log, opts)

    passed_steps = sum(1 for r in step_results if r.passed)
    failed_steps = len(step_results) - passed_steps
    passed = (not aborted) and (len(step_results) > 0) and (failed_steps == 0)

    return WorkflowTestResult(
        workflow_name=workflow.name,
        step_results=step_results,
        full_expected_log=full_expected_log,
        full_actual_log=full_actual_log,
        full_diff=full_diff,
        passed_steps=passed_steps,
        failed_steps=failed_steps,
        total_steps=len(step_results),
        passed=passed,
        aborted=aborted,
        abort_reason=abort_reason,
    )


def parse_script_text(
    script_text: str,
    default_wait_ms: int = DEFAULT_WAIT_MS,
) -> list[WorkflowStep]:
    """Parse a plain-text CLI script into WorkflowStep objects.

    Supports:
    - Blank lines (ignored)
    - `# comment` (attached as `note` to the following command)
    - `@wait <ms>` (sets wait_ms for the preceding command, or default if before any command)
    """
    steps: list[WorkflowStep] = []
    current_wait = max(0, int(default_wait_ms))
    pending_note = ""

    for lineno, raw_line in enumerate(script_text.splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped:
            continue
        if stripped.startswith("#"):
            note_text = stripped.lstrip("#").strip()
            pending_note = f"{pending_note}; {note_text}" if pending_note else note_text
            continue
        if stripped.lower().startswith("@wait"):
            parts = stripped.split(None, 1)
            if len(parts) != 2:
                raise ValueError(f"Line {lineno}: expected '@wait <milliseconds>'.")
            try:
                wait_val = int(parts[1].strip())
                if wait_val < 0:
                    raise ValueError
            except ValueError as exc:
                raise ValueError(
                    f"Line {lineno}: invalid wait duration '{parts[1].strip()}'."
                ) from exc
            if steps:
                steps[-1].wait_ms = wait_val
            else:
                current_wait = wait_val
            continue

        steps.append(
            WorkflowStep(
                command=raw_line.rstrip("\r\n"),
                wait_ms=current_wait,
                note=pending_note,
            )
        )
        pending_note = ""

    return steps


def format_script_text(
    steps: list[WorkflowStep],
    default_wait_ms: int = DEFAULT_WAIT_MS,
) -> str:
    """Format WorkflowStep objects into an editable plain-text CLI script."""
    lines: list[str] = []
    for step in steps:
        if step.note:
            lines.append(f"# {step.note}")
        lines.append(step.command)
        if step.wait_ms != default_wait_ms:
            lines.append(f"@wait {step.wait_ms}")
    return "\n".join(lines) + ("\n" if lines else "")


def format_test_report(result: WorkflowTestResult) -> str:
    """Format a plain-text unit test report for a WorkflowTestResult."""
    status = "PASS" if result.passed else ("ABORTED" if result.aborted else "FAIL")
    lines = [
        f"# Workflow Unit Test Report: {result.workflow_name}",
        (
            f"# Result: {status} ({result.passed_steps}/{result.total_steps} steps passed, "
            f"{result.failed_steps} failed)"
        ),
    ]
    if result.aborted and result.abort_reason:
        lines.append(f"# Abort Reason: {result.abort_reason}")
    lines.append("")

    for step_res in result.step_results:
        badge = "PASS" if step_res.passed else "FAIL"
        lines.append(
            f"Step {step_res.step_index + 1}: [{badge}] `{step_res.command}` ({step_res.duration_ms} ms)"
        )
        if step_res.error:
            lines.append(f"  Error: {step_res.error}")
        if not step_res.passed:
            diff_txt = format_unified_diff(
                step_res.expected_output,
                step_res.actual_output,
                good_label=f"Expected (Step {step_res.step_index + 1})",
                test_label=f"Actual (Step {step_res.step_index + 1})",
            )
            for dline in diff_txt.splitlines():
                lines.append(f"  {dline}")
            lines.append("")

    return "\n".join(lines).rstrip() + "\n"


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
            )
            for rec in self._records
        ]
        return RecordedSession(
            steps=steps,
            preamble_output="".join(self._preamble_chunks),
            full_output="".join(self._full_chunks),
            line_ending=self._default_line_ending,
        )


class WorkflowRunner:
    """Deterministic state machine for executing a workflow step-by-step."""

    def __init__(self, clock: Callable[[], float] = time.monotonic) -> None:
        self._clock = clock
        self._running = False
        self._workflow: Workflow | None = None
        self._mode: Literal["baseline", "test"] = "test"
        self._options: DiffOptions = DiffOptions()
        self._step_index = 0
        self._step_started_at = 0.0
        self._current_chunks: list[str] = []
        self._actual_outputs: list[str] = []
        self._step_durations: list[int] = []
        self._step_errors: list[str | None] = []

    @property
    def is_running(self) -> bool:
        return self._running

    @property
    def mode(self) -> Literal["baseline", "test"]:
        return self._mode

    @property
    def workflow(self) -> Workflow | None:
        return self._workflow

    @property
    def current_step_index(self) -> int:
        return self._step_index

    @property
    def actual_outputs(self) -> list[str]:
        return list(self._actual_outputs)

    def start(
        self,
        workflow: Workflow,
        mode: Literal["baseline", "test"],
        options: DiffOptions | None = None,
        now: float | None = None,
    ) -> RunnerAction:
        if not workflow.steps:
            raise ValueError("Workflow has no commands to run.")

        self._workflow = workflow
        self._mode = mode
        self._options = options or DiffOptions()
        self._running = True
        self._step_index = 0
        self._step_started_at = self._clock() if now is None else now
        self._current_chunks = []
        self._actual_outputs = []
        self._step_durations = []
        self._step_errors = []

        step0 = workflow.steps[0]
        eol = step0.line_ending if step0.line_ending is not None else workflow.line_ending
        return RunnerAction(
            kind="send",
            step_index=0,
            command=step0.command,
            line_ending=eol,
        )

    def feed_output(self, chunk: str) -> None:
        if self._running and chunk:
            self._current_chunks.append(chunk)

    def tick(self, now: float | None = None) -> RunnerAction:
        if not self._running or self._workflow is None:
            return RunnerAction(kind="idle")

        current_time = self._clock() if now is None else now
        step = self._workflow.steps[self._step_index]
        elapsed_ms = (current_time - self._step_started_at) * 1000.0
        if elapsed_ms < step.wait_ms:
            return RunnerAction(kind="wait", step_index=self._step_index)

        self._actual_outputs.append("".join(self._current_chunks))
        self._step_durations.append(max(0, int(round(elapsed_ms))))
        self._step_errors.append(None)

        self._step_index += 1
        if self._step_index < len(self._workflow.steps):
            self._current_chunks = []
            self._step_started_at = current_time
            next_step = self._workflow.steps[self._step_index]
            eol = (
                next_step.line_ending
                if next_step.line_ending is not None
                else self._workflow.line_ending
            )
            return RunnerAction(
                kind="send",
                step_index=self._step_index,
                command=next_step.command,
                line_ending=eol,
            )

        self._running = False
        full_log = "".join(self._actual_outputs)
        if self._mode == "baseline":
            captured_steps = [
                WorkflowStep(
                    command=s.command,
                    wait_ms=s.wait_ms,
                    expected_output=self._actual_outputs[idx],
                    line_ending=s.line_ending,
                    note=s.note,
                )
                for idx, s in enumerate(self._workflow.steps)
            ]
            return RunnerAction(
                kind="complete",
                captured_steps=captured_steps,
                captured_full_log=full_log,
            )

        result = evaluate_workflow_results(
            self._workflow,
            self._actual_outputs,
            options=self._options,
            step_durations=self._step_durations,
            step_errors=self._step_errors,
        )
        return RunnerAction(kind="complete", result=result)

    def abort(self, reason: str, now: float | None = None) -> RunnerAction:
        if not self._running or self._workflow is None:
            return RunnerAction(kind="idle")

        current_time = self._clock() if now is None else now
        elapsed_ms = max(0, int(round((current_time - self._step_started_at) * 1000.0)))
        self._actual_outputs.append("".join(self._current_chunks))
        self._step_durations.append(elapsed_ms)
        self._step_errors.append(reason)
        self._running = False

        if self._mode == "baseline":
            return RunnerAction(
                kind="complete",
                captured_steps=None,
                captured_full_log="".join(self._actual_outputs),
            )

        result = evaluate_workflow_results(
            self._workflow,
            self._actual_outputs,
            options=self._options,
            step_durations=self._step_durations,
            step_errors=self._step_errors,
            aborted=True,
            abort_reason=reason,
        )
        return RunnerAction(kind="complete", result=result)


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
