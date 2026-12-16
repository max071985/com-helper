//! Deterministic capture at the serial I/O layer: output that arrived before a run is not
//! step 1's reply, output is timed by arrival rather than by poll, a stalled write does not
//! corrupt the next command, and finishing a run does not clobber unrelated state.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use comboard_core::diff::DiffOptions;
use comboard_core::serial::{PortHalves, PortOpener, SerialConfig, WRITE_TIMED_OUT};
use comboard_core::session::{RunComplete, Session, SessionEvent, Slot, TRANSIENT_ID};
use comboard_core::{ReevalJob, ReevalOutcome};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::{RunMode, Workflow, WorkflowStep, new_id};

/// A scripted board whose output the test can also inject directly.
#[derive(Clone, Default)]
struct Board {
    /// Sends to the host, as if the board printed it.
    to_host: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
    /// Complete lines the board received.
    lines: Arc<Mutex<Vec<String>>>,
    /// `Some(n)`: accept `n` more bytes, then time out (flow control stalled).
    stall_after: Arc<Mutex<Option<usize>>>,
    /// `Some(d)`: the next write blocks for `d` before the board takes the bytes.
    write_delay: Arc<Mutex<Option<Duration>>>,
}

impl Board {
    fn print(&self, text: &str) {
        let tx = self.to_host.lock().unwrap().clone().expect("connected");
        tx.send(text.as_bytes().to_vec()).unwrap();
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

struct Ports(Board);

struct Reader {
    rx: Receiver<Vec<u8>>,
    left: Vec<u8>,
}

impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.is_empty() {
            match self.rx.recv_timeout(Duration::from_millis(10)) {
                Ok(chunk) => self.left = chunk,
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        let n = buf.len().min(self.left.len());
        buf[..n].copy_from_slice(&self.left[..n]);
        self.left.drain(..n);
        Ok(n)
    }
}

struct Writer {
    board: Board,
    tx: Sender<Vec<u8>>,
    line: Vec<u8>,
    replies: HashMap<&'static str, &'static str>,
}

impl Write for Writer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Some(delay) = self.board.write_delay.lock().unwrap().take() {
            thread::sleep(delay);
        }
        let mut data = data;
        if let Some(budget) = self.board.stall_after.lock().unwrap().as_mut() {
            if *budget == 0 {
                return Err(io::ErrorKind::TimedOut.into());
            }
            let take = data.len().min(*budget);
            *budget -= take;
            data = &data[..take];
        }
        for &b in data {
            if b == b'\r' || b == b'\n' {
                if self.line.is_empty() {
                    continue;
                }
                let cmd = String::from_utf8_lossy(&std::mem::take(&mut self.line)).to_string();
                let reply = self.replies.get(cmd.as_str()).map_or_else(|| format!("ERR {cmd}"), |r| r.to_string());
                self.board.lines.lock().unwrap().push(cmd);
                let _ = self.tx.send(format!("{reply}\r\n> ").into_bytes());
            } else {
                self.line.push(b);
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PortOpener for Ports {
    fn open(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
        let (tx, rx) = mpsc::channel();
        *self.0.to_host.lock().unwrap() = Some(tx.clone());
        let replies = HashMap::from([("version", "FW v1.0"), ("status", "State=READY")]);
        Ok(PortHalves {
            reader: Box::new(Reader { rx, left: Vec::new() }),
            writer: Box::new(Writer { board: self.0.clone(), tx, line: Vec::new(), replies }),
        })
    }
}

struct Rig {
    session: Session,
    board: Board,
    store: WorkflowStore,
    clock: Instant,
    events: Vec<SessionEvent>,
}

fn rig() -> Rig {
    let board = Board::default();
    let store = WorkflowStore::new(std::env::temp_dir().join(format!("comboard_determinism_{}.json", new_id())));
    let session = Session::new(Box::new(Ports(board.clone())), store.clone(), false);
    let mut r = Rig { session, board, store, clock: Instant::now(), events: Vec::new() };
    let now = r.now();
    r.session.connect(&SerialConfig { port: "FAKE".into(), ..SerialConfig::default() }, now).expect("connect");
    r.absorb();
    r
}

impl Rig {
    fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    fn absorb(&mut self) {
        let ev = self.session.take_events();
        self.events.extend(ev);
    }

    fn poll(&mut self) {
        let now = self.now();
        let ev = self.session.poll(now);
        self.events.extend(ev);
    }

    fn pump_until(&mut self, what: &str, done: impl Fn(&Session, &[SessionEvent]) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            self.poll();
            if done(&self.session, &self.events) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn run_to_completion(&mut self) -> RunComplete {
        self.events.clear();
        self.pump_until("run complete", |_, ev| ev.iter().any(|e| e.name() == "session://run-complete"));
        self.events
            .iter()
            .rev()
            .find_map(|e| match e {
                SessionEvent::RunComplete(c) => Some((**c).clone()),
                _ => None,
            })
            .unwrap()
    }
}

fn wf(name: &str, cmds: &[&str]) -> Workflow {
    let steps = cmds.iter().map(|c| WorkflowStep { wait_ms: 300, ..WorkflowStep::command(*c) }).collect();
    Workflow::new(new_id(), name, steps)
}

fn first_output(done: &RunComplete) -> String {
    done.captured_steps.as_ref().expect("captured steps")[0].expected_output.clone()
}

#[test]
fn output_queued_before_the_run_is_not_step_one_output() {
    let mut r = rig();
    // Printed by the board just before Run is clicked and not yet polled.
    r.board.print("[async] link up\r\n> ");
    thread::sleep(Duration::from_millis(50));
    r.session.run_workflow(wf("Async", &["version", "status"]), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.absorb();
    let run = r.session.snapshot().run.expect("run waits for quiet");
    assert_eq!(run.step_index, -1);
    assert!(run.detail.contains("quiet"), "{}", run.detail);
    assert!(r.board.lines().is_empty(), "nothing sent while the board was still talking");

    let done = r.run_to_completion();
    assert!(!done.aborted);
    let out = first_output(&done);
    assert!(out.contains("FW v1.0") && !out.contains("[async]"), "{out:?}");
    assert!(!done.captured_full_log.contains("[async]"));
    let steps = done.captured_steps.unwrap();
    assert!(steps[1].expected_output.contains("READY") && !steps[1].expected_output.contains("FW v1.0"));
    assert_eq!(r.board.lines(), ["version", "status"]);
}

#[test]
fn run_waits_for_a_streaming_board_to_go_quiet() {
    let mut r = rig();
    let board = r.board.clone();
    let streamer = thread::spawn(move || {
        for i in 0..8 {
            board.print(&format!("sample {i}\r\n"));
            thread::sleep(Duration::from_millis(60));
        }
    });
    thread::sleep(Duration::from_millis(30));
    r.session.run_workflow(wf("Stream", &["version"]), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    // While waiting, the stream shows in the pane but nothing is sent.
    r.pump_until("stream in pane", |s, _| s.snapshot().logs.good.contains("sample 3"));
    assert!(r.board.lines().is_empty());
    streamer.join().unwrap();
    let done = r.run_to_completion();
    assert!(!done.aborted);
    let out = first_output(&done);
    assert!(out.contains("FW v1.0") && !out.contains("sample"), "{out:?}");
    assert!(!r.session.snapshot().logs.good.contains("sample"), "the run's log replaces the pane");
}

#[test]
fn quiet_wait_is_capped_and_stop_aborts_it() {
    let mut r = rig();
    let board = r.board.clone();
    let stop = Arc::new(Mutex::new(false));
    let stop_flag = stop.clone();
    let streamer = thread::spawn(move || {
        while !*stop_flag.lock().unwrap() {
            board.print("noise\r\n");
            thread::sleep(Duration::from_millis(40));
        }
    });
    thread::sleep(Duration::from_millis(30));
    let asked = Instant::now();
    r.session.run_workflow(wf("Noisy", &["version"]), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.pump_until("first send", |s, _| s.snapshot().run.is_some_and(|run| run.step_index == 0));
    let waited = asked.elapsed();
    assert!(waited >= Duration::from_millis(2900) && waited < Duration::from_millis(4500), "{waited:?}");
    r.run_to_completion();

    // Stop while waiting: the run completes as aborted without sending anything.
    let sent = r.board.lines().len();
    r.session.run_workflow(wf("Noisy", &["version"]), RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    assert!(r.session.snapshot().run.is_some());
    r.events.clear();
    r.session.stop_run(r.now());
    r.absorb();
    *stop.lock().unwrap() = true;
    streamer.join().unwrap();
    let done = r
        .events
        .iter()
        .find_map(|e| match e {
            SessionEvent::RunComplete(c) => Some((**c).clone()),
            _ => None,
        })
        .expect("run complete");
    assert!(done.aborted);
    let result = done.result.unwrap();
    assert_eq!(result.abort_reason, "Stopped by user");
    // Aborted before step 1 started: no step ran, so none failed.
    assert!(result.steps.iter().all(|st| st.skipped && st.error.is_none()), "{:?}", result.steps);
    assert!(!result.trace.iter().any(|l| l.contains("step 1: send")), "{:?}", result.trace);
    assert!(r.session.snapshot().run.is_none());
    assert_eq!(r.board.lines().len(), sent, "nothing was sent");
}

#[test]
fn recorded_wait_follows_arrival_time_not_poll_time() {
    let mut r = rig();
    r.session.toggle_capture(Slot::Good).unwrap();
    r.session.send_command(Slot::Good, "version", r.now()).unwrap();
    // The reply arrives at once, but the poll is late.
    thread::sleep(Duration::from_millis(400));
    r.poll();
    assert!(r.session.snapshot().logs.good.contains("FW v1.0"));
    r.session.toggle_capture(Slot::Good).unwrap();
    let wait = r.session.snapshot().recorded.unwrap().steps[0].wait_ms;
    // Poll-time stamping would give about 400 + 250 ms.
    assert!(wait < 450, "{wait}");
}

/// `version` (the board replies at once) waiting for its reply with a 250 ms timeout.
fn quick_reply_wf() -> Workflow {
    let step = WorkflowStep { until: "\"FW v1.0\"".into(), timeout_ms: 250, ..WorkflowStep::command("version") };
    Workflow::new(new_id(), "Quick", vec![step])
}

/// Start `wf` in Check mode and poll until its first command was written.
fn start_check(r: &mut Rig, wf: Workflow) {
    r.session.run_workflow(wf, RunMode::Check, DiffOptions::default(), r.now()).unwrap();
    r.pump_until("first send", |s, _| s.snapshot().run.is_some_and(|run| run.step_index == 0));
}

#[test]
fn step_timeout_counts_from_when_the_write_returned() {
    let mut r = rig();
    // The write blocks for longer than the whole timeout; the reply comes right after it.
    *r.board.write_delay.lock().unwrap() = Some(Duration::from_millis(400));
    start_check(&mut r, quick_reply_wf());
    let done = r.run_to_completion();
    let result = done.result.expect("check result");
    assert!(result.passed, "{:?}\n{}", result.steps, result.trace.join("\n"));
    assert!(result.steps[0].duration_ms < 250, "{:?}", result.steps[0]);
}

#[test]
fn a_reply_polled_after_the_deadline_is_timed_by_its_arrival() {
    let mut r = rig();
    start_check(&mut r, quick_reply_wf());
    // The reply arrives at once, but the next poll comes after the deadline.
    thread::sleep(Duration::from_millis(500));
    let done = r.run_to_completion();
    let result = done.result.expect("check result");
    assert!(result.passed, "{:?}\n{}", result.steps, result.trace.join("\n"));
}

#[test]
fn stalled_write_does_not_prefix_the_next_command() {
    let mut r = rig();
    *r.board.stall_after.lock().unwrap() = Some(3);
    let err = r.session.send_command(Slot::Test, "reboot", r.now()).unwrap_err();
    assert!(err.starts_with(WRITE_TIMED_OUT), "{err}");
    assert!(r.session.snapshot().connected, "a stalled write keeps the link up");
    // Still stalled: the flush itself times out, and the line stays marked dirty.
    *r.board.stall_after.lock().unwrap() = Some(0);
    assert!(r.session.send_command(Slot::Test, "status", r.now()).unwrap_err().starts_with(WRITE_TIMED_OUT));
    *r.board.stall_after.lock().unwrap() = None;
    r.session.send_command(Slot::Test, "status", r.now()).unwrap();
    assert_eq!(r.board.lines(), ["reb", "status"]);

    // Before a run, the partial line is terminated and its reply kept out of step 1.
    *r.board.stall_after.lock().unwrap() = Some(2);
    assert!(r.session.send_command(Slot::Test, "reboot", r.now()).is_err());
    *r.board.stall_after.lock().unwrap() = None;
    r.pump_until("status reply", |s, _| s.snapshot().logs.test.contains("READY"));
    r.session.run_workflow(wf("After stall", &["version"]), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    let done = r.run_to_completion();
    let out = first_output(&done);
    assert!(out.contains("FW v1.0") && !out.contains("ERR"), "{out:?}");
    assert_eq!(r.board.lines(), ["reb", "status", "re", "version"]);
}

#[test]
fn baseline_keeps_a_rename_saved_during_the_run() {
    let mut r = rig();
    let mut flow = wf("Boot", &["version", "status"]);
    flow.script_text = "version\n@wait 300\nstatus\n@wait 300\n".into();
    r.store.upsert(&mut flow).unwrap();
    r.session.run_workflow(flow.clone(), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.pump_until("first step", |s, _| s.snapshot().run.is_some_and(|run| run.step_index == 0));

    let mut renamed = flow.clone();
    renamed.name = "Boot v2".into();
    renamed.description = "edited during the run".into();
    r.store.upsert(&mut renamed).unwrap();

    let done = r.run_to_completion();
    let saved = done.saved_workflow.expect("saved");
    assert_eq!(saved.name, "Boot v2");
    let stored = &r.store.load_all().unwrap()[0];
    assert_eq!(stored.name, "Boot v2");
    assert_eq!(stored.description, "edited during the run");
    assert!(stored.baseline_captured);
    assert!(stored.known_good_log.contains("FW v1.0"));
    assert!(stored.steps[1].expected_output.contains("READY"));
    assert_eq!(stored.script_text, flow.script_text);

    // A workflow deleted during the run is not brought back.
    r.session.run_workflow(stored.clone(), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.store.delete(&flow.id).unwrap();
    let done = r.run_to_completion();
    assert!(done.saved_workflow.is_none());
    assert!(r.store.load_all().unwrap().is_empty());
}

#[test]
fn test_run_without_baseline_drops_another_workflows_known_good_pane() {
    let mut r = rig();
    r.session.run_workflow(wf("A", &["version"]), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.run_to_completion();
    assert!(r.session.snapshot().logs.good.contains("FW v1.0"));

    // B has no baseline: A's output in the Known-Good pane is not B's reference.
    let b = wf("B", &["status"]);
    r.session.run_workflow(b.clone(), RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    assert_eq!(r.session.snapshot().logs.good, "");
    r.run_to_completion();
    assert_eq!(r.session.snapshot().logs.good, "");

    // A reference log the user loaded is kept.
    r.session.set_log(Slot::Good, "reference\n").unwrap();
    r.session.run_workflow(b, RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    r.run_to_completion();
    assert_eq!(r.session.snapshot().logs.good, "reference\n");
}

#[test]
fn unsaved_workflows_never_share_a_known_good_pane() {
    let mut r = rig();
    // Unsaved workflows all carry the UI's placeholder id.
    let mut a = wf("A", &["version"]);
    a.id = TRANSIENT_ID.into();
    r.session.run_workflow(a, RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.run_to_completion();
    assert!(r.session.snapshot().logs.good.contains("FW v1.0"));
    let mut b = wf("B", &["status"]);
    b.id = TRANSIENT_ID.into();
    r.session.run_workflow(b, RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    assert_eq!(r.session.snapshot().logs.good, "", "A's output is not B's reference");
    r.run_to_completion();

    // A stopped Baseline run leaves partial output that is no one's reference, not even its own.
    let c = wf("C", &["version"]);
    r.session.run_workflow(c.clone(), RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.session.stop_run(r.now());
    r.absorb();
    r.session.set_log(Slot::Test, "").unwrap();
    r.session.run_workflow(c, RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    assert_eq!(r.session.snapshot().logs.good, "");
    r.run_to_completion();
}

#[test]
fn baseline_that_cannot_be_saved_says_so() {
    let mut r = rig();
    let mut flow = wf("Boot", &["version"]);
    r.store.upsert(&mut flow).unwrap();
    // workflows.json can no longer be read (e.g. over the size limit): not a silent "not saved".
    std::fs::remove_file(&r.store.path).unwrap();
    std::fs::create_dir(&r.store.path).unwrap();
    r.session.run_workflow(flow, RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    let done = r.run_to_completion();
    assert!(done.captured_steps.is_some() && done.saved_workflow.is_none());
    let status = r.session.snapshot().status;
    assert!(status.text.starts_with("Baseline captured but could not be saved"), "{status:?}");
    let _ = std::fs::remove_dir(&r.store.path);
}

#[test]
fn recorded_steps_follow_the_workflow_line_ending() {
    let mut r = rig();
    r.session.configure_session("\r\n", true);
    r.session.toggle_capture(Slot::Good).unwrap();
    r.session.send_command(Slot::Good, "version", r.now()).unwrap();
    r.pump_until("version reply", |s, _| s.snapshot().logs.good.contains("FW v1.0"));
    // The terminal's line ending changed mid-recording: that step keeps what it was sent with.
    r.session.configure_session("\n", true);
    r.session.send_command(Slot::Good, "status", r.now()).unwrap();
    r.pump_until("status reply", |s, _| s.snapshot().logs.good.contains("READY"));
    // Sent with no line ending: a plain command is never pinned to that (the script would show
    // a plain line that silently gets no Enter).
    r.session.configure_session("", true);
    r.session.send_command(Slot::Good, "version", r.now()).unwrap();
    r.session.toggle_capture(Slot::Good).unwrap();
    let recorded = r.session.snapshot().recorded.unwrap();
    assert_eq!(recorded.line_ending, "\r\n");
    let eols: Vec<Option<&str>> = recorded.steps.iter().map(|s| s.line_ending.as_deref()).collect();
    assert_eq!(eols, [None, Some("\n"), None]);
}

#[test]
fn reevaluation_runs_off_the_session_and_stale_results_are_dropped() {
    fn assert_send<T: Send + 'static>() {}
    assert_send::<ReevalJob>();
    assert_send::<ReevalOutcome>();

    let mut r = rig();
    let mut flow = wf("Smoke", &["version"]);
    flow.steps[0].expected_output = "FW v1.0".into();
    flow.steps[0].has_baseline = Some(true);
    r.session.run_workflow(flow.clone(), RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    r.run_to_completion();
    assert!(r.session.snapshot().last_result.is_some());

    let opts = DiffOptions { ignore_case: true, ..DiffOptions::default() };
    let older = r.session.reevaluate_snapshot().expect("job").with_options(opts);
    let newer = r.session.reevaluate_snapshot().expect("job").with_options(opts);
    let (older, newer) = (older.compute(), newer.compute());
    assert_eq!(older.view, newer.view);
    assert!(r.session.apply_reevaluation(newer));
    assert!(!r.session.apply_reevaluation(older), "a later request was already applied");
    assert_eq!(r.session.reevaluate(&opts).as_ref(), r.session.snapshot().last_result.as_ref());
    // Without new options a job re-evaluates with those of the current result.
    assert_eq!(r.session.reevaluate_snapshot().unwrap().options, opts);

    // A run started meanwhile replaces the result the job was based on.
    let job = r.session.reevaluate_snapshot().expect("job");
    r.session.run_workflow(flow, RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    r.run_to_completion();
    assert!(!r.session.apply_reevaluation(job.compute()));
}
