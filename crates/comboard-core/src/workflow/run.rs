//! Running workflows: results and evaluation, the text report, the interactive
//! recorder, the tick-driven runner and the board-less dry run.

use std::collections::HashMap;

use serde::Serialize;

use super::model::*;
use super::script::*;
use crate::conditions::{Condition, normalize_output};
use crate::diff::{DiffOptions, DiffResult, compute_side_by_side_diff, format_unified_diff, split_log_lines};
use crate::pytext;

// ----------------------------------------------------------------------
// Results
// ----------------------------------------------------------------------

/// Result for a single workflow step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepTestResult {
    pub step_index: usize,
    pub command: String,
    pub expected_output: String,
    pub actual_output: String,
    pub passed: bool,
    pub diff_result: DiffResult,
    pub duration_ms: i64,
    pub error: Option<String>,
    /// Not executed (branch not taken / run stopped early).
    pub skipped: bool,
    pub kind: String,
    /// Whether the output was diffed against the baseline.
    pub compared: bool,
}

impl StepTestResult {
    /// Whether this step counts towards the passed/failed totals.
    pub fn counted(&self) -> bool {
        !self.skipped && (self.kind == COMMAND_KIND || self.kind == "fail")
    }
}

/// Aggregated result across all steps of a workflow.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkflowTestResult {
    pub workflow_name: String,
    pub step_results: Vec<StepTestResult>,
    pub full_expected_log: String,
    pub full_actual_log: String,
    pub full_diff: DiffResult,
    pub passed_steps: usize,
    pub failed_steps: usize,
    pub total_steps: usize,
    pub passed: bool,
    pub aborted: bool,
    pub abort_reason: String,
    pub skipped_steps: usize,
    pub trace: Vec<String>,
}

/// Everything a run observed, kept so results can be re-evaluated (e.g. new diff filters).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunRecord {
    /// Per step: output of its last execution; None = never ran.
    pub outputs: Vec<Option<String>>,
    pub errors: Vec<Option<String>>,
    pub durations: Vec<i64>,
    pub executed: Vec<bool>,
    pub full_log: String,
    pub trace: Vec<String>,
    pub aborted: bool,
    pub abort_reason: String,
}

impl RunRecord {
    pub fn check_failures(&self) -> usize {
        self.errors.iter().filter(|e| e.as_deref().is_some_and(|s| !s.is_empty())).count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ActionKind {
    Idle,
    Send,
    Wait,
    Complete,
}

/// What the host should do next (returned by `start` / `tick` / `abort`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunnerAction {
    pub kind: ActionKind,
    pub step_index: Option<usize>,
    pub command: String,
    pub line_ending: String,
    pub result: Option<WorkflowTestResult>,
    pub captured_steps: Option<Vec<WorkflowStep>>,
    pub captured_full_log: String,
    /// Human-readable wait status, e.g. `waiting for "DONE" · 3s / 60s`.
    pub detail: String,
    /// `@log` messages emitted since the last action.
    pub messages: Vec<String>,
    pub record: Option<RunRecord>,
}

impl RunnerAction {
    fn new(kind: ActionKind) -> Self {
        Self {
            kind,
            step_index: None,
            command: String::new(),
            line_ending: "\r\n".into(),
            result: None,
            captured_steps: None,
            captured_full_log: String::new(),
            detail: String::new(),
            messages: Vec::new(),
            record: None,
        }
    }

    fn idle() -> Self {
        Self::new(ActionKind::Idle)
    }

    fn wait(step_index: usize, detail: String, messages: Vec<String>) -> Self {
        Self { step_index: Some(step_index), detail, messages, ..Self::new(ActionKind::Wait) }
    }
}

fn filtered_lines(text: &str, opts: &DiffOptions) -> Vec<String> {
    let mut lines = split_log_lines(text, opts.strip_ansi);
    if opts.ignore_blank_lines {
        lines.retain(|l| !pytext::strip(l).is_empty());
    }
    lines
}

/// Compare one step's output against its Known-Good expected output.
///
/// With `compare = false` the output is not diffed; the step passes unless it has an
/// error (timeout, failed `@expect`, ...).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_step(
    step_index: usize,
    command: &str,
    expected_output: &str,
    actual_output: &str,
    opts: &DiffOptions,
    duration_ms: i64,
    error: Option<String>,
    compare: bool,
) -> StepTestResult {
    let diff_result = compute_side_by_side_diff(expected_output, actual_output, opts);
    let passed = if error.is_some() {
        false
    } else if !compare || (filtered_lines(expected_output, opts).is_empty() && filtered_lines(actual_output, opts).is_empty()) {
        true
    } else {
        diff_result.stats.is_identical
    };
    StepTestResult {
        step_index,
        command: command.into(),
        expected_output: expected_output.into(),
        actual_output: actual_output.into(),
        passed,
        diff_result,
        duration_ms,
        error,
        skipped: false,
        kind: COMMAND_KIND.into(),
        compared: compare,
    }
}

