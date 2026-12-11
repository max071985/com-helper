//! The live state of the app: serial connection, both logs, recording, the terminal,
//! the running workflow and the last result. UI-agnostic: the caller supplies a
//! monotonic clock (`now`, seconds) and forwards the returned [`SessionEvent`]s.
//!
//! This reproduces the behaviour of the Python app's `app.py` (`_handle_serial_data`,
//! `_handle_serial_disconnect`, `_handle_runner_action`, `start_capture`,
//! `send_board_command`, `run_selected_workflow`).

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::diff::{DiffOptions, GOOD_LABEL, TEST_LABEL, compute_side_by_side_diff, format_unified_diff};
use crate::dto::{DiffView, ScriptErrorInfo, TestResultView};
use crate::serial::{PortOpener, SerialConfig, SerialEvent, SerialManager};
use crate::updater::APP_VERSION;
use crate::workflow::store::WorkflowStore;
use crate::workflow::{
    ActionKind, RecordedSession, RunMode, WorkflowStep, RunRecord, RunnerAction, SessionRecorder, Workflow, WorkflowRunner, WorkflowTestResult,
    compile_program, evaluate_run, format_test_report, script_matches_steps,
};

/// Which log pane something belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Slot {
    /// The Known-Good board pane.
    Good,
    /// The Test board pane.
    Test,
}

impl Slot {
    fn label(self) -> &'static str {
        match self {
            Slot::Good => GOOD_LABEL,
            Slot::Test => TEST_LABEL,
        }
    }
}

/// Colour class of the status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StatusTone {
    /// Neutral / disconnected.
    Idle,
    /// Connected and fine.
    Ok,
    /// Running a workflow.
    Busy,
    /// Recording.
    Recording,
    /// Connection lost.
    Warn,
    /// Failure.
    Error,
}

/// Text and tone of the status line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusInfo {
    pub text: String,
    pub tone: StatusTone,
}

/// The run in progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunState {
    pub mode: RunMode,
    pub workflow_id: String,
    /// Current step (-1 before the first).
    pub step_index: i64,
    pub total: usize,
    pub detail: String,
}

/// Summary of the last finished recording.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecordedInfo {
    pub count: usize,
    pub commands: Vec<String>,
    /// The recorded steps exactly as they would be saved.
    pub steps: Vec<WorkflowStep>,
    pub line_ending: String,
}

/// Connection change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConnectionEvent {
    pub connected: bool,
    pub config: Option<SerialConfig>,
}

/// Recording state change.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureEvent {
    pub capture: Option<Slot>,
    pub recording_count: usize,
    pub recorded: Option<RecordedInfo>,
}

/// Run progress.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RunEvent {
    pub run: Option<RunState>,
    pub messages: Vec<String>,
}

/// Outcome of a finished run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunComplete {
    pub mode: RunMode,
    pub aborted: bool,
    pub result: Option<TestResultView>,
    pub captured_steps: Option<Vec<WorkflowStep>>,
    pub captured_full_log: String,
    pub saved_workflow: Option<Workflow>,
    pub ran_commands: usize,
    pub check_failures: usize,
    pub trace: Vec<String>,
}

/// Something the UI should hear about.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    /// Status line changed.
    Status(StatusInfo),
    /// Connected / disconnected.
    Connection(ConnectionEvent),
    /// Text appended to a log.
    LogAppend { slot: Slot, text: String },
    /// A log replaced as a whole.
    LogReplace { slot: Slot, text: String },
    /// Recording started / stopped / counted.
    Capture(CaptureEvent),
    /// Run progress.
    Run(RunEvent),
    /// Run finished.
    RunComplete(Box<RunComplete>),
    /// Command history of a pane changed.
    History { slot: Slot, history: Vec<String> },
}

