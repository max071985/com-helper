//! Field report: at 115200 baud nothing shows for a flat ~30 s after Connect, on fast and slow PCs.
//!
//! These tests drive a real `Session` the way the Tauri shell does: commands run under one
//! mutex (`AppState::with_session`), a poll thread ticks every 40 ms (`main.rs`), and events are
//! timestamped when the poll thread would hand them to the webview. The mock board streams
//! ~11.5 KB/s of boot-style text (115200 baud, 8N1) and can stall writes (CTS held low: the
//! Windows write timeout, 5 s in `serial.rs`) or block `open`.
//!
//! What they show (run with `--nocapture` for the numbers):
//!  * Connect + Record performs NO serial write, so a stalled write cannot be the cause of a
//!    delay between Connect and the first output.
//!  * Output reaches the UI within one poll tick when nothing blocks the session mutex.
//!  * Anything that blocks while holding the session mutex (a slow `open`, a stalled write)
//!    freezes both the status events and the data flow for exactly its duration, which looks
//!    like "flat N seconds, then everything at once". Six 5 s write stalls make 30 s.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use comboard_core::serial::{PortHalves, PortOpener, SerialConfig};
use comboard_core::session::{Session, SessionEvent, Slot};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::new_id;

/// 115200 baud, 8N1: 10 bits per byte.
const BYTES_PER_SEC: f64 = 11_520.0;

#[derive(Clone, Default)]
struct Knobs {
    /// How long `open` blocks (a slow driver / USB enumeration).
    open_delay: Duration,
    /// Every write blocks this long and then reports a timeout (CTS held low).
    write_stall: Duration,
    writes: Arc<AtomicUsize>,
}

struct Board(Knobs);

struct Streamer {
    started: Instant,
    sent: usize,
}