/// Evaluate a run record against the workflow's Known-Good baseline and script checks.
pub fn evaluate_run(workflow: &Workflow, record: &RunRecord, opts: &DiffOptions, compare_baseline: bool) -> WorkflowTestResult {
    let empty_diff = compute_side_by_side_diff("", "", opts);
    let mut step_results = Vec::with_capacity(workflow.steps.len());
    for (idx, step) in workflow.steps.iter().enumerate() {
        let executed = record.executed.get(idx).copied().unwrap_or(false);
        let output = record.outputs.get(idx).cloned().flatten();
        let err = record.errors.get(idx).cloned().flatten();
        let dur = record.durations.get(idx).copied().unwrap_or(0);
        let label = if step.is_command() { step.command.clone() } else { step_display_text(step) };
        if !step.is_command() {
            step_results.push(StepTestResult {
                step_index: idx,
                command: label,
                expected_output: String::new(),
                actual_output: String::new(),
                passed: !(executed && step.kind == "fail"),
                diff_result: empty_diff.clone(),
                duration_ms: dur,
                error: if executed { err } else { None },
                skipped: !executed,
                kind: step.kind.clone(),
                compared: false,
            });
            continue;
        }
        if !executed {
            step_results.push(StepTestResult {
                step_index: idx,
                command: label,
                expected_output: step.expected_output.clone(),
                actual_output: String::new(),
                passed: true,
                diff_result: empty_diff.clone(),
                duration_ms: 0,
                error: None,
                skipped: true,
                kind: COMMAND_KIND.into(),
                compared: false,
            });
            continue;
        }
        let compare = compare_baseline && step.compare && step_has_baseline(step, workflow);
        step_results.push(evaluate_step(
            idx,
            &label,
            &step.expected_output,
            output.as_deref().unwrap_or(""),
            opts,
            dur,
            err,
            compare,
        ));
    }
    let full_expected_log =
        if workflow.known_good_log.is_empty() { workflow.combined_expected_output() } else { workflow.known_good_log.clone() };
    let full_diff = compute_side_by_side_diff(&full_expected_log, &record.full_log, opts);
    let counted: Vec<&StepTestResult> = step_results.iter().filter(|r| r.counted()).collect();
    let passed_steps = counted.iter().filter(|r| r.passed).count();
    let failed_steps = counted.len() - passed_steps;
    let total_steps = counted.len();
    let skipped_steps = step_results.iter().filter(|r| r.skipped && r.kind == COMMAND_KIND).count();
    let passed = !record.aborted && !step_results.is_empty() && failed_steps == 0;
    WorkflowTestResult {
        workflow_name: workflow.name.clone(),
        step_results,
        full_expected_log,
        full_actual_log: record.full_log.clone(),
        full_diff,
        passed_steps,
        failed_steps,
        total_steps,
        passed,
        aborted: record.aborted,
        abort_reason: record.abort_reason.clone(),
        skipped_steps,
        trace: record.trace.clone(),
    }
}

/// Evaluate captured outputs by step index (`None` = skipped). Steps beyond the end of
/// `actual_outputs` are failed as "Not executed (aborted)".
pub fn evaluate_workflow_results(
    workflow: &Workflow,
    actual_outputs: &[Option<String>],
    opts: &DiffOptions,
    step_durations: &[i64],
    step_errors: &[Option<String>],
    aborted: bool,
    abort_reason: &str,
) -> WorkflowTestResult {
    let n = workflow.steps.len();
    let mut outputs = Vec::with_capacity(n);
    let mut errors = Vec::with_capacity(n);
    let mut executed = Vec::with_capacity(n);
    for idx in 0..n {
        if let Some(out) = actual_outputs.get(idx) {
            outputs.push(out.clone());
            executed.push(out.is_some());
            errors.push(step_errors.get(idx).cloned().flatten());
        } else {
            outputs.push(Some(String::new()));
            executed.push(true);
            errors.push(Some(if abort_reason.is_empty() { "Not executed (aborted)".into() } else { abort_reason.into() }));
        }
    }
    let record = RunRecord {
        outputs,
        errors,
        durations: (0..n).map(|i| step_durations.get(i).copied().unwrap_or(0)).collect(),
        executed,
        full_log: actual_outputs.iter().flatten().map(String::as_str).collect(),
        trace: Vec::new(),
        aborted,
        abort_reason: abort_reason.into(),
    };
    evaluate_run(workflow, &record, opts, true)
}

/// Plain-text unit test report.
pub fn format_test_report(result: &WorkflowTestResult) -> String {
    let status = if result.passed {
        "PASS"
    } else if result.aborted {
        "ABORTED"
    } else {
        "FAIL"
    };
    let skipped = if result.skipped_steps > 0 { format!(", {} skipped", result.skipped_steps) } else { String::new() };
    let mut lines = vec![
        format!("# Workflow Unit Test Report: {}", result.workflow_name),
        format!(
            "# Result: {status} ({}/{} steps passed, {} failed{skipped})",
            result.passed_steps, result.total_steps, result.failed_steps
        ),
    ];
    if result.aborted && !result.abort_reason.is_empty() {
        lines.push(format!("# Abort Reason: {}", result.abort_reason));
    }
    lines.push(String::new());
    for r in &result.step_results {
        if r.kind != COMMAND_KIND && !(r.kind == "fail" && !r.skipped) {
            continue;
        }
        let n = r.step_index + 1;
        if r.skipped {
            lines.push(format!("Step {n}: [SKIP] `{}` (not executed)", r.command));
            continue;
        }
        let badge = if r.passed { "PASS" } else { "FAIL" };
        let extra = if r.compared || r.kind != COMMAND_KIND { "" } else { ", not compared to baseline" };
        lines.push(format!("Step {n}: [{badge}] `{}` ({} ms{extra})", r.command, r.duration_ms));
        if let Some(err) = r.error.as_deref().filter(|e| !e.is_empty()) {
            lines.push(format!("  Error: {err}"));
        }
        if !r.passed && r.compared {
            let diff = format_unified_diff(
                &r.expected_output,
                &r.actual_output,
                &DiffOptions::default(),
                &format!("Expected (Step {n})"),
                &format!("Actual (Step {n})"),
            );
            lines.extend(pytext::splitlines(&diff).into_iter().map(|d| format!("  {d}")));
            lines.push(String::new());
        }
    }
    if !result.trace.is_empty() {
        lines.push(String::new());
        lines.push("# Run Trace".into());
        lines.extend(result.trace.iter().cloned());
    }
    format!("{}\n", pytext::rstrip(&lines.join("\n")))
}

// ----------------------------------------------------------------------
// Recording
// ----------------------------------------------------------------------

struct ActiveRecord {
    command: String,
    sent_time: f64,
    line_ending: Option<String>,
    last_data_time: Option<f64>,
    output: String,
}

