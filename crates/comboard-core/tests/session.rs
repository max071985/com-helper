//! Session behaviour against an in-memory scripted board.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comboard_core::diff::DiffOptions;
use comboard_core::serial::{PortHalves, PortOpener, SerialConfig};
use comboard_core::session::{RunComplete, Session, SessionEvent, Slot};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::{RunMode, Workflow, WorkflowStep, new_id};

#[derive(Clone, Default)]
struct Flags {
    fail_writes: Arc<AtomicBool>,
    drop_link: Arc<AtomicBool>,
}

struct FakePorts {
    flags: Flags,
    replies: HashMap<String, String>,
}

struct FakeReader {
    rx: Receiver<Vec<u8>>,
    left: VecDeque<u8>,
    flags: Flags,
}

struct FakeWriter {
    tx: Sender<Vec<u8>>,
    line: Vec<u8>,
    flags: Flags,
    replies: HashMap<String, String>,
}

impl Read for FakeReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.flags.drop_link.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "cable pulled"));
        }
        if self.left.is_empty() {
            match self.rx.recv_timeout(Duration::from_millis(10)) {
                Ok(chunk) => self.left.extend(chunk),
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        let n = buf.len().min(self.left.len());
        for b in buf.iter_mut().take(n) {
            *b = self.left.pop_front().unwrap_or(0);
        }
        Ok(n)
    }
}