impl SessionEvent {
    /// The event name from `EVENTS` in `api.ts`.
    pub fn name(&self) -> &'static str {
        match self {
            SessionEvent::Status(_) => "session://status",
            SessionEvent::Connection(_) => "session://connection",
            SessionEvent::LogAppend { .. } | SessionEvent::LogReplace { .. } => "session://log",
            SessionEvent::Capture(_) => "session://capture",
            SessionEvent::Run(_) => "session://run",
            SessionEvent::RunComplete(_) => "session://run-complete",
            SessionEvent::History { .. } => "session://history",
        }
    }

    /// The JSON payload the UI receives.
    pub fn payload(&self) -> Value {
        fn to<T: Serialize>(v: &T) -> Value {
            serde_json::to_value(v).unwrap_or(Value::Null)
        }
        match self {
            SessionEvent::Status(s) => to(s),
            SessionEvent::Connection(c) => to(c),
            SessionEvent::LogAppend { slot, text } => json!({"slot": slot, "append": text}),
            SessionEvent::LogReplace { slot, text } => json!({"slot": slot, "replace": text}),
            SessionEvent::Capture(c) => to(c),
            SessionEvent::Run(r) => to(r),
            SessionEvent::RunComplete(r) => to(r.as_ref()),
            SessionEvent::History { slot, history } => json!({"slot": slot, "history": history}),
        }
    }
}

/// Everything the UI needs to (re)build its state.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionSnapshot {
    pub version: String,
    pub demo: bool,
    pub connected: bool,
    pub config: Option<SerialConfig>,
    pub status: StatusInfo,
    pub logs: Logs,
    pub capture: Option<Slot>,
    pub recording_count: usize,
    pub recorded: Option<RecordedInfo>,
    pub run: Option<RunState>,
    pub last_result: Option<TestResultView>,
    pub last_trace: Vec<String>,
    pub history: History,
}

/// Both logs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Logs {
    pub good: String,
    pub test: String,
}

/// Sent-command history per pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct History {
    pub good: Vec<String>,
    pub test: Vec<String>,
}

/// The app's live state.
pub struct Session {
    serial: SerialManager,
    store: WorkflowStore,
    demo: bool,
    good_log: String,
    test_log: String,
    capture: Option<Slot>,
    recorder: SessionRecorder,
    recorded: Option<RecordedSession>,
    terminal_slot: Option<Slot>,
    runner: WorkflowRunner,
    run_workflow: Option<Workflow>,
    run_step: i64,
    run_detail: String,
    history_good: Vec<String>,
    history_test: Vec<String>,
    line_ending: String,
    local_echo: bool,
    last_result: Option<WorkflowTestResult>,
    last_record: Option<RunRecord>,
    last_tested: Option<Workflow>,
    last_trace: Vec<String>,
    status: StatusInfo,
    pending: Vec<SessionEvent>,
    /// The current link loss (or user disconnect) was already handled; later reports of it are no-ops.
    link_down: bool,
}

impl Session {
    /// A disconnected session using `opener` for ports and `store` for workflows.
    pub fn new(opener: Box<dyn PortOpener>, store: WorkflowStore, demo: bool) -> Self {
        Self {
            serial: SerialManager::new(opener),
            store,
            demo,
            good_log: String::new(),
            test_log: String::new(),
            capture: None,
            recorder: SessionRecorder::new("\r\n"),
            recorded: None,
            terminal_slot: None,
            runner: WorkflowRunner::new(),
            run_workflow: None,
            run_step: -1,
            run_detail: String::new(),
            history_good: Vec::new(),
            history_test: Vec::new(),
            line_ending: "\r\n".into(),
            local_echo: true,
            last_result: None,
            last_record: None,
            last_tested: None,
            last_trace: Vec::new(),
            status: StatusInfo { text: "Disconnected".into(), tone: StatusTone::Idle },
            pending: Vec::new(),
            link_down: true,
        }
    }

    // ------------------------------------------------------------------ helpers