/// Records interactive commands and the board's response to each.
pub struct SessionRecorder {
    default_line_ending: String,
    recording: bool,
    preamble: String,
    full: String,
    records: Vec<ActiveRecord>,
}

impl SessionRecorder {
    pub fn new(line_ending: &str) -> Self {
        Self { default_line_ending: line_ending.into(), recording: false, preamble: String::new(), full: String::new(), records: Vec::new() }
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    pub fn command_count(&self) -> usize {
        self.records.len()
    }

    pub fn commands(&self) -> Vec<String> {
        self.records.iter().map(|r| r.command.clone()).collect()
    }

    pub fn start(&mut self, line_ending: Option<&str>) {
        if let Some(le) = line_ending {
            self.default_line_ending = le.into();
        }
        self.recording = true;
        self.preamble.clear();
        self.full.clear();
        self.records.clear();
    }

    pub fn record_command(&mut self, command: &str, line_ending: Option<&str>, now: f64) {
        if !self.recording {
            return;
        }
        self.records.push(ActiveRecord {
            command: command.into(),
            sent_time: now,
            line_ending: line_ending.map(str::to_string),
            last_data_time: None,
            output: String::new(),
        });
    }

    pub fn record_output(&mut self, chunk: &str, now: f64) {
        if !self.recording || chunk.is_empty() {
            return;
        }
        self.full.push_str(chunk);
        match self.records.last_mut() {
            None => self.preamble.push_str(chunk),
            Some(latest) => {
                latest.output.push_str(chunk);
                latest.last_data_time = Some(now);
            }
        }
    }

    fn wait_ms(rec: &ActiveRecord) -> i64 {
        let raw = match rec.last_data_time {
            None => DEFAULT_WAIT_MS,
            Some(t) => ((t - rec.sent_time).max(0.0) * 1000.0) as i64 + RECORDED_SETTLE_MARGIN_MS,
        };
        raw.clamp(MIN_RECORDED_WAIT_MS, MAX_RECORDED_WAIT_MS)
    }

    /// The line ending a recorded step keeps for itself (`None` = follow the workflow's).
    ///
    /// The recording's line ending becomes the workflow's (`RecordedSession::line_ending`), so a
    /// step sent with that same ending is left at `None`: changing the workflow's line ending
    /// later then applies to it as well. A step sent with another real ending (the terminal's
    /// setting changed mid-recording) is pinned to it. "No line ending" is kept only for a
    /// control character (shown as `@ctrl c`): a plain command is always shown as a plain line,
    /// which never means "send without Enter", so it follows the workflow's line ending.
    ///
    /// Workflows recorded before this pinned every step. The UI handles those when the user
    /// changes a workflow's line ending: per-step values equal to the old workflow default on
    /// plain (non-`@ctrl`) command steps are rewritten too, so they follow the new setting.
    fn step_line_ending(&self, rec: &ActiveRecord) -> Option<String> {
        let le = rec.line_ending.as_deref()?;
        if le.is_empty() {
            return ctrl_letter(&rec.command).map(|_| String::new());
        }
        (le != self.default_line_ending).then(|| le.to_string())
    }

    pub fn stop(&mut self) -> RecordedSession {
        self.recording = false;
        let steps = self
            .records
            .iter()
            .map(|r| WorkflowStep {
                command: r.command.clone(),
                wait_ms: Self::wait_ms(r),
                expected_output: r.output.clone(),
                line_ending: self.step_line_ending(r),
                has_baseline: Some(true),
                ..WorkflowStep::default()
            })
            .collect();
        RecordedSession {
            steps,
            preamble_output: self.preamble.clone(),
            full_output: self.full.clone(),
            line_ending: self.default_line_ending.clone(),
        }
    }
}

// ----------------------------------------------------------------------
// Runner
// ----------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    /// Capture Known-Good outputs.
    Baseline,
    /// Compare against the baseline.
    Test,
    /// Script checks only (no baseline comparison).
    Check,
}

impl RunMode {
    pub fn as_str(self) -> &'static str {
        match self {
            RunMode::Baseline => "baseline",
            RunMode::Test => "test",
            RunMode::Check => "check",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Command,
    Sleep,
}

struct Exec {
    step_index: usize,
    started_at: f64,
    output: String,
    last_data_at: Option<f64>,
    /// When the `@until` condition last became true (None while it does not hold).
    match_at: Option<f64>,
    /// Output arrived since `@until` was last evaluated.
    dirty: bool,
    /// An `@until` evaluation error was already written to the trace.
    until_error_logged: bool,
    /// When `@until` was last evaluated and could not be (None once it evaluated again).
    until_error_at: Option<f64>,
    /// `@until` steps only: (output length after the chunk, arrival time) of each chunk fed
    /// since the condition was last evaluated, to time a match by when its text arrived.
    chunks: Vec<(usize, f64)>,
}

/// Arrival time of the chunk that completed an `@until` match: bisects the `chunks` received
/// since the condition was last evaluated as not matching (the whole `output` matches). For
/// conditions that stay true once true (text, most regexes) this is the first chunk with which
/// it holds, so a late poll does not move the match later; for others it is a chunk at which the
/// condition turned true. A pure function of the chunks, so it does not depend on poll timing.
fn match_arrival(until: &Condition, output: &str, chunks: &[(usize, f64)], fallback: f64) -> f64 {
    let Some(mut hi) = chunks.len().checked_sub(1) else { return fallback };
    let mut lo = 0;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let prefix = normalize_output(&output[..chunks[mid].0]);
        if matches!(until.check(&prefix, false, true), Ok(true)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    chunks[hi].1
}

/// An `@until` that could not be evaluated (a regex that ran out of backtracking budget, which
/// costs the whole budget every time) is re-checked on new output at most this often while the
/// output streams, and always once it goes quiet and at the deadline.
const UNTIL_ERROR_RECHECK_MS: f64 = 1000.0;

fn preview(text: &str, limit: usize) -> String {
    let flat = pytext::strip(&normalize_output(text)).replace('\n', " ⏎ ");
    if pytext::char_len(&flat) > limit {
        format!("{}…", pytext::take_chars(&flat, limit - 1))
    } else {
        flat
    }
}

fn py_round_ms(seconds: f64) -> i64 {
    pytext::round_half_even(seconds * 1000.0)
}

/// Deterministic, tick-driven state machine that executes a workflow script.
///
/// The host calls `start` once, then `feed_output` for every chunk the board prints
/// and `tick` periodically (e.g. every 40 ms). Each returns a [`RunnerAction`] telling
/// the host to send a command, keep waiting, or that the run completed. All times are
/// seconds on a monotonic clock supplied by the caller.
pub struct WorkflowRunner {
    running: bool,
    workflow: Option<Workflow>,
    program: Option<Program>,
    mode: RunMode,
    options: DiffOptions,
    pc: usize,
    phase: Phase,
    exec: Option<Exec>,
    sleep_until: f64,
    run_started_at: f64,
    outputs: Vec<Option<String>>,
    errors: Vec<Option<String>>,
    durations: Vec<i64>,
    executed: Vec<bool>,
    repeat_iter: HashMap<usize, i64>,
    last_output: String,
    last_timed_out: bool,
    full_log: String,
    trace: Vec<String>,
    pending_messages: Vec<String>,
    command_count: usize,
}

impl Default for WorkflowRunner {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a run could not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    NoSteps,
    Script(ScriptError),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StartError::NoSteps => f.write_str("Workflow has no commands to run."),
            StartError::Script(e) => f.write_str(&e.message),
        }
    }
}