impl Read for Streamer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // Like a COM port with a 100 ms read timeout: wait for data, give up after 100 ms.
        let deadline = Instant::now() + Duration::from_millis(100);
        loop {
            let owed = (self.started.elapsed().as_secs_f64() * BYTES_PER_SEC) as usize;
            if owed > self.sent {
                let n = (owed - self.sent).min(buf.len());
                for (i, b) in buf.iter_mut().take(n).enumerate() {
                    let k = self.sent + i;
                    *b = if k % 64 == 63 { b'\n' } else { b'a' + (k % 26) as u8 };
                }
                self.sent += n;
                return Ok(n);
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

struct StallingWriter(Knobs);

impl Write for StallingWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.writes.fetch_add(1, Ordering::SeqCst);
        if !self.0.write_stall.is_zero() {
            thread::sleep(self.0.write_stall);
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl PortOpener for Board {
    fn open(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
        thread::sleep(self.0.open_delay);
        Ok(PortHalves {
            reader: Box::new(Streamer { started: Instant::now(), sent: 0 }),
            writer: Box::new(StallingWriter(self.0.clone())),
        })
    }
}

/// The shell: session behind one mutex, a 40 ms poll thread, timestamped event delivery.
struct App {
    session: Arc<Mutex<Session>>,
    clock: Instant,
    delivered: Arc<Mutex<Vec<(Duration, SessionEvent)>>>,
    stop: Arc<AtomicBool>,
    poller: Option<thread::JoinHandle<()>>,
}

impl App {
    fn new(knobs: Knobs) -> Self {
        let store = WorkflowStore::new(std::env::temp_dir().join(format!("comboard_startup_{}.json", new_id())));
        let session = Arc::new(Mutex::new(Session::new(Box::new(Board(knobs)), store, false)));
        let clock = Instant::now();
        let delivered = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let poller = {
            let (session, delivered, stop) = (session.clone(), delivered.clone(), stop.clone());
            thread::spawn(move || {
                while !stop.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(40));
                    let mut s = session.lock().unwrap();
                    let events = s.poll(clock.elapsed().as_secs_f64());
                    let at = clock.elapsed();
                    drop(s);
                    delivered.lock().unwrap().extend(events.into_iter().map(|e| (at, e)));
                }
            })
        };
        App { session, clock, delivered, stop, poller: Some(poller) }
    }

    /// `AppState::with_session`: run `f` under the lock, deliver the events it produced.
    fn with_session<T>(&self, f: impl FnOnce(&mut Session, f64) -> T) -> T {
        let mut s = self.session.lock().unwrap();
        let out = f(&mut s, self.clock.elapsed().as_secs_f64());
        let events = s.take_events();
        let at = self.clock.elapsed();
        drop(s);
        self.delivered.lock().unwrap().extend(events.into_iter().map(|e| (at, e)));
        out
    }

    /// The UI's connect + start-recording sequence (`toggleCapture` in state.svelte.ts).
    fn click_connect_and_record(&self) {
        let cfg = SerialConfig { port: "COM7".into(), ..SerialConfig::default() };
        self.with_session(|s, now| s.connect(&cfg, now)).expect("connect");
        self.with_session(|s, _| s.toggle_capture(Slot::Good)).expect("record");
    }

    fn first(&self, what: impl Fn(&SessionEvent) -> bool) -> Option<Duration> {
        self.delivered.lock().unwrap().iter().find(|(_, e)| what(e)).map(|(t, _)| *t)
    }

    fn first_log(&self) -> Option<Duration> {
        self.first(|e| matches!(e, SessionEvent::LogAppend { .. }))
    }

    fn connected_status(&self) -> Option<Duration> {
        self.first(|e| matches!(e, SessionEvent::Status(s) if s.text.starts_with("Connected")))
    }

    fn wait_for_log(&self, limit: Duration) -> Option<Duration> {
        let end = Instant::now() + limit;
        while Instant::now() < end {
            if let Some(t) = self.first_log() {
                return Some(t);
            }
            thread::sleep(Duration::from_millis(10));
        }
        None
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.poller.take() {
            let _ = h.join();
        }
        self.session.lock().unwrap().disconnect(0.0);
    }
}

#[test]
fn connect_and_record_writes_nothing_and_output_appears_within_a_poll_tick() {
    let knobs = Knobs::default();
    let app = App::new(knobs.clone());
    app.click_connect_and_record();
    let log = app.wait_for_log(Duration::from_secs(3)).expect("output reached the UI");
    let connected = app.connected_status().expect("Connected status was delivered");
    println!("baseline: Connected status at {connected:?}, first LogAppend at {log:?}");
    assert_eq!(knobs.writes.load(Ordering::SeqCst), 0, "connect + record must not write to the port");
    assert!(connected < Duration::from_millis(200));
    assert!(log < Duration::from_millis(500), "first output took {log:?}");
}

#[test]
fn a_stalled_write_under_the_session_lock_freezes_output_for_its_whole_duration() {
    // CTS held low: every write blocks for the write timeout. 1 s here stands for the 5 s
    // WRITE_TIMEOUT_MS / WRITE_STALL_CAP of the real port; six of them are the reported 30 s.
    let stall = Duration::from_millis(1_000);
    let app = App::new(Knobs { write_stall: stall, ..Knobs::default() });
    app.click_connect_and_record();
    app.wait_for_log(Duration::from_secs(3)).expect("output before the send");
    let before = app.delivered.lock().unwrap().len();
    let sent_at = app.clock.elapsed();
    // The user (or any automatic send) presses Enter: the write stalls inside with_session.
    let _ = app.with_session(|s, now| s.send_command(Slot::Good, "", now));
    let back = app.clock.elapsed();
    // Output that arrived while the write blocked is delivered only after it returns.
    thread::sleep(Duration::from_millis(150));
    let after: Vec<_> = app.delivered.lock().unwrap().iter().skip(before).map(|(t, _)| *t).collect();
    let first_after = after.first().copied().expect("events after the send");
    println!(
        "stalled write: send at {sent_at:?}, returned at {back:?} (blocked {:?}); next event delivered at {first_after:?}",
        back - sent_at
    );
    assert!(back - sent_at >= stall, "the write blocked for its timeout");
    assert!(first_after >= sent_at + stall, "no event could be delivered while the write held the lock");
}

#[test]
fn a_slow_open_delays_status_and_output_equally() {
    // A driver that takes N seconds to open the port shows the same symptom as the report:
    // nothing at all (the session lock is held inside connect), then everything.
    let open = Duration::from_millis(1_200);
    let app = App::new(Knobs { open_delay: open, ..Knobs::default() });
    let started = app.clock.elapsed();
    app.click_connect_and_record();
    let log = app.wait_for_log(Duration::from_secs(5)).expect("output");
    let connected = app.connected_status().expect("status");
    println!("slow open ({open:?}): Connected at {connected:?}, first LogAppend at {log:?} (click at {started:?})");
    assert!(connected >= open);
    assert!(log >= open && log < open + Duration::from_millis(600));
}

#[test]
fn session_keeps_up_with_115200_baud_streaming() {
    // Sanity for "identical on a fast and a slow PC": a flat delay is a wall-clock timer, not a
    // function of throughput. 4 s of 11.5 KB/s output is processed in a few poll ticks.
    let app = App::new(Knobs::default());
    app.click_connect_and_record();
    thread::sleep(Duration::from_secs(2));
    let bytes: usize = app
        .delivered
        .lock()
        .unwrap()
        .iter()
        .map(|(_, e)| if let SessionEvent::LogAppend { text, .. } = e { text.len() } else { 0 })
        .sum();
    println!("2 s of streaming delivered {bytes} bytes (~{} expected)", (2.0 * BYTES_PER_SEC) as usize);
    assert!(bytes > 15_000, "session keeps up with 115200 baud: got {bytes} bytes in 2 s");
}

#[test]
fn off_lock_connect_reports_connecting_immediately_and_does_not_freeze_poll() {
    let open_delay = Duration::from_millis(600);
    let knobs = Knobs { open_delay, ..Knobs::default() };
    let app = App::new(knobs.clone());
    let cfg = SerialConfig { port: "COM7".into(), ..SerialConfig::default() };
    let started = app.clock.elapsed();

    // Phase 1: prepare_connect under the session lock emits "Connecting to ..." immediately.
    app.with_session(|s, now| s.prepare_connect(&cfg, now));
    let connecting_at = app
        .first(|e| matches!(e, SessionEvent::Status(s) if s.text.starts_with("Connecting to COM7 @ 115200")))
        .expect("Connecting status was emitted");
    assert!(connecting_at - started < Duration::from_millis(150), "Connecting took {:?}", connecting_at - started);

    // Phase 2: open the port OFF the session lock while the 40ms poll thread keeps ticking.
    let halves = Board(knobs).open(&cfg).expect("open off-lock");

    // Verify the session lock was NOT blocked during the slow open (another with_session returns fast).
    let probe_start = Instant::now();
    let _ = app.with_session(|s, _| s.is_connected());
    assert!(probe_start.elapsed() < Duration::from_millis(100), "session lock was not held during open");

    // Phase 3: finish_connect attaches the halves and reports Connected with any slow-open note.
    app.with_session(|s, _| s.finish_connect(&cfg, halves, Some("open took 1.5s (CreateFileW 1.4s — see serial.log)"))).expect("finish");
    let connected_at = app.connected_status().expect("Connected status");
    assert!(connected_at >= open_delay);
    app.with_session(|s, _| s.toggle_capture(Slot::Good)).expect("record");
    let log = app.wait_for_log(Duration::from_secs(2)).expect("output after finish_connect");
    assert!(log >= open_delay);
}