impl Write for FakeWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.flags.fail_writes.load(Ordering::SeqCst) {
            return Err(io::Error::other("device removed"));
        }
        for &b in data {
            if b == b'\r' || b == b'\n' {
                if self.line.is_empty() {
                    continue;
                }
                let cmd = String::from_utf8_lossy(&std::mem::take(&mut self.line)).to_string();
                let reply = self.replies.get(&cmd).cloned().unwrap_or_else(|| format!("ERR {cmd}"));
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

impl PortOpener for FakePorts {
    fn open(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
        let (tx, rx) = mpsc::channel();
        Ok(PortHalves {
            reader: Box::new(FakeReader { rx, left: VecDeque::new(), flags: self.flags.clone() }),
            writer: Box::new(FakeWriter { tx, line: Vec::new(), flags: self.flags.clone(), replies: self.replies.clone() }),
        })
    }
}

struct Rig {
    session: Session,
    flags: Flags,
    store: WorkflowStore,
    clock: Instant,
    events: Arc<Mutex<Vec<SessionEvent>>>,
}

fn rig() -> Rig {
    let replies: HashMap<String, String> = [("version", "FW v1.0"), ("status", "State=READY"), ("temp", "T=40C")]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let flags = Flags::default();
    let path = std::env::temp_dir().join(format!("comboard_session_{}.json", new_id()));
    let store = WorkflowStore::new(path);
    let session = Session::new(Box::new(FakePorts { flags: flags.clone(), replies }), store.clone(), false);
    let mut r = Rig { session, flags, store, clock: Instant::now(), events: Arc::default() };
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
        self.events.lock().unwrap().extend(ev);
    }

    /// Poll until `done` holds for the snapshot (or panic after 8 s).
    fn pump_until(&mut self, what: &str, done: impl Fn(&Session, &[SessionEvent]) -> bool) {
        let end = Instant::now() + Duration::from_secs(8);
        loop {
            let now = self.now();
            let ev = self.session.poll(now);
            self.events.lock().unwrap().extend(ev);
            if done(&self.session, &self.events.lock().unwrap()) {
                return;
            }
            assert!(Instant::now() < end, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn complete(&self) -> Option<RunComplete> {
        self.events.lock().unwrap().iter().rev().find_map(|e| match e {
            SessionEvent::RunComplete(c) => Some((**c).clone()),
            _ => None,
        })
    }
}

fn wf(name: &str, cmds: &[&str], wait: i64) -> Workflow {
    let steps = cmds.iter().map(|c| WorkflowStep { wait_ms: wait, ..WorkflowStep::command(*c) }).collect();
    Workflow::new(new_id(), name, steps)
}

#[test]
fn capture_records_commands_and_saves_workflow() {
    let mut r = rig();
    let now = r.now();
    r.session.toggle_capture(Slot::Good).unwrap();
    assert_eq!(r.session.snapshot().capture, Some(Slot::Good));
    assert!(r.session.snapshot().status.text.starts_with("Recording Known-Good Board on FAKE"));
    r.session.send_command(Slot::Good, "version", now).unwrap();
    r.pump_until("version reply", |s, _| s.snapshot().logs.good.contains("FW v1.0"));
    let now = r.now();
    r.session.send_command(Slot::Good, "status", now).unwrap();
    r.pump_until("status reply", |s, _| s.snapshot().logs.good.contains("READY"));
    assert_eq!(r.session.snapshot().recording_count, 2);
    assert!(r.session.send_command(Slot::Test, "temp", r.now()).is_err(), "other pane is locked while recording");

    r.session.toggle_capture(Slot::Good).unwrap();
    let snap = r.session.snapshot();
    assert_eq!(snap.capture, None);
    assert_eq!(snap.recorded.as_ref().map(|i| i.commands.clone()), Some(vec!["version".to_string(), "status".to_string()]));
    let info = snap.recorded.as_ref().unwrap();
    assert_eq!(info.steps.len(), 2);
    assert_eq!(info.line_ending, "\r\n");
    assert_eq!(serde_json::to_value(info).unwrap()["steps"][0]["command"], "version");
    assert_eq!(snap.status.text, "Connected to FAKE @ 115200");

    let saved = r.session.save_recorded("  My rec ").unwrap();
    assert_eq!(saved.name, "My rec");
    assert!(saved.has_baseline());
    assert_eq!(r.store.load_all().unwrap().len(), 1);
    assert!(saved.steps[0].expected_output.contains("FW v1.0"));
}

#[test]
fn terminal_send_echoes_routes_replies_and_dedupes_history() {
    let mut r = rig();
    for _ in 0..2 {
        let now = r.now();
        r.session.send_command(Slot::Test, "temp", now).unwrap();
    }
    r.session.send_command(Slot::Test, "", r.now()).unwrap();
    r.pump_until("replies", |s, _| s.snapshot().logs.test.matches("T=40C").count() == 2);
    let snap = r.session.snapshot();
    assert!(snap.logs.test.starts_with("> temp\n> temp\n> \n"), "{:?}", snap.logs.test);
    assert_eq!(snap.history.test, vec!["temp".to_string()]);
    assert_eq!(snap.logs.good, "");
    assert_eq!(snap.status.text, "Sent `<Enter>` to FAKE");
    let events = r.events.lock().unwrap();
    assert!(events.iter().any(|e| e.name() == "session://history"));
}

#[test]
fn baseline_then_test_run_of_saved_workflow() {
    let mut r = rig();
    let mut flow = wf("Smoke", &["version", "status"], 300);
    flow.script_text = "version\n@wait 300\nstatus\n@wait 300\n".into();
    r.store.upsert(&mut flow).unwrap();
    let opts = DiffOptions::default();

    r.session.run_workflow(flow.clone(), RunMode::Baseline, opts, r.now()).unwrap();
    assert!(r.session.run_workflow(flow.clone(), RunMode::Baseline, opts, r.now()).is_err(), "already running");
    r.pump_until("baseline", |_, ev| ev.iter().any(|e| e.name() == "session://run-complete"));
    let done = r.complete().unwrap();
    assert!(!done.aborted);
    assert_eq!(done.ran_commands, 2);
    let saved = done.saved_workflow.expect("saved workflow");
    assert!(saved.baseline_captured);
    let stored = &r.store.load_all().unwrap()[0];
    assert_eq!(stored.id, flow.id);
    assert!(stored.known_good_log.contains("FW v1.0"));
    assert!(stored.steps[1].expected_output.contains("READY"));
    assert_eq!(r.session.snapshot().status.text, "Connected to FAKE @ 115200");
    assert!(r.session.snapshot().run.is_none());

    r.events.lock().unwrap().clear();
    r.session.run_workflow(stored.clone(), RunMode::Test, opts, r.now()).unwrap();
    assert!(r.session.snapshot().logs.good.contains("FW v1.0"), "good log preloaded with the baseline");
    r.pump_until("test run", |_, ev| ev.iter().any(|e| e.name() == "session://run-complete"));
    let done = r.complete().unwrap();
    let result = done.result.expect("result");
    assert!(result.passed, "{result:?}");
    assert!(done.saved_workflow.is_none());
    assert!(r.session.snapshot().logs.test.contains("T=") || r.session.snapshot().logs.test.contains("READY"));

    let again = r.session.reevaluate(&DiffOptions { ignore_case: true, ..opts }).expect("re-evaluated");
    assert_eq!(again.total_steps, 2);
    let diff = r.session.step_diff(0, &opts).expect("step diff");
    assert!(diff.stats.is_identical);
    assert!(r.session.step_diff(9, &opts).is_none());
    assert!(r.session.report_text().unwrap().contains("Smoke"));
    assert!(r.session.diff_report(&opts).contains("Known-Good Board"));
    assert!(!r.session.diff(&opts).rows.is_empty());
}

#[test]
fn unsaved_baseline_is_not_stored_and_compile_errors_are_refused() {
    let mut r = rig();
    let flow = wf("Transient", &["version"], 300);
    r.session.run_workflow(flow, RunMode::Baseline, DiffOptions::default(), r.now()).unwrap();
    r.pump_until("baseline", |_, ev| ev.iter().any(|e| e.name() == "session://run-complete"));
    let done = r.complete().unwrap();
    assert!(done.saved_workflow.is_none());
    assert!(done.captured_steps.is_some());
    assert!(r.store.load_all().unwrap().is_empty());

    let broken = Workflow::new("x", "Broken", vec![WorkflowStep::control("end", "")]);
    let err = r.session.run_workflow(broken, RunMode::Test, DiffOptions::default(), r.now()).unwrap_err();
    assert!(err.contains("Step 1"), "{err}");
}

#[test]
fn disconnect_mid_run_aborts_with_message() {
    let mut r = rig();
    let flow = wf("Slow", &["version", "status"], 4000);
    r.session.run_workflow(flow, RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    r.pump_until("first step", |s, _| s.snapshot().run.is_some_and(|run| run.step_index == 0));
    r.flags.drop_link.store(true, Ordering::SeqCst);
    r.pump_until("abort", |_, ev| ev.iter().any(|e| e.name() == "session://run-complete"));
    let done = r.complete().unwrap();
    assert!(done.aborted);
    let result = done.result.unwrap();
    assert!(result.aborted);
    assert!(result.abort_reason.starts_with("Port disconnected ("), "{}", result.abort_reason);
    let snap = r.session.snapshot();
    assert!(!snap.connected && snap.run.is_none());
    assert!(snap.status.text.starts_with("Port disconnected ("));
    assert_eq!(serde_json::to_value(&snap.status).unwrap()["tone"], "warn");
    let events = r.events.lock().unwrap();
    assert!(events.iter().any(|e| matches!(e, SessionEvent::Connection(c) if !c.connected)));
}

#[test]
fn write_failure_aborts_run_and_reports_error() {
    let mut r = rig();
    r.flags.fail_writes.store(true, Ordering::SeqCst);
    let err = r.session.send_command(Slot::Good, "version", r.now()).unwrap_err();
    assert!(err.starts_with("Write failed ("), "{err}");
    assert!(!r.session.snapshot().connected);
    // The write failure also queued a serial event; it must not overwrite the status or repeat the event.
    r.absorb();
    let before = r.events.lock().unwrap().len();
    r.session.poll(r.now());
    r.absorb();
    assert_eq!(r.events.lock().unwrap().len(), before, "disconnect handled twice");
    let status = r.session.snapshot().status;
    assert!(status.text.starts_with("Write failed ("), "{}", status.text);

    let mut r = rig();
    r.flags.fail_writes.store(true, Ordering::SeqCst);
    r.session.run_workflow(wf("W", &["version"], 300), RunMode::Test, DiffOptions::default(), r.now()).unwrap();
    r.absorb();
    let done = r.complete().expect("aborted immediately");
    assert!(done.aborted);
    assert!(done.result.unwrap().abort_reason.starts_with("Write failed ("));
    assert!(r.session.snapshot().status.text.starts_with("Write failed ("));
}

#[test]
fn events_serialize_to_the_api_shapes() {
    let mut r = rig();
    r.session.set_log(Slot::Good, "hello").unwrap();
    let ev = r.session.take_events();
    let log = ev.iter().find(|e| e.name() == "session://log").unwrap();
    assert_eq!(log.payload(), serde_json::json!({"slot": "good", "replace": "hello"}));
    let conn = SessionEvent::Connection(comboard_core::session::ConnectionEvent { connected: false, config: None });
    assert_eq!(conn.payload(), serde_json::json!({"connected": false, "config": null}));
}

#[test]
fn demo_board_answers_commands() {
    let store = WorkflowStore::new(std::env::temp_dir().join(format!("comboard_demo_{}.json", new_id())));
    let mut session = Session::new(Box::new(comboard_core::demo::DemoPorts), store, true);
    let clock = Instant::now();
    session.connect(&SerialConfig { port: "DEMO".into(), ..SerialConfig::default() }, 0.0).unwrap();
    session.send_command(Slot::Good, "version", 0.0).unwrap();
    session.send_command(Slot::Good, "bogus", 0.0).unwrap();
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        session.poll(clock.elapsed().as_secs_f64());
        let log = session.snapshot().logs.good;
        if log.contains("ERR unknown command 'bogus'") {
            assert!(log.contains("FW v2.4.1 (build 2026-11-02)"));
            assert!(log.contains("ACME-BOARD") || log.is_empty() || log.contains("> version"));
            break;
        }
        assert!(Instant::now() < end, "demo board silent: {log:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.snapshot().demo);
}