impl std::error::Error for StartError {}

impl WorkflowRunner {
    pub fn new() -> Self {
        Self {
            running: false,
            workflow: None,
            program: None,
            mode: RunMode::Test,
            options: DiffOptions::default(),
            pc: 0,
            phase: Phase::Idle,
            exec: None,
            sleep_until: 0.0,
            run_started_at: 0.0,
            outputs: Vec::new(),
            errors: Vec::new(),
            durations: Vec::new(),
            executed: Vec::new(),
            repeat_iter: HashMap::new(),
            last_output: String::new(),
            last_timed_out: false,
            full_log: String::new(),
            trace: Vec::new(),
            pending_messages: Vec::new(),
            command_count: 0,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    pub fn mode(&self) -> RunMode {
        self.mode
    }

    pub fn workflow(&self) -> Option<&Workflow> {
        self.workflow.as_ref()
    }

    pub fn current_step_index(&self) -> usize {
        self.pc
    }

    pub fn actual_outputs(&self) -> &[Option<String>] {
        &self.outputs
    }

    pub fn trace(&self) -> &[String] {
        &self.trace
    }

    fn wf(&self) -> &Workflow {
        self.workflow.as_ref().expect("running workflow")
    }

    fn prog(&self) -> &Program {
        self.program.as_ref().expect("compiled program")
    }

    /// Earliest time at which `tick` could change state without new output.
    pub fn next_wake_time(&self) -> Option<f64> {
        if !self.running {
            return None;
        }
        if self.phase == Phase::Sleep {
            return Some(self.sleep_until);
        }
        let ex = self.exec.as_ref().filter(|_| self.phase == Phase::Command)?;
        let step = &self.wf().steps[ex.step_index];
        if !step.uses_smart_wait() {
            return Some(ex.started_at + step.wait_ms as f64 / 1000.0);
        }
        let mut times = vec![ex.started_at + step.effective_timeout_ms() as f64 / 1000.0];
        let idle_ms = if step.idle_ms != 0 {
            step.idle_ms
        } else if !step.until.is_empty() {
            UNTIL_SETTLE_MS
        } else {
            0
        };
        let quiet_from = ex.last_data_at.unwrap_or(ex.started_at);
        times.push(quiet_from + idle_ms as f64 / 1000.0);
        if let (Some(m), 0) = (ex.match_at, step.idle_ms) {
            times.push(m + UNTIL_SETTLE_MAX_MS as f64 / 1000.0);
        }
        if let (Some(at), true) = (ex.until_error_at, ex.dirty) {
            times.push(at + UNTIL_ERROR_RECHECK_MS / 1000.0);
        }
        times.into_iter().reduce(f64::min)
    }

    fn log(&mut self, now: f64, text: &str) {
        self.trace.push(format!("[{:8.3}s] {text}", now - self.run_started_at));
    }

    fn take_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_messages)
    }

    fn line_ending_for(&self, step: &WorkflowStep) -> String {
        step.line_ending.clone().unwrap_or_else(|| self.wf().line_ending.clone())
    }

    pub fn start(&mut self, workflow: Workflow, mode: RunMode, options: DiffOptions, now: f64) -> Result<RunnerAction, StartError> {
        self.init(workflow, mode, options, now)?;
        Ok(self.advance(now))
    }

    /// Start a run and abort it at once, before its first step: e.g. stopped while the host
    /// still waited for the line to go quiet. Nothing is executed or sent and no step gets an
    /// error; the run completes as aborted with `reason`, like [`WorkflowRunner::abort`].
    pub fn start_aborted(&mut self, workflow: Workflow, mode: RunMode, options: DiffOptions, reason: &str, now: f64) -> Result<RunnerAction, StartError> {
        self.init(workflow, mode, options, now)?;
        self.log(now, &format!("■ Aborted before step 1: {reason}"));
        Ok(self.finish(now, true, reason))
    }

    /// The current step's command actually went out at `now`. Writing can block (flow control,
    /// a read pending on the same port handle), so the host calls this once the write returned
    /// and the step's wait (fixed wait, idle, timeout) is measured from here, not from when the
    /// runner asked for the send. Never moves the start earlier.
    pub fn mark_sent(&mut self, now: f64) {
        if self.phase != Phase::Command {
            return;
        }
        if let Some(ex) = self.exec.as_mut() {
            ex.started_at = ex.started_at.max(now);
        }
    }

