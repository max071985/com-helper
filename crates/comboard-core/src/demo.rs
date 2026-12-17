//! A simulated serial board for demos and screenshots (`COMBOARD_DEMO=1`).
//!
//! [`DemoPorts`] offers a port named `DEMO` that runs an in-memory board on its own
//! thread; every other port name is delegated to [`SystemPorts`].
//!
//! By default the board's readings (voltage, temperature, `stream` samples, boot-log
//! timestamps) are random and its uptime follows the wall clock, so a Baseline and a Test run
//! show realistic differences. Set `COMBOARD_DEMO_SEED=<u64>` for a reproducible board: every
//! connection then replays the same sequence of readings and the uptime advances by one
//! second per command instead of with real time.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::serial::{PortHalves, PortInfo, PortOpener, SerialConfig, SystemPorts};

/// Name of the simulated port.
pub const DEMO_PORT: &str = "DEMO";
/// Environment variable that makes the simulated board deterministic (see the module docs).
pub const DEMO_SEED_ENV: &str = "COMBOARD_DEMO_SEED";

/// The seed from [`DEMO_SEED_ENV`], if it is set to a valid `u64`.
fn seed_from_env() -> Option<u64> {
    std::env::var(DEMO_SEED_ENV).ok().and_then(|v| v.trim().parse().ok())
}

/// SplitMix64 of `seed`: spreads nearby seeds apart and never yields 0 (which would stall xorshift).
fn mix_seed(seed: u64) -> u64 {
    let mut z = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)).max(1)
}

/// The simulated port as shown in the port list.
pub fn demo_port_info() -> PortInfo {
    PortInfo { device: DEMO_PORT.into(), label: "DEMO — Simulated board".into() }
}

/// Opens the simulated board for `DEMO` and real ports otherwise.
pub struct DemoPorts;

impl PortOpener for DemoPorts {
    fn open(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        if config.port != DEMO_PORT {
            return SystemPorts.open(config);
        }
        let (in_tx, in_rx) = mpsc::channel::<Vec<u8>>();
        let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
        // Read per connection, so each reconnect replays the seeded sequence from the start.
        let seed = seed_from_env();
        thread::Builder::new()
            .name("DemoBoard".into())
            .spawn(move || Board::new(out_tx, seed).run(&in_rx))
            .map_err(|e| e.to_string())?;
        Ok(PortHalves { reader: Box::new(DemoReader { rx: out_rx, left: VecDeque::new() }), writer: Box::new(DemoWriter(in_tx)) })
    }

    fn open_for_probe(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        if config.port != DEMO_PORT {
            return SystemPorts.open_for_probe(config);
        }
        self.open(config)
    }
}

struct DemoReader {
    rx: Receiver<Vec<u8>>,
    left: VecDeque<u8>,
}

impl Read for DemoReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.left.is_empty() {
            match self.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(chunk) => self.left.extend(chunk),
                Err(RecvTimeoutError::Timeout) => return Err(io::ErrorKind::TimedOut.into()),
                Err(RecvTimeoutError::Disconnected) => return Err(io::ErrorKind::BrokenPipe.into()),
            }
        }
        let n = buf.len().min(self.left.len());
        for slot in buf.iter_mut().take(n) {
            *slot = self.left.pop_front().unwrap_or(0);
        }
        Ok(n)
    }
}

struct DemoWriter(Sender<Vec<u8>>);

impl Write for DemoWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.send(buf.to_vec()).map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const PROMPT: &str = "> ";

/// Text to emit `at` after the start of a response.
type Timed = (Duration, String);

struct Board {
    out: Sender<Vec<u8>>,
    started: Instant,
    rng: u64,
    /// Seeded: uptime comes from `commands` rather than from `started`.
    seeded: bool,
    /// Command lines handled so far.
    commands: u64,
    line: Vec<u8>,
    last_was_cr: bool,
    queue: VecDeque<(Instant, String)>,
    busy_until: Instant,
}

impl Board {
    /// A board seeded with `seed`, or from the wall clock (random readings) without one.
    fn new(out: Sender<Vec<u8>>, seed: Option<u64>) -> Self {
        let rng = match seed {
            Some(seed) => mix_seed(seed),
            None => SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1,
        };
        let now = Instant::now();
        Self {
            out,
            started: now,
            rng,
            seeded: seed.is_some(),
            commands: 0,
            line: Vec::new(),
            last_was_cr: false,
            queue: VecDeque::new(),
            busy_until: now,
        }
    }

