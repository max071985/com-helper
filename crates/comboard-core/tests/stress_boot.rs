//! Crash hunt: nasty high-volume boot output through a whole Session (connect, record,
//! send, poll, stop, diff, disconnect), and the diff engine on a small-stack thread.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use comboard_core::diff::DiffOptions;
use comboard_core::serial::{PortHalves, PortOpener, SerialConfig};
use comboard_core::session::{Session, Slot};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::new_id;

struct Reader {
    rx: Receiver<Vec<u8>>,
    left: VecDeque<u8>,
}
impl Read for Reader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.is_empty() {
            match self.rx.recv_timeout(Duration::from_millis(5)) {
                Ok(c) => self.left.extend(c),
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        // Small reads on purpose: multibyte sequences get split across chunks.
        let n = buf.len().min(self.left.len()).min(251);
        for b in buf.iter_mut().take(n) {
            *b = self.left.pop_front().unwrap_or(0);
        }
        Ok(n)
    }
}
struct Writer {
    tx: Sender<Vec<u8>>,
}
impl Write for Writer {
    fn write(&mut self, d: &[u8]) -> io::Result<usize> {
        let _ = self.tx.send(d.to_vec());
        Ok(d.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
struct Ports {
    tx: Arc<Mutex<Option<Sender<Vec<u8>>>>>,
}
impl PortOpener for Ports {
    fn open(&self, _c: &SerialConfig) -> Result<PortHalves, String> {
        let (tx, rx) = mpsc::channel();
        *self.tx.lock().unwrap() = Some(tx.clone());
        Ok(PortHalves { reader: Box::new(Reader { rx, left: VecDeque::new() }), writer: Box::new(Writer { tx }) })
    }
}

fn nasty(total: usize, seed: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(total + 1024);
    let mut x = seed;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x
    };
    let mut n = 0;
    while out.len() < total {
        match next() % 14 {
            0 => out.extend_from_slice(b"\r"),
            1 => out.extend_from_slice(b"\r\r\n"),
            2 => out.extend_from_slice(b"\x1b[1;32mOK\x1b[0m \x1b[2K\x1b[?25l"),
            3 => out.extend_from_slice(&[0xff, 0xfe, 0x80, 0xc3]),
            4 => out.extend_from_slice("héllo \u{FFFD} 日本語 😀".as_bytes()),
            5 => out.extend_from_slice(&[0, 0, 0]),
            6 => out.extend_from_slice(&[0xe2, 0x82]), // split euro sign
            7 => out.extend_from_slice(&[0xac, b'\n']),
            8 => out.extend_from_slice(b"\x1b"),
            9 => out.extend_from_slice(b"\x1b]0;title"),
            10 => out.extend_from_slice(format!("[{:6}.{:03}] boot step {n}\r\n", n / 7, n % 1000).as_bytes()),
            11 => out.extend_from_slice(b"\x0c\x0b\x1c\x1d\x1e\x85\n"),
            _ => out.extend_from_slice(format!("line {n} 12:34:56\n").as_bytes()),
        }
        n += 1;
    }
    out
}

fn run(total: usize, giant_line: bool) {
    let tx_slot = Arc::new(Mutex::new(None));
    let store = WorkflowStore::new(std::env::temp_dir().join(format!("stress_{}.json", new_id())));
    let mut s = Session::new(Box::new(Ports { tx: tx_slot.clone() }), store, false);
    let clock = Instant::now();
    let now = || clock.elapsed().as_secs_f64();
    s.connect(&SerialConfig { port: "FAKE".into(), ..SerialConfig::default() }, now()).unwrap();
    let opts = DiffOptions::default();
    for slot in [Slot::Good, Slot::Test] {
        s.toggle_capture(slot).unwrap();
        let tx = tx_slot.lock().unwrap().clone().unwrap();
        let mut data = nasty(total, if slot == Slot::Good { 7 } else { 99 });
        if giant_line {
            data.extend(std::iter::repeat_n(b'x', 200_000));
        }
        let feeder = std::thread::spawn(move || {
            for c in data.chunks(997) {
                let _ = tx.send(c.to_vec());
            }
        });
        s.send_command(slot, "version", now()).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        while !feeder.is_finished() || Instant::now() < end.min(Instant::now() + Duration::from_millis(1)) && false {
            s.poll(now());
            std::thread::sleep(Duration::from_millis(2));
        }
        feeder.join().unwrap();
        eprintln!("fed {slot:?} at {:?}", clock.elapsed());
        for _ in 0..300 {
            s.poll(now());
            std::thread::sleep(Duration::from_millis(5));
        }
        s.send_command(slot, "status", now()).unwrap();
        for _ in 0..20 {
            s.poll(now());
            std::thread::sleep(Duration::from_millis(5));
        }
        s.toggle_capture(slot).unwrap();
        let _ = s.snapshot();
    }
    let t = Instant::now();
    eprintln!("capture done {:?}", clock.elapsed());
    let v = s.diff(&opts);
    eprintln!("diff took {:?}", t.elapsed());
    let _ = serde_json::to_string(&v).unwrap();
    let t = Instant::now();
    let _ = s.diff_report(&opts);
    eprintln!("report took {:?}", t.elapsed());
    let _ = s.reevaluate(&opts);
    s.disconnect(now());
}

#[test]
fn session_120k_nasty() {
    run(120_000, false);
}
#[test]
fn session_120k_giant_line() {
    run(120_000, true);
}
#[test]
#[ignore]
fn session_5mb_nasty() {
    run(5_000_000, false);
}

#[test]
fn diff_on_small_stack() {
    let h = std::thread::Builder::new().stack_size(1 << 20).spawn(|| {
        let a = String::from_utf8_lossy(&nasty(400_000, 1)).to_string();
        let b = String::from_utf8_lossy(&nasty(400_000, 2)).to_string();
        let r = comboard_core::diff::compute_side_by_side_diff(&a, &b, &DiffOptions::default());
        let _ = serde_json::to_string(&comboard_core::dto::DiffView::from_result(&r)).unwrap();
    });
    h.unwrap().join().unwrap();
}