    fn init(&mut self, workflow: Workflow, mode: RunMode, options: DiffOptions, now: f64) -> Result<(), StartError> {
        if workflow.steps.is_empty() {
            return Err(StartError::NoSteps);
        }
        let program = compile_program(&workflow.steps).map_err(StartError::Script)?;
        let n = workflow.steps.len();
        let summary = summarize_steps(&workflow.steps);
        *self = Self::new();
        self.workflow = Some(workflow);
        self.program = Some(program);
        self.mode = mode;
        self.options = options;
        self.running = true;
        self.outputs = vec![None; n];
        self.errors = vec![None; n];
        self.durations = vec![0; n];
        self.executed = vec![false; n];
        self.run_started_at = now;
        self.log(now, &format!("Run started ({}) — {summary}", mode.as_str()));
        Ok(())
    }

    pub fn feed_output(&mut self, chunk: &str, now: f64) {
        if !self.running || chunk.is_empty() {
            return;
        }
        self.full_log.push_str(chunk);
        if self.phase == Phase::Command {
            if let Some(ex) = self.exec.as_mut() {
                ex.output.push_str(chunk);
                ex.last_data_at = Some(now);
                ex.dirty = true;
                if self.program.as_ref().is_some_and(|p| p.until.contains_key(&ex.step_index)) {
                    ex.chunks.push((ex.output.len(), now));
                }
            }
        }
    }

    pub fn tick(&mut self, now: f64) -> RunnerAction {
        if !self.running || self.workflow.is_none() {
            return RunnerAction::idle();
        }
        if self.phase == Phase::Sleep {
            if now < self.sleep_until {
                let remaining = self.sleep_until - now;
                let detail = if remaining >= 1.0 { format!("sleeping · {remaining:.0}s left") } else { "sleeping".into() };
                let msgs = self.take_messages();
                return RunnerAction::wait(self.pc, detail, msgs);
            }
            self.phase = Phase::Idle;
            self.pc += 1;
            return self.advance(now);
        }
        if self.phase == Phase::Command && self.exec.is_some() {
            return self.check_command(now);
        }
        self.advance(now)
    }

    pub fn abort(&mut self, reason: &str, now: f64) -> RunnerAction {
        if !self.running || self.workflow.is_none() {
            return RunnerAction::idle();
        }
        if self.phase == Phase::Command {
            if let Some(ex) = self.exec.as_ref() {
                let idx = ex.step_index;
                self.outputs[idx] = Some(ex.output.clone());
                self.durations[idx] = py_round_ms(now - ex.started_at).max(0);
                self.errors[idx] = Some(reason.into());
                self.executed[idx] = true;
            }
        }
        self.log(now, &format!("■ Aborted: {reason}"));
        self.finish(now, true, reason)
    }

    fn check_command(&mut self, t: f64) -> RunnerAction {
        let idx = self.exec.as_ref().expect("exec").step_index;
        let step = self.wf().steps[idx].clone();
        let started_at = self.exec.as_ref().expect("exec").started_at;
        let elapsed_ms = (t - started_at) * 1000.0;

        if !step.uses_smart_wait() {
            if elapsed_ms < step.wait_ms as f64 {
                let msgs = self.take_messages();
                return RunnerAction::wait(idx, String::new(), msgs);
            }
            return self.complete_command(t, false, &format!("after {} ms (fixed wait)", pytext::round_half_even(elapsed_ms)));
        }

        let has_until = self.prog().until.contains_key(&idx);
        let timeout_ms = step.effective_timeout_ms();
        let idle_ms = if step.idle_ms != 0 {
            step.idle_ms
        } else if has_until {
            UNTIL_SETTLE_MS
        } else {
            0
        };
        // When the output went (or will go) quiet: from the arrival of the last chunk, not from
        // this tick.
        let quiet_from = self.exec.as_ref().expect("exec").last_data_at.unwrap_or(started_at);
        let quiet = (t - quiet_from) * 1000.0 >= idle_ms as f64;
        // An explicit @idle that only went quiet after the deadline is a timeout, however late
        // this tick runs (the settle after an @until match is different: a deadline inside it
        // still counts as a match).
        let quiet_in_time = step.idle_ms == 0 || (quiet_from - started_at) * 1000.0 + idle_ms as f64 <= timeout_ms as f64;
        let mut until_error = None;
        {
            let program = self.program.as_ref().expect("program");
            let ex = self.exec.as_mut().expect("exec");
            if let Some(until) = program.until.get(&idx) {
                // A condition that could not be evaluated may still become evaluable (and true)
                // with more output: it counts as no match and is re-checked, at a limited rate.
                // A deferred check only comes later: the chunks are kept, so a match is still
                // timed by when its text arrived. It is always due when the step could otherwise
                // end (output went quiet, or the deadline): which tick happened to see a partial
                // line must never decide where a step ends.
                let due = quiet
                    || ex.until_error_at.is_none_or(|at| {
                        elapsed_ms >= timeout_ms as f64 || (t - at) * 1000.0 >= UNTIL_ERROR_RECHECK_MS
                    });
                // Re-checked whenever output arrives, even after a match: later output can
                // undo it (`not "ERROR"`, `value ... < n`, a `$` anchor) while the step is
                // still settling.
                if ex.dirty && due {
                    let normalized = normalize_output(&ex.output);
                    ex.dirty = false;
                    let chunks = std::mem::take(&mut ex.chunks);
                    let checked = until.check(&normalized, false, true);
                    ex.until_error_at = checked.is_err().then_some(t);
                    match checked {
                        Ok(true) => {
                            // Timed by when the matching text arrived, not by this tick: a late
                            // poll must not turn a match before the deadline into a timeout.
                            if ex.match_at.is_none() {
                                ex.match_at = Some(match_arrival(until, &ex.output, &chunks, t));
                            }
                        }
                        Ok(false) => ex.match_at = None,
                        Err(e) => {
                            ex.match_at = None;
                            if !ex.until_error_logged {
                                ex.until_error_logged = true;
                                until_error = Some(e);
                            }
                        }
                    }
                }
            }
        }
        if let Some(e) = until_error {
            self.log(t, &format!("  ⚠ step {} @until {}: {e} — counts as no match", idx + 1, step.until));
        }
        let ex = self.exec.as_ref().expect("exec");
        // A match that arrived after the deadline is too late, however late this tick runs.
        let match_at = ex.match_at.filter(|&m| (m - started_at) * 1000.0 <= timeout_ms as f64);
        let matched = !has_until || match_at.is_some();
        let elapsed_r = pytext::round_half_even(elapsed_ms);

        if matched && quiet && quiet_in_time {
            let how = if has_until {
                format!("matched {} after {elapsed_r} ms", step.until)
            } else {
                format!("output quiet for {} ms (after {elapsed_r} ms)", step.idle_ms)
            };
            return self.complete_command(t, false, &how);
        }
        if matched && has_until && step.idle_ms == 0 {
            if let Some(m) = match_at {
                if (t - m) * 1000.0 >= UNTIL_SETTLE_MAX_MS as f64 {
                    let how = format!("matched {} after {elapsed_r} ms (output still streaming)", step.until);
                    return self.complete_command(t, false, &how);
                }
            }
        }
        if elapsed_ms >= timeout_ms as f64 {
            return self.complete_command(t, true, "");
        }
        let what = if has_until && match_at.is_none() {
            format!("waiting for {}", step.until)
        } else if has_until {
            "matched, collecting trailing output".to_string()
        } else {
            format!("waiting for output to go quiet ({} ms)", step.idle_ms)
        };
        let detail = format!("{what} · {:.0}s / {:.0}s", elapsed_ms / 1000.0, timeout_ms as f64 / 1000.0);
        let msgs = self.take_messages();
        RunnerAction::wait(idx, detail, msgs)
    }