    fn log_mut(&mut self, slot: Slot) -> &mut String {
        match slot {
            Slot::Good => &mut self.good_log,
            Slot::Test => &mut self.test_log,
        }
    }

    fn history_mut(&mut self, slot: Slot) -> &mut Vec<String> {
        match slot {
            Slot::Good => &mut self.history_good,
            Slot::Test => &mut self.history_test,
        }
    }

    fn set_status(&mut self, text: impl Into<String>, tone: StatusTone) {
        let info = StatusInfo { text: text.into(), tone };
        if info != self.status {
            self.status = info.clone();
            self.pending.push(SessionEvent::Status(info));
        }
    }

    fn idle_status(&mut self) {
        match self.serial.current_config() {
            Some(cfg) if self.serial.is_connected() => self.set_status(format!("Connected to {} @ {}", cfg.port, cfg.baudrate), StatusTone::Ok),
            _ => self.set_status("Disconnected", StatusTone::Idle),
        }
    }

    fn append_log(&mut self, slot: Slot, text: &str) {
        if text.is_empty() {
            return;
        }
        self.log_mut(slot).push_str(text);
        if let Some(SessionEvent::LogAppend { slot: s, text: t }) = self.pending.last_mut() {
            if *s == slot {
                t.push_str(text);
                return;
            }
        }
        self.pending.push(SessionEvent::LogAppend { slot, text: text.into() });
    }

    fn replace_log(&mut self, slot: Slot, text: String) {
        *self.log_mut(slot) = text.clone();
        self.pending.push(SessionEvent::LogReplace { slot, text });
    }

    fn recorded_info(&self) -> Option<RecordedInfo> {
        self.recorded.as_ref().filter(|r| !r.steps.is_empty()).map(|r| RecordedInfo {
            count: r.steps.len(),
            commands: r.steps.iter().map(|s| s.command.clone()).collect(),
            steps: r.steps.clone(),
            line_ending: r.line_ending.clone(),
        })
    }

    fn capture_event(&self) -> CaptureEvent {
        CaptureEvent {
            capture: self.capture,
            recording_count: if self.capture.is_some() { self.recorder.command_count() } else { 0 },
            recorded: self.recorded_info(),
        }
    }

    fn run_state(&self) -> Option<RunState> {
        if !self.runner.is_running() {
            return None;
        }
        let wf = self.run_workflow.as_ref()?;
        Some(RunState {
            mode: self.runner.mode(),
            workflow_id: wf.id.clone(),
            step_index: self.run_step,
            total: wf.steps.len(),
            detail: self.run_detail.clone(),
        })
    }

    fn connection_event(&self) -> ConnectionEvent {
        let connected = self.serial.is_connected();
        ConnectionEvent { connected, config: if connected { self.serial.current_config() } else { None } }
    }

    /// Events produced by commands since the last call (also returned by [`Session::poll`]).
    pub fn take_events(&mut self) -> Vec<SessionEvent> {
        std::mem::take(&mut self.pending)
    }

    // ------------------------------------------------------------------ connection

    /// Open the port.
    pub fn connect(&mut self, config: &SerialConfig, now: f64) -> Result<(), String> {
        if self.runner.is_running() {
            self.abort_run("Disconnected by user", now);
        }
        if self.capture.is_some() {
            self.stop_capture();
        }
        // Drop stale reports (e.g. the queued event of a failed write) from the previous link.
        let _ = self.serial.drain_events();
        self.serial.connect(config)?;
        self.link_down = false;
        self.pending.push(SessionEvent::Connection(self.connection_event()));
        self.idle_status();
        Ok(())
    }

    /// Close the port, aborting a run and stopping a recording.
    pub fn disconnect(&mut self, now: f64) {
        if self.runner.is_running() {
            self.abort_run("Disconnected by user", now);
        }
        if self.capture.is_some() {
            self.stop_capture();
        }
        self.serial.disconnect();
        self.link_down = true;
        self.pending.push(SessionEvent::Connection(ConnectionEvent { connected: false, config: None }));
        self.set_status("Disconnected", StatusTone::Idle);
    }