    fn rand(&mut self, below: u64) -> u64 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % below.max(1)
    }

    fn run(mut self, input: &Receiver<Vec<u8>>) {
        let banner = self.banner(false);
        self.respond(vec![(Duration::from_millis(80), banner)]);
        loop {
            match input.recv_timeout(Duration::from_millis(10)) {
                Ok(bytes) => bytes.into_iter().for_each(|b| self.byte(b)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let now = Instant::now();
            while self.queue.front().is_some_and(|(due, _)| *due <= now) {
                if let Some((_, text)) = self.queue.pop_front() {
                    if self.out.send(text.into_bytes()).is_err() {
                        return;
                    }
                }
            }
        }
    }

    fn byte(&mut self, b: u8) {
        match b {
            0x03 => {
                self.line.clear();
                self.queue.clear();
                self.busy_until = Instant::now();
                self.respond(vec![(Duration::ZERO, format!("^C\r\n{PROMPT}"))]);
            }
            b'\r' | b'\n' => {
                if b == b'\n' && self.last_was_cr {
                    self.last_was_cr = false;
                    return;
                }
                self.last_was_cr = b == b'\r';
                let line = String::from_utf8_lossy(&std::mem::take(&mut self.line)).trim().to_string();
                let reply = self.command(&line);
                self.respond(reply);
            }
            _ => {
                self.last_was_cr = false;
                self.line.push(b);
            }
        }
    }

    /// Queue `parts` after whatever is still being printed.
    fn respond(&mut self, parts: Vec<Timed>) {
        let start = self.busy_until.max(Instant::now());
        let mut end = start;
        for (offset, text) in parts {
            end = start + offset;
            self.queue.push_back((end, text));
        }
        self.busy_until = end;
    }

    fn uptime_secs(&self) -> u64 {
        if self.seeded { 4000 + self.commands } else { 4000 + self.started.elapsed().as_secs() }
    }

    fn banner(&mut self, reboot: bool) -> String {
        let mut t = self.rand(40) + 100;
        let mut line = |me: &mut Self, text: &str| {
            t += me.rand(900) + 60;
            format!("[{:4}.{:06}] {text}\r\n", t / 1_000_000, t % 1_000_000)
        };
        let mut out = String::from(if reboot { "\r\n" } else { "\r\n\r\n" });
        out += "ACME-BOARD bootloader 1.8.3\r\n";
        for text in ["cpu: ARM Cortex-M7 @ 480 MHz", "ram: 512 KiB ok", "flash: 2048 KiB ok", "net: link up 100 Mbit/s", "boot: starting application"] {
            out += &line(self, text);
        }
        out += &format!("\r\nFW v2.4.1 (build 2026-11-02) ready\r\n{PROMPT}");
        out
    }

    fn command(&mut self, line: &str) -> Vec<Timed> {
        self.commands += 1;
        let ms = Duration::from_millis;
        let one = |text: String| vec![(ms(40), format!("{text}\r\n{PROMPT}"))];
        match line {
            "" => vec![(ms(10), format!("\r\n{PROMPT}"))],
            "help" => one("Commands: help version status selftest uptime temp reboot stream".into()),
            "version" => one("FW v2.4.1 (build 2026-11-02)".into()),
            "status" => {
                let volts = 3.28 + self.rand(5) as f64 / 100.0;
                let temp = 41.0 + self.rand(15) as f64 / 10.0;
                let up = self.uptime_secs();
                one(format!("Voltage={volts:.2}V\r\nTemp={temp:.1}C\r\nState=READY\r\nUptime={up}s"))
            }
            "uptime" => {
                let up = self.uptime_secs();
                one(format!("up {}d {:02}:{:02}:{:02}", up / 86_400, up / 3600 % 24, up / 60 % 60, up % 60))
            }
            "temp" => {
                let temp = 42.0 + self.rand(10) as f64 / 10.0;
                one(format!("T={temp:.1}C"))
            }
            "selftest" => {
                let mut parts = vec![(ms(60), "Running self-test...\r\n".to_string())];
                for (i, name) in ["RAM", "FLASH", "ADC", "UART", "ETH"].iter().enumerate() {
                    parts.push((ms(450 * (i as u64 + 1)), format!("[{}/5] {name:<6} ........ OK\r\n", i + 1)));
                }
                parts.push((ms(2400), format!("SELFTEST PASS\r\n{PROMPT}")));
                parts
            }
            "reboot" => {
                let mut parts = vec![(ms(60), "Rebooting...\r\n".to_string())];
                parts.push((ms(700), self.banner(true)));
                parts
            }
            "stream" => {
                let mut parts = Vec::new();
                for i in 1..=30u64 {
                    let value = 100 + self.rand(900);
                    parts.push((ms(100 * i), format!("sample {i:02} value={value}\r\n")));
                }
                parts.push((ms(3100), format!("stream done\r\n{PROMPT}")));
                parts
            }
            other => one(format!("ERR unknown command '{other}'")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn replies(seed: Option<u64>) -> Vec<String> {
        let (tx, _rx) = mpsc::channel();
        let mut board = Board::new(tx, seed);
        let mut out = vec![board.banner(false)];
        for cmd in ["status", "temp", "stream", "uptime", "reboot", "status"] {
            out.extend(board.command(cmd).into_iter().map(|(at, text)| format!("{at:?} {text}")));
        }
        out
    }

    #[test]
    fn seeded_board_replays_the_same_output() {
        assert_eq!(replies(Some(7)), replies(Some(7)));
        assert_ne!(replies(Some(7)), replies(Some(8)));
        assert_eq!(replies(Some(0)), replies(Some(0)), "seed 0 must not stall the generator");
        let uptime = replies(Some(7)).into_iter().find(|r| r.contains("up 0d")).unwrap();
        assert!(uptime.contains("up 0d 01:06:44"), "{uptime}");
    }
}