    fn complete_command(&mut self, t: f64, timed_out: bool, how: &str) -> RunnerAction {
        let ex = self.exec.take().expect("exec");
        let idx = ex.step_index;
        let step = self.wf().steps[idx].clone();
        let output = ex.output;
        let normalized = normalize_output(&output);
        // The @until verdict rests on the complete output, not on whichever partial
        // buffer a tick last saw; a match needs output to have arrived (`not "X"` must not
        // match the empty buffer).
        let until_check = self.prog().until.get(&idx).map(|c| c.check(&normalized, false, true));
        let in_time = ex.match_at.is_some_and(|m| (m - ex.started_at) * 1000.0 <= step.effective_timeout_ms() as f64);
        let until_matched = in_time && matches!(until_check, Some(Ok(true)));
        debug_assert!(timed_out || until_check.is_none() || until_matched, "step {idx} completed without its @until match");
        let mut timed_out = timed_out;
        let mut how = how.to_string();
        if timed_out && until_matched && step.idle_ms == 0 {
            // Matched, but the deadline fell inside the settle time: not a timeout.
            timed_out = false;
            how = format!(
                "matched {} after {} ms (settle cut short by timeout)",
                step.until,
                pytext::round_half_even((t - ex.started_at) * 1000.0)
            );
        }
        self.outputs[idx] = Some(output.clone());
        self.durations[idx] = py_round_ms(t - ex.started_at).max(0);
        self.executed[idx] = true;
        self.phase = Phase::Idle;
        self.last_output = output.clone();
        self.last_timed_out = timed_out;

        let mut errors: Vec<String> = Vec::new();
        let mut stop_run = false;
        if timed_out {
            let waiting_for = match &until_check {
                Some(Err(e)) => format!("waiting for {} ({e})", step.until),
                Some(_) if !until_matched => format!("waiting for {}", step.until),
                _ => {
                    let quiet = if step.idle_ms != 0 { step.idle_ms } else { UNTIL_SETTLE_MS };
                    format!("waiting for the output to go quiet for {quiet} ms")
                }
            };
            let msg = format!("Timed out after {} ms {waiting_for}", step.effective_timeout_ms());
            if step.on_timeout == "continue" {
                self.log(t, &format!("  ⏱ step {} timed out ({waiting_for}) — continuing (@on_timeout continue)", idx + 1));
                // Running out of time may be allowed; a condition that could not be evaluated is
                // still an error, never silently read as an ordinary timeout.
                if let Some(Err(e)) = &until_check {
                    let err = format!("@until {} could not be evaluated: {e}", step.until);
                    self.log(t, &format!("  ✗ step {} {err}", idx + 1));
                    errors.push(err);
                }
            } else {
                self.log(t, &format!("  ✗ step {} {msg}", idx + 1));
                errors.push(msg);
                stop_run = step.on_timeout == "stop";
            }
        } else {
            self.log(t, &format!("  ✓ step {} finished: {how}", idx + 1));
        }

        let pv = preview(&output, 60);
        if pv.is_empty() {
            self.log(t, "    output: (nothing)");
        } else {
            self.log(t, &format!("    output: {}", pytext::repr(&pv)));
        }

        let expects = self.prog().expects.get(&idx).cloned().unwrap_or_default();
        for cond in &expects {
            match cond.check(&normalized, timed_out, true) {
                Ok(true) => self.log(t, &format!("    ✓ @expect {}", cond.source)),
                Ok(false) => {
                    errors.push(format!("@expect {} failed", cond.source));
                    self.log(t, &format!("    ✗ @expect {} — not satisfied", cond.source));
                }
                // Fails closed: a check that could not be evaluated never passes.
                Err(e) => {
                    errors.push(format!("@expect {} failed: {e}", cond.source));
                    self.log(t, &format!("    ✗ @expect {} — {e}", cond.source));
                }
            }
        }
        self.errors[idx] = if errors.is_empty() { None } else { Some(errors.join("; ")) };

        if stop_run {
            self.log(t, "■ Stopping run (@on_timeout stop)");
            return self.finish(t, false, "");
        }
        self.pc = idx + 1;
        self.advance(t)
    }