    /// Line ending for typed commands and recordings, and local echo.
    pub fn configure_session(&mut self, line_ending: &str, local_echo: bool) {
        self.line_ending = line_ending.into();
        self.local_echo = local_echo;
    }

    // ------------------------------------------------------------------ capture & terminal

    /// Start recording into `slot`, or stop if it is already recording.
    pub fn toggle_capture(&mut self, slot: Slot) -> Result<(), String> {
        if self.capture == Some(slot) {
            self.stop_capture();
            return Ok(());
        }
        if self.runner.is_running() {
            return Err("Cannot record while a workflow is running.".into());
        }
        if self.capture.is_some() {
            self.stop_capture();
        }
        if !self.serial.is_connected() {
            return Err("Connect to a serial port first.".into());
        }
        self.terminal_slot = None;
        self.recorder.start(Some(&self.line_ending));
        self.replace_log(slot, String::new());
        self.capture = Some(slot);
        let port = self.serial.current_config().map(|c| format!(" on {}", c.port)).unwrap_or_default();
        self.set_status(format!("Recording {}{port}…", slot.label()), StatusTone::Recording);
        self.pending.push(SessionEvent::Capture(self.capture_event()));
        Ok(())
    }

    fn stop_capture(&mut self) {
        if self.capture.is_none() {
            return;
        }
        self.capture = None;
        let session = self.recorder.stop();
        if !session.steps.is_empty() {
            self.recorded = Some(session);
        }
        self.pending.push(SessionEvent::Capture(self.capture_event()));
        self.idle_status();
    }

    /// Send a typed command from a pane.
    pub fn send_command(&mut self, slot: Slot, command: &str, now: f64) -> Result<(), String> {
        if !self.serial.is_connected() {
            return Err("Not connected to a serial port.".into());
        }
        if self.runner.is_running() {
            return Err("A workflow is running.".into());
        }
        if self.capture.is_some_and(|c| c != slot) {
            return Err("The other pane is recording.".into());
        }
        let cmd = command.trim_end_matches(['\r', '\n']).to_string();
        let eol = self.line_ending.clone();
        if let Err(e) = self.serial.send_command(&cmd, &eol) {
            if e.starts_with(crate::serial::WRITE_TIMED_OUT) {
                // Flow control stalled the write: the link is still up.
                self.set_status(e.clone(), StatusTone::Warn);
                return Err(e);
            }
            let msg = format!("Write failed ({e})");
            self.handle_disconnect(&msg, now);
            return Err(msg);
        }
        if !cmd.is_empty() {
            let hist = self.history_mut(slot);
            if hist.last() != Some(&cmd) {
                hist.push(cmd.clone());
                let history = hist.clone();
                self.pending.push(SessionEvent::History { slot, history });
            }
        }
        if self.local_echo {
            self.append_log(slot, &format!("> {cmd}\n"));
        }
        if self.capture == Some(slot) && self.recorder.is_recording() {
            self.recorder.record_command(&cmd, Some(&eol), now);
            self.pending.push(SessionEvent::Capture(self.capture_event()));
        } else if self.capture.is_none() {
            self.terminal_slot = Some(slot);
        }
        let port = self.serial.current_config().map(|c| format!(" to {}", c.port)).unwrap_or_default();
        let preview = if cmd.is_empty() { "<Enter>" } else { cmd.as_str() };
        self.set_status(format!("Sent `{preview}`{port}"), StatusTone::Ok);
        Ok(())
    }

    /// Replace a pane's log (load file / paste / clear).
    pub fn set_log(&mut self, slot: Slot, text: &str) -> Result<(), String> {
        if self.runner.is_running() {
            return Err("Cannot change logs while a workflow is running.".into());
        }
        self.replace_log(slot, text.into());
        Ok(())
    }

