//! Data shapes sent to the UI (see `ui/src/lib/api.ts`), built from the engine types.

use serde::Serialize;

use crate::diff::{DiffResult, DiffStats, Segment, segments};
use crate::workflow::{
    DryRunSession, ScriptError, StepTestResult, WorkflowStep, WorkflowTestResult, compile_program, describe_wait, describe_wait_long,
    step_depths, step_display_text, summarize_steps,
};

/// One aligned row of a side-by-side diff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffRowView {
    pub kind: &'static str,
    pub good_lineno: Option<usize>,
    pub test_lineno: Option<usize>,
    pub good: Vec<Segment>,
    pub test: Vec<Segment>,
}

/// A side-by-side diff with highlighted segments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffView {
    pub rows: Vec<DiffRowView>,
    pub hunk_indices: Vec<usize>,
    pub stats: DiffStats,
}

impl DiffView {
    /// Convert an engine diff; separator rows carry `···` on both sides.
    pub fn from_result(diff: &DiffResult) -> Self {
        let rows = diff
            .rows
            .iter()
            .map(|r| {
                let (good, test) = if r.is_separator {
                    let dots = vec![Segment { text: "···".into(), hl: false }];
                    (dots.clone(), dots)
                } else {
                    (segments(&r.good_text, &r.good_spans), segments(&r.test_text, &r.test_spans))
                };
                DiffRowView { kind: r.kind.as_str(), good_lineno: r.good_lineno, test_lineno: r.test_lineno, good, test }
            })
            .collect();
        Self { rows, hunk_indices: diff.hunk_indices.clone(), stats: diff.stats }
    }
}

/// Result of one step.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StepResultView {
    pub step_index: usize,
    pub command: String,
    pub expected_output: String,
    pub actual_output: String,
    pub passed: bool,
    pub duration_ms: i64,
    pub error: Option<String>,
    pub skipped: bool,
    pub kind: String,
    pub compared: bool,
    pub counted: bool,
    pub stats: DiffStats,
}

impl From<&StepTestResult> for StepResultView {
    fn from(s: &StepTestResult) -> Self {
        Self {
            step_index: s.step_index,
            command: s.command.clone(),
            expected_output: s.expected_output.clone(),
            actual_output: s.actual_output.clone(),
            passed: s.passed,
            duration_ms: s.duration_ms,
            error: s.error.clone(),
            skipped: s.skipped,
            kind: s.kind.clone(),
            compared: s.compared,
            counted: s.counted(),
            stats: s.diff_result.stats,
        }
    }
}

/// A whole test run result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TestResultView {
    pub workflow_name: String,
    pub passed: bool,
    pub aborted: bool,
    pub abort_reason: String,
    pub passed_steps: usize,
    pub failed_steps: usize,
    pub total_steps: usize,
    pub skipped_steps: usize,
    pub steps: Vec<StepResultView>,
    pub trace: Vec<String>,
}

impl From<&WorkflowTestResult> for TestResultView {
    fn from(r: &WorkflowTestResult) -> Self {
        Self {
            workflow_name: r.workflow_name.clone(),
            passed: r.passed,
            aborted: r.aborted,
            abort_reason: r.abort_reason.clone(),
            passed_steps: r.passed_steps,
            failed_steps: r.failed_steps,
            total_steps: r.total_steps,
            skipped_steps: r.skipped_steps,
            steps: r.step_results.iter().map(StepResultView::from).collect(),
            trace: r.trace.clone(),
        }
    }
}

/// How a step is shown in tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepView {
    pub display: String,
    pub wait: String,
    pub wait_long: String,
    pub smart: bool,
    pub depth: usize,
}

/// A script problem with its location.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptErrorInfo {
    pub message: String,
    pub line: Option<usize>,
    pub step_index: Option<usize>,
}

impl ScriptErrorInfo {
    /// Like the Python app's `_describe_script_error`: step errors name the step.
    pub fn new(err: &ScriptError, steps: &[WorkflowStep]) -> Self {
        let message = match err.step_index.and_then(|i| steps.get(i).map(|s| (i, s))) {
            Some((i, s)) => format!("Step {} ({}): {}", i + 1, step_display_text(s), err.message),
            None => err.message.clone(),
        };
        Self { message, line: err.line, step_index: err.step_index }
    }
}

/// Table views of a step list plus its summary and block-structure problems.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StepsDescription {
    pub views: Vec<StepView>,
    pub summary: String,
    pub compile_error: Option<ScriptErrorInfo>,
}

impl StepsDescription {
    pub fn describe(steps: &[WorkflowStep]) -> Self {
        let depths = step_depths(steps);
        let views = steps
            .iter()
            .zip(depths)
            .map(|(s, depth)| StepView {
                display: step_display_text(s),
                wait: describe_wait(s),
                wait_long: describe_wait_long(s),
                smart: s.uses_smart_wait(),
                depth,
            })
            .collect();
        let compile_error = compile_program(steps).err().map(|e| ScriptErrorInfo::new(&e, steps));
        Self { views, summary: summarize_steps(steps), compile_error }
    }
}

/// State of the board-less dry run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DryRunState {
    pub prompt: Option<crate::workflow::DryRunPrompt>,
    pub finished: bool,
    pub messages: Vec<String>,
    pub trace: Vec<String>,
    pub result: Option<TestResultView>,
}

impl DryRunState {
    pub fn from_session(s: &DryRunSession) -> Self {
        Self {
            prompt: s.prompt.clone(),
            finished: s.finished(),
            messages: s.messages.clone(),
            trace: s.trace(),
            result: s.result.as_ref().map(TestResultView::from),
        }
    }
}