    /// Log a branch decision; a condition that could not be evaluated is false.
    fn branch_log(&mut self, t: f64, kw: &str, source: &str, result: &Result<bool, String>) -> bool {
        let verdict = match result {
            Ok(true) => "TRUE, running this branch".to_string(),
            Ok(false) => "false".to_string(),
            Err(e) => format!("false ({e})"),
        };
        self.log(t, &format!("@{kw} {source} → {verdict}"));
        matches!(result, Ok(true))
    }

    /// Jump into an if-chain at branch `b` after the previous condition was false.
    fn enter_branch_chain(&mut self, mut b: usize, t: f64) {
        loop {
            let kind = self.wf().steps[b].kind.clone();
            self.executed[b] = true;
            if kind == "elif" {
                let cond = &self.prog().conditions[&b];
                let result = cond.check(&self.last_output, self.last_timed_out, false);
                let source = cond.source.clone();
                let ok = self.branch_log(t, "elif", &source, &result);
                if ok {
                    self.pc = b + 1;
                    return;
                }
                b = self.prog().next_branch[&b];
                continue;
            }
            if kind == "else" {
                self.log(t, "@else → running this branch");
            }
            self.pc = b + 1;
            return;
        }
    }

    /// Run control steps until a command is sent, a sleep starts, or the script ends.
    fn advance(&mut self, t: f64) -> RunnerAction {
        let n = self.wf().steps.len();
        let mut ops = 0usize;
        while self.pc < n {
            ops += 1;
            if ops > MAX_CONTROL_OPS_PER_TICK {
                self.log(t, "■ Aborted: script looped without sending a command or sleeping");
                return self.finish(t, true, "Script loop never sends a command");
            }
            let idx = self.pc;
            let step = &self.wf().steps[idx];
            let kind = step.kind.clone();

            if kind == COMMAND_KIND {
                let step = step.clone();
                self.phase = Phase::Command;
                self.exec = Some(Exec {
                    step_index: idx,
                    started_at: t,
                    output: String::new(),
                    last_data_at: None,
                    match_at: None,
                    dirty: false,
                    until_error_logged: false,
                    until_error_at: None,
                    chunks: Vec::new(),
                });
                self.command_count += 1;
                self.log(t, &format!("▶ step {}: send `{}` ({})", idx + 1, step_display_text(&step), describe_wait_long(&step)));
                let line_ending = self.line_ending_for(&step);
                let messages = self.take_messages();
                return RunnerAction {
                    step_index: Some(idx),
                    command: step.command,
                    line_ending,
                    messages,
                    ..RunnerAction::new(ActionKind::Send)
                };
            }
            let arg = step.arg.clone();
            if kind != "elif" && kind != "else" {
                self.executed[idx] = true;
            }
            match kind.as_str() {
                "if" => {
                    let cond = &self.prog().conditions[&idx];
                    let result = cond.check(&self.last_output, self.last_timed_out, false);
                    let source = cond.source.clone();
                    let ok = self.branch_log(t, "if", &source, &result);
                    if ok {
                        self.pc = idx + 1;
                    } else {
                        let next = self.prog().next_branch[&idx];
                        self.enter_branch_chain(next, t);
                    }
                }
                "elif" | "else" => {
                    // Reached by finishing the previous branch's body: skip past @end.
                    self.pc = self.prog().chain_end[&idx] + 1;
                }
                "end" => match self.prog().loop_start.get(&idx).copied() {
                    None => self.pc = idx + 1,
                    Some(start) => {
                        let total = self.prog().numbers[&start];
                        let it = self.repeat_iter.get(&start).copied().unwrap_or(1) + 1;
                        if it <= total {
                            self.repeat_iter.insert(start, it);
                            self.log(t, &format!("@repeat iteration {it}/{total}"));
                            self.pc = start + 1;
                        } else {
                            let s = if total != 1 { "s" } else { "" };
                            self.log(t, &format!("@repeat finished ({total} iteration{s})"));
                            self.pc = idx + 1;
                        }
                    }
                },
                "repeat" => {
                    let total = self.prog().numbers[&idx];
                    if total <= 0 {
                        self.log(t, "@repeat 0 → skipping loop");
                        self.pc = self.prog().loop_end[&idx] + 1;
                    } else {
                        self.repeat_iter.insert(idx, 1);
                        self.log(t, &format!("@repeat iteration 1/{total}"));
                        self.pc = idx + 1;
                    }
                }
                "break" => {
                    let target = self.prog().break_target[&idx];
                    self.log(t, "@break → leaving loop");
                    self.pc = target + 1;
                }
                "sleep" => {
                    let ms = self.prog().numbers[&idx];
                    self.log(t, &format!("@sleep {ms} ms"));
                    self.phase = Phase::Sleep;
                    self.sleep_until = t + ms as f64 / 1000.0;
                    self.durations[idx] = ms;
                    let msgs = self.take_messages();
                    return RunnerAction::wait(idx, "sleeping".into(), msgs);
                }
                "log" => {
                    self.log(t, &format!("@log {arg}"));
                    self.pending_messages.push(arg);
                    self.pc = idx + 1;
                }
                "fail" => {
                    self.errors[idx] = Some(if arg.is_empty() { "Failed by script".into() } else { arg.clone() });
                    self.log(t, &format!("✗ @fail {arg} — stopping run"));
                    self.pending_messages.push(format!("FAIL: {arg}"));
                    return self.finish(t, false, "");
                }
                "stop" => {
                    self.log(t, "■ @stop — ending run early");
                    return self.finish(t, false, "");
                }
                _ => self.pc = idx + 1,
            }
        }
        self.finish(t, false, "")
    }