    // ------------------------------------------------------------------ diff

    /// Side-by-side diff of both logs.
    pub fn diff(&self, options: &DiffOptions) -> DiffView {
        DiffView::from_result(&compute_side_by_side_diff(&self.good_log, &self.test_log, options))
    }

    /// Unified diff export text.
    pub fn diff_report(&self, options: &DiffOptions) -> String {
        format_unified_diff(&self.good_log, &self.test_log, options, GOOD_LABEL, TEST_LABEL)
    }

    // ------------------------------------------------------------------ runs

    /// Start a run of `workflow`.
    pub fn run_workflow(&mut self, workflow: Workflow, mode: RunMode, options: DiffOptions, now: f64) -> Result<(), String> {
        if !self.serial.is_connected() {
            return Err("Not connected to a serial port.".into());
        }
        if self.runner.is_running() {
            return Err("A workflow is already running.".into());
        }
        if self.capture.is_some() {
            return Err("Stop recording before running a workflow.".into());
        }
        if workflow.steps.is_empty() {
            return Err("Workflow has no commands to run.".into());
        }
        if let Err(e) = compile_program(&workflow.steps) {
            return Err(ScriptErrorInfo::new(&e, &workflow.steps).message);
        }
        self.terminal_slot = None;
        self.last_result = None;
        self.last_record = None;
        self.last_tested = None;
        self.last_trace.clear();
        match mode {
            RunMode::Baseline => self.replace_log(Slot::Good, String::new()),
            _ => {
                self.replace_log(Slot::Test, String::new());
                if workflow.has_baseline() {
                    let expected = if workflow.known_good_log.is_empty() { workflow.combined_expected_output() } else { workflow.known_good_log.clone() };
                    self.replace_log(Slot::Good, expected);
                }
            }
        }
        self.run_step = -1;
        self.run_detail.clear();
        self.run_workflow = Some(workflow.clone());
        match self.runner.start(workflow, mode, options, now) {
            Ok(action) => {
                self.pending.push(SessionEvent::Run(RunEvent { run: self.run_state(), messages: Vec::new() }));
                self.handle_action(action, now);
                Ok(())
            }
            Err(e) => {
                self.run_workflow = None;
                Err(e.to_string())
            }
        }
    }

    /// Abort the current run.
    pub fn stop_run(&mut self, now: f64) {
        if self.runner.is_running() {
            self.abort_run("Stopped by user", now);
        }
    }

    fn abort_run(&mut self, reason: &str, now: f64) {
        if !self.runner.is_running() {
            return;
        }
        let action = self.runner.abort(reason, now);
        self.handle_action(action, now);
    }

    /// Re-evaluate the last test run with new diff options.
    pub fn reevaluate(&mut self, options: &DiffOptions) -> Option<TestResultView> {
        let (wf, record) = (self.last_tested.as_ref()?, self.last_record.as_ref()?);
        let result = evaluate_run(wf, record, options, true);
        let view = TestResultView::from(&result);
        self.last_result = Some(result);
        Some(view)
    }

    /// Expected-vs-actual diff of one step of the last test result.
    pub fn step_diff(&self, step_index: usize, options: &DiffOptions) -> Option<DiffView> {
        let step = self.last_result.as_ref()?.step_results.get(step_index)?;
        Some(DiffView::from_result(&compute_side_by_side_diff(&step.expected_output, &step.actual_output, options)))
    }

    /// Plain-text report of the last test result.
    pub fn report_text(&self) -> Option<String> {
        self.last_result.as_ref().map(format_test_report)
    }

    /// Save the last recording as a new workflow.
    pub fn save_recorded(&mut self, name: &str) -> Result<Workflow, String> {
        let session = self.recorded.as_ref().filter(|r| !r.steps.is_empty()).ok_or("Nothing has been recorded yet.")?;
        let mut wf = session.to_workflow(name, "");
        self.store.upsert(&mut wf).map_err(|e| format!("Could not save workflow: {e}"))?;
        Ok(wf)
    }