    fn finish(&mut self, t: f64, aborted: bool, abort_reason: &str) -> RunnerAction {
        self.running = false;
        self.phase = Phase::Idle;
        self.exec = None;
        let mut record = RunRecord {
            outputs: self.outputs.clone(),
            errors: self.errors.clone(),
            durations: self.durations.clone(),
            executed: self.executed.clone(),
            full_log: self.full_log.clone(),
            trace: Vec::new(),
            aborted,
            abort_reason: abort_reason.into(),
        };
        let checks = record.check_failures();
        let mut line = format!("Run finished: {} command(s) sent", self.command_count);
        if checks > 0 {
            line.push_str(&format!(", {checks} check(s) failed"));
        }
        if aborted {
            line.push_str(&format!(" — aborted ({abort_reason})"));
        }
        self.log(t, &line);
        record.trace = self.trace.clone();
        let messages = self.take_messages();
        let wf = self.wf();

        if self.mode == RunMode::Baseline {
            let captured_full_log = record.full_log.clone();
            if aborted {
                return RunnerAction { captured_full_log, record: Some(record), messages, ..RunnerAction::new(ActionKind::Complete) };
            }
            let captured: Vec<WorkflowStep> = wf
                .steps
                .iter()
                .enumerate()
                .map(|(idx, s)| {
                    if s.is_command() && self.executed[idx] {
                        WorkflowStep {
                            expected_output: self.outputs[idx].clone().unwrap_or_default(),
                            has_baseline: Some(true),
                            ..s.clone()
                        }
                    } else if s.is_command() {
                        // Not run this time (other branch): keep any earlier baseline.
                        let keep = step_has_baseline(s, wf) && (s.has_baseline == Some(true) || !s.expected_output.is_empty());
                        WorkflowStep { has_baseline: Some(keep), ..s.clone() }
                    } else {
                        s.clone()
                    }
                })
                .collect();
            return RunnerAction {
                captured_steps: Some(captured),
                captured_full_log,
                record: Some(record),
                messages,
                ..RunnerAction::new(ActionKind::Complete)
            };
        }
        let result = evaluate_run(wf, &record, &self.options, self.mode == RunMode::Test);
        RunnerAction { result: Some(result), record: Some(record), messages, ..RunnerAction::new(ActionKind::Complete) }
    }
}

// ----------------------------------------------------------------------
// Dry run (simulate a script without a board)
// ----------------------------------------------------------------------

/// The simulated board is being asked to reply to this command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DryRunPrompt {
    pub step_index: usize,
    pub command: String,
    pub wait_description: String,
}

/// Step through a script with typed-in board replies, on a simulated clock.
///
/// Each reply arrives instantly; time then jumps forward exactly as the real runner
/// would wait (fixed wait, until-match + settle, idle, or timeout).
pub struct DryRunSession {
    pub workflow: Workflow,
    now: f64,
    pub runner: WorkflowRunner,
    pub result: Option<WorkflowTestResult>,
    pub messages: Vec<String>,
    pub prompt: Option<DryRunPrompt>,
}

impl DryRunSession {
    pub fn new(workflow: Workflow) -> Self {
        Self { workflow, now: 0.0, runner: WorkflowRunner::new(), result: None, messages: Vec::new(), prompt: None }
    }

    pub fn finished(&self) -> bool {
        self.result.is_some()
    }

    pub fn trace(&self) -> Vec<String> {
        match &self.result {
            Some(r) => r.trace.clone(),
            None => self.runner.trace().to_vec(),
        }
    }

    pub fn start(&mut self) -> Result<Option<DryRunPrompt>, StartError> {
        let action = self.runner.start(self.workflow.clone(), RunMode::Check, DiffOptions::default(), self.now)?;
        Ok(self.handle(action))
    }

    /// Deliver `text` as the board's reply to the current prompt (`""` = silence).
    pub fn reply(&mut self, text: &str) -> Option<DryRunPrompt> {
        if self.result.is_some() {
            return None;
        }
        self.now += 0.001;
        if !text.is_empty() {
            self.runner.feed_output(text, self.now);
        }
        let action = self.runner.tick(self.now);
        self.handle(action)
    }

    pub fn stop(&mut self) {
        if self.result.is_none() {
            let action = self.runner.abort("Dry run stopped", self.now);
            self.handle(action);
        }
    }

    fn handle(&mut self, mut action: RunnerAction) -> Option<DryRunPrompt> {
        let mut guard = 0usize;
        loop {
            guard += 1;
            self.messages.extend(action.messages.iter().cloned());
            match action.kind {
                ActionKind::Complete => {
                    self.result = action.result;
                    self.prompt = None;
                    return None;
                }
                ActionKind::Send => {
                    let idx = action.step_index.expect("send step");
                    let step = &self.workflow.steps[idx];
                    self.prompt = Some(DryRunPrompt {
                        step_index: idx,
                        command: step_display_text(step),
                        wait_description: describe_wait_long(step),
                    });
                    return self.prompt.clone();
                }
                ActionKind::Idle => {
                    self.prompt = None;
                    return None;
                }
                ActionKind::Wait if guard > 1_000_000 => {
                    self.prompt = None;
                    return None;
                }
                ActionKind::Wait => {
                    let wake = self.runner.next_wake_time();
                    self.now = (self.now + 0.001).max(wake.unwrap_or(self.now + 0.05));
                    action = self.runner.tick(self.now);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_ctrl_keys_keep_no_line_ending_and_plain_commands_follow_the_workflow() {
        let mut rec = SessionRecorder::new("");
        rec.start(None);
        for (cmd, le) in [("\u{3}", ""), ("reboot", ""), ("status", "\r\n")] {
            rec.record_command(cmd, Some(le), 0.0);
        }
        let eols: Vec<Option<String>> = rec.stop().steps.into_iter().map(|s| s.line_ending).collect();
        assert_eq!(eols, [Some(String::new()), None, Some("\r\n".into())]);
    }
}