    // ------------------------------------------------------------------ polling

    /// Process serial input and runner timers; call about every 40 ms.
    pub fn poll(&mut self, now: f64) -> Vec<SessionEvent> {
        for event in self.serial.drain_events() {
            match event {
                SerialEvent::Data(chunk) => self.handle_data(&chunk, now),
                SerialEvent::Disconnected(m) => self.handle_disconnect(&format!("Port disconnected ({m})"), now),
                SerialEvent::Error(m) => self.handle_disconnect(&format!("Serial error: {m}"), now),
            }
        }
        if self.runner.is_running() {
            let action = self.runner.tick(now);
            self.handle_action(action, now);
        }
        self.take_events()
    }

    fn handle_data(&mut self, chunk: &str, now: f64) {
        if self.runner.is_running() {
            self.runner.feed_output(chunk, now);
            let slot = if self.runner.mode() == RunMode::Baseline { Slot::Good } else { Slot::Test };
            self.append_log(slot, chunk);
        } else if let Some(slot) = self.capture {
            self.append_log(slot, chunk);
            self.recorder.record_output(chunk, now);
        } else if let Some(slot) = self.terminal_slot {
            self.append_log(slot, chunk);
        }
    }

    fn handle_disconnect(&mut self, message: &str, now: f64) {
        if self.link_down {
            return;
        }
        self.link_down = true;
        if self.runner.is_running() {
            self.abort_run(message, now);
        }
        if self.capture.is_some() {
            self.stop_capture();
        }
        self.pending.push(SessionEvent::Connection(ConnectionEvent { connected: false, config: None }));
        self.set_status(message, StatusTone::Warn);
    }

    fn handle_action(&mut self, action: RunnerAction, now: f64) {
        if !action.messages.is_empty() && action.kind != ActionKind::Complete {
            self.pending.push(SessionEvent::Run(RunEvent { run: self.run_state(), messages: action.messages.clone() }));
        }
        match action.kind {
            ActionKind::Idle => {}
            ActionKind::Wait => {
                let index = action.step_index.map_or(-1, |i| i as i64);
                if self.runner.is_running() && (action.detail != self.run_detail || index != self.run_step) {
                    self.run_step = index;
                    self.run_detail = action.detail.clone();
                    if !action.detail.is_empty() {
                        self.set_status(format!("Step {}: {}", index + 1, action.detail), StatusTone::Busy);
                    }
                    if action.messages.is_empty() {
                        self.pending.push(SessionEvent::Run(RunEvent { run: self.run_state(), messages: Vec::new() }));
                    }
                }
            }
            ActionKind::Send => self.handle_send(&action, now),
            ActionKind::Complete => self.handle_complete(action),
        }
    }

    fn handle_send(&mut self, action: &RunnerAction, now: f64) {
        let index = action.step_index.unwrap_or(0);
        self.run_step = index as i64;
        self.run_detail.clear();
        let total = self.run_workflow.as_ref().map_or(0, |w| w.steps.len());
        self.set_status(format!("Running step {}/{}: `{}`", index + 1, total, action.command), StatusTone::Busy);
        if action.messages.is_empty() {
            self.pending.push(SessionEvent::Run(RunEvent { run: self.run_state(), messages: Vec::new() }));
        }
        if let Err(e) = self.serial.send_command(&action.command, &action.line_ending) {
            if e.starts_with(crate::serial::WRITE_TIMED_OUT) {
                // Flow control stalled the write: stop the run but keep the link up.
                self.abort_run(&e, now);
                return;
            }
            let msg = format!("Write failed ({e})");
            self.abort_run(&msg, now);
            self.handle_disconnect(&msg, now);
            return;
        }
        if self.local_echo {
            let slot = if self.runner.mode() == RunMode::Baseline { Slot::Good } else { Slot::Test };
            self.append_log(slot, &format!("> {}\n", action.command));
        }
    }

    fn handle_complete(&mut self, action: RunnerAction) {
        let mode = self.runner.mode();
        let workflow = self.run_workflow.take();
        if let Some(rec) = &action.record {
            self.last_trace = rec.trace.clone();
        }
        let aborted = action.record.as_ref().is_some_and(|r| r.aborted) || action.result.as_ref().is_some_and(|r| r.aborted);
        let mut complete = RunComplete {
            mode,
            aborted,
            result: None,
            captured_steps: None,
            captured_full_log: action.captured_full_log.clone(),
            saved_workflow: None,
            ran_commands: 0,
            check_failures: action.record.as_ref().map_or(0, RunRecord::check_failures),
            trace: self.last_trace.clone(),
        };
        let mut warning = None;
        if mode == RunMode::Baseline {
            if let Some(steps) = action.captured_steps {
                self.replace_log(Slot::Good, action.captured_full_log.clone());
                complete.ran_commands = match &action.record {
                    Some(rec) => steps.iter().enumerate().filter(|(i, s)| s.is_command() && rec.executed.get(*i).copied().unwrap_or(false)).count(),
                    None => steps.len(),
                };
                if let Some(wf) = &workflow {
                    let saved = self.store.load_all().map(|all| all.iter().any(|w| w.id == wf.id)).unwrap_or(false);
                    if saved {
                        let mut updated = Workflow {
                            id: wf.id.clone(),
                            name: wf.name.clone(),
                            steps: steps.clone(),
                            description: wf.description.clone(),
                            line_ending: wf.line_ending.clone(),
                            known_good_log: action.captured_full_log.clone(),
                            baseline_captured: true,
                            created_at: wf.created_at.clone(),
                            updated_at: wf.updated_at.clone(),
                            script_text: if script_matches_steps(&wf.script_text, &steps) { wf.script_text.clone() } else { String::new() },
                        };
                        match self.store.upsert(&mut updated) {
                            Ok(_) => complete.saved_workflow = Some(updated),
                            Err(e) => warning = Some(format!("Baseline captured but could not be saved: {e}")),
                        }
                    }
                }
                complete.captured_steps = Some(steps);
            }
        } else if let Some(result) = action.result {
            self.replace_log(Slot::Test, result.full_actual_log.clone());
            if workflow.as_ref().is_some_and(Workflow::has_baseline) {
                self.replace_log(Slot::Good, result.full_expected_log.clone());
            }
            complete.result = Some(TestResultView::from(&result));
            self.last_result = Some(result);
            self.last_record = action.record;
            self.last_tested = workflow;
        }
        self.run_detail.clear();
        self.run_step = -1;
        self.pending.push(SessionEvent::Run(RunEvent { run: None, messages: action.messages }));
        self.pending.push(SessionEvent::RunComplete(Box::new(complete)));
        self.idle_status();
        if let Some(w) = warning {
            self.set_status(w, StatusTone::Warn);
        }
    }

    // ------------------------------------------------------------------ snapshot

    /// Full state for startup and resync.
    pub fn snapshot(&self) -> SessionSnapshot {
        let conn = self.connection_event();
        SessionSnapshot {
            version: APP_VERSION.into(),
            demo: self.demo,
            connected: conn.connected,
            config: conn.config,
            status: self.status.clone(),
            logs: Logs { good: self.good_log.clone(), test: self.test_log.clone() },
            capture: self.capture,
            recording_count: if self.capture.is_some() { self.recorder.command_count() } else { 0 },
            recorded: self.recorded_info(),
            run: self.run_state(),
            last_result: self.last_result.as_ref().map(TestResultView::from),
            last_trace: self.last_trace.clone(),
            history: History { good: self.history_good.clone(), test: self.history_test.clone() },
        }
    }
}
