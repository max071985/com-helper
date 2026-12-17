//! Automatic baud rate detection across standard serial speeds.
//!
//! Probes [`AUTO_BAUD_CANDIDATES`] in prevalence order by listening passively for
//! readable output and, if silent, sending the configured line ending to elicit a
//! CLI prompt. Candidate samples are scored for clean UTF-8/ASCII text vs. framing
//! garbage so wrong-baud output is rejected.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::serial::{PortHalves, PortOpener, SerialConfig};

/// Standard baud rates probed by Auto mode, ordered by prevalence.
pub const AUTO_BAUD_CANDIDATES: [u32; 8] = [115_200, 9_600, 57_600, 38_400, 19_200, 230_400, 460_800, 921_600];

const MAX_SAMPLE_BYTES: usize = 256;

/// Probe timeouts and settle windows for [`detect_baudrate`].
#[derive(Debug, Clone, Copy)]
pub struct ProbeTiming {
    pub passive_wait: Duration,
    pub passive_settle: Duration,
    pub active_wait: Duration,
    pub active_settle: Duration,
    pub confirm_wait: Duration,
    pub reopen_delay: Duration,
}

impl Default for ProbeTiming {
    fn default() -> Self {
        Self {
            passive_wait: Duration::from_millis(180),
            passive_settle: Duration::from_millis(90),
            active_wait: Duration::from_millis(220),
            active_settle: Duration::from_millis(80),
            confirm_wait: Duration::from_millis(160),
            reopen_delay: Duration::from_millis(30),
        }
    }
}

/// Outcome of an auto-baud detection run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum AutoBaudOutcome {
    Found { baudrate: u32, tried: Vec<u32> },
    NotFound { tried: Vec<u32> },
    Cancelled { tried: Vec<u32> },
}

/// Live progress reported before each candidate baud rate is probed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct AutoBaudProgress {
    pub baudrate: u32,
    pub index: usize,
    pub total: usize,
}

/// Classification of a raw serial byte sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleVerdict {
    Reject,
    Plausible(u32),
    Confident(u32),
}

/// Strip valid ANSI CSI escape sequences (`ESC [ params intermediates final`), returning the
/// remaining bytes and the number of sequences stripped. Invalid/lone `ESC` bytes remain.
fn strip_ansi_csi(raw: &[u8]) -> (Vec<u8>, usize) {
    let mut out = Vec::with_capacity(raw.len());
    let mut count = 0usize;
    let mut i = 0usize;
    while i < raw.len() {
        if raw[i] == 0x1B && i + 1 < raw.len() && raw[i + 1] == b'[' {
            let mut j = i + 2;
            let param_start = j;
            while j < raw.len() && j - param_start < 32 && matches!(raw[j], 0x30..=0x3F) {
                j += 1;
            }
            let inter_start = j;
            while j < raw.len() && j - inter_start < 8 && matches!(raw[j], 0x20..=0x2F) {
                j += 1;
            }
            if j < raw.len() && matches!(raw[j], 0x40..=0x7E) {
                count += 1;
                i = j + 1;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    (out, count)
}

fn is_ascii_text_or_break(b: u8) -> bool {
    matches!(b, 0x20..=0x7E | b'\r' | b'\n' | b'\t')
}

struct SampleStats {
    body_len: usize,
    invalid_utf8: usize,
    nul_bytes: usize,
    bad_ctrl: usize,
    visible_ascii: usize,
    whitespace: usize,
    backspace: usize,
    line_breaks: usize,
    newline_count: usize,
    clean_bytes: usize,
    words: usize,
    max_printable_run: usize,
    has_prompt_char: bool,
}

fn analyze_body(body: &[u8]) -> SampleStats {
    let mut invalid_utf8 = 0usize;
    let mut nul_bytes = 0usize;
    let mut bad_ctrl = 0usize;
    let mut visible_ascii = 0usize;
    let mut whitespace = 0usize;
    let mut backspace = 0usize;
    let mut line_breaks = 0usize;
    let mut newline_count = 0usize;
    let mut clean_bytes = 0usize;
    let mut words = 0usize;
    let mut word_len = 0usize;
    let mut printable_run = 0usize;
    let mut max_printable_run = 0usize;
    let mut has_prompt_char = false;
    let mut prev_cr = false;

    let mut pos = 0usize;
    while pos < body.len() {
        match std::str::from_utf8(&body[pos..]) {
            Ok(s) => {
                for ch in s.chars() {
                    let ch_len = ch.len_utf8();
                    if ch.is_ascii() {
                        let b = ch as u8;
                        if b == 0 {
                            nul_bytes += 1;
                            word_len = 0;
                            printable_run = 0;
                            prev_cr = false;
                        } else if matches!(b, 0x21..=0x7E) {
                            visible_ascii += 1;
                            clean_bytes += 1;
                            printable_run += 1;
                            max_printable_run = max_printable_run.max(printable_run);
                            if b.is_ascii_alphanumeric() {
                                word_len += 1;
                                if word_len == 2 {
                                    words += 1;
                                }
                            } else {
                                word_len = 0;
                            }
                            if matches!(b, b'>' | b'#' | b'$' | b'%' | b':' | b'=' | b'?') {
                                has_prompt_char = true;
                            }
                            prev_cr = false;
                        } else if b == b' ' || b == b'\t' {
                            whitespace += 1;
                            clean_bytes += 1;
                            word_len = 0;
                            printable_run += 1;
                            max_printable_run = max_printable_run.max(printable_run);
                            prev_cr = false;
                        } else if b == b'\r' {
                            line_breaks += 1;
                            newline_count += 1;
                            clean_bytes += 1;
                            word_len = 0;
                            printable_run = 0;
                            prev_cr = true;
                        } else if b == b'\n' {
                            line_breaks += 1;
                            if !prev_cr {
                                newline_count += 1;
                            }
                            clean_bytes += 1;
                            word_len = 0;
                            printable_run = 0;
                            prev_cr = false;
                        } else if b == 0x08 {
                            backspace += 1;
                            clean_bytes += 1;
                            word_len = 0;
                            printable_run = 0;
                            prev_cr = false;
                        } else {
                            bad_ctrl += 1;
                            word_len = 0;
                            printable_run = 0;
                            prev_cr = false;
                        }
                    } else if ch.is_control() {
                        bad_ctrl += ch_len;
                        word_len = 0;
                        printable_run = 0;
                        prev_cr = false;
                    } else {
                        clean_bytes += ch_len;
                        word_len = 0;
                        printable_run = 0;
                        prev_cr = false;
                    }
                }
                break;
            }
            Err(e) => {
                let valid = e.valid_up_to();
                if valid > 0 {
                    let sub = analyze_body(&body[pos..pos + valid]);
                    invalid_utf8 += sub.invalid_utf8;
                    nul_bytes += sub.nul_bytes;
                    bad_ctrl += sub.bad_ctrl;
                    visible_ascii += sub.visible_ascii;
                    whitespace += sub.whitespace;
                    backspace += sub.backspace;
                    line_breaks += sub.line_breaks;
                    newline_count += sub.newline_count;
                    clean_bytes += sub.clean_bytes;
                    words += sub.words;
                    max_printable_run = max_printable_run.max(sub.max_printable_run);
                    has_prompt_char |= sub.has_prompt_char;
                }
                let err_len = e.error_len().unwrap_or(body.len() - (pos + valid));
                invalid_utf8 += err_len;
                word_len = 0;
                printable_run = 0;
                prev_cr = false;
                pos += valid + err_len;
            }
        }
    }

    SampleStats {
        body_len: body.len(),
        invalid_utf8,
        nul_bytes,
        bad_ctrl,
        visible_ascii,
        whitespace,
        backspace,
        line_breaks,
        newline_count,
        clean_bytes,
        words,
        max_printable_run,
        has_prompt_char,
    }
}

/// Trim trailing incomplete UTF-8 sequence when the read hit `MAX_SAMPLE_BYTES`.
fn trim_trailing_incomplete_utf8(mut slice: &[u8]) -> &[u8] {
    let mut trimmed = 0usize;
    while !slice.is_empty() && trimmed < 3 {
        match std::str::from_utf8(slice) {
            Ok(_) => break,
            Err(e) if e.error_len().is_none() => {
                slice = &slice[..e.valid_up_to()];
                break;
            }
            Err(_) => {
                slice = &slice[..slice.len() - 1];
                trimmed += 1;
            }
        }
    }
    slice
}

/// Score a raw byte sample as `Reject`, `Plausible`, or `Confident`.
pub fn evaluate_sample(raw: &[u8]) -> SampleVerdict {
    let (cleaned, ansi_count) = strip_ansi_csi(raw);

    // Mid-stream sync tolerance: allow 1-2 leading bad bytes before clean text on longer samples.
    let mut trimmed_leading = 0usize;
    let mut body: &[u8] = &cleaned;
    if body.len() >= 10 {
        let leading_bad = body.iter().take_while(|&&b| !is_ascii_text_or_break(b)).count();
        if (1..=2).contains(&leading_bad) && body.len() - leading_bad >= 8 {
            body = &body[leading_bad..];
            trimmed_leading = leading_bad;
        }
    }
    if raw.len() >= MAX_SAMPLE_BYTES {
        body = trim_trailing_incomplete_utf8(body);
    }

    if body.len() < 2 {
        return SampleVerdict::Reject;
    }

    let st = analyze_body(body);
    let bad_bytes = st.invalid_utf8 + st.nul_bytes + st.bad_ctrl;
    let clean_ratio = st.clean_bytes as f64 / st.body_len as f64;
    let ascii_text_ratio = (st.visible_ascii + st.whitespace + st.line_breaks) as f64 / st.body_len as f64;

    if st.visible_ascii == 0 || st.backspace > st.visible_ascii || ascii_text_ratio < 0.70 {
        return SampleVerdict::Reject;
    }

    let raw_score = (st.clean_bytes * 4 + st.words * 12 + st.newline_count * 6 + ansi_count * 20)
        .saturating_sub(bad_bytes * 25);
    let score = raw_score.max(1) as u32;

    if ascii_text_ratio >= 0.80 {
        let ansi_confident = ansi_count >= 1 && st.words >= 1 && bad_bytes == 0 && trimmed_leading == 0;
        let clean_confident = st.body_len >= 8
            && st.visible_ascii >= 5
            && bad_bytes == 0
            && trimmed_leading == 0
            && (st.words >= 2 || (st.words >= 1 && (st.newline_count >= 1 || st.max_printable_run >= 6)));
        let long_confident = st.body_len >= 16
            && st.visible_ascii >= 10
            && clean_ratio >= 0.92
            && st.nul_bytes == 0
            && st.invalid_utf8 <= 1
            && st.bad_ctrl <= 1
            && (st.words >= 2 || (st.words >= 1 && st.newline_count >= 1));
        if ansi_confident || clean_confident || long_confident {
            return SampleVerdict::Confident(score);
        }
    }

    if bad_bytes == 0
        && trimmed_leading == 0
        && ascii_text_ratio >= 0.80
        && st.body_len >= 2
        && st.visible_ascii >= 1
        && (st.words >= 1
            || (st.has_prompt_char && (st.newline_count >= 1 || st.whitespace >= 1 || st.visible_ascii >= 2))
            || (st.visible_ascii >= 4 && st.max_printable_run >= 4))
    {
        return SampleVerdict::Plausible(score);
    }

    SampleVerdict::Reject
}

fn is_clearly_garbage(raw: &[u8]) -> bool {
    if raw.len() < 6 {
        return false;
    }
    let (cleaned, _) = strip_ansi_csi(raw);
    if cleaned.is_empty() {
        return false;
    }
    let st = analyze_body(&cleaned);
    let bad_bytes = st.invalid_utf8 + st.nul_bytes + st.bad_ctrl;
    bad_bytes >= 2 && (st.clean_bytes as f64 / raw.len() as f64) < 0.70
}

fn sleep_interruptible(dur: Duration, cancel: &AtomicBool) {
    let end = Instant::now() + dur;
    while !cancel.load(Ordering::SeqCst) {
        let now = Instant::now();
        if now >= end {
            break;
        }
        thread::sleep((end - now).min(Duration::from_millis(10)));
    }
}

fn read_window(
    reader: &mut dyn Read,
    out: &mut Vec<u8>,
    max_wait: Duration,
    settle_wait: Duration,
    max_bytes: usize,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let initial_len = out.len();
    let start = Instant::now();
    let hard_deadline = start + max_wait + settle_wait;
    let mut last_rx: Option<Instant> = None;
    let mut buf = [0u8; 512];

    loop {
        if cancel.load(Ordering::SeqCst) || out.len() - initial_len >= max_bytes {
            return Ok(());
        }
        let now = Instant::now();
        let deadline = match last_rx {
            Some(rx) => (rx + settle_wait).min(hard_deadline),
            None => start + max_wait,
        };
        if now >= deadline {
            return Ok(());
        }

        match reader.read(&mut buf) {
            Ok(0) => {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(n) => {
                let take = n.min(max_bytes - (out.len() - initial_len));
                out.extend_from_slice(&buf[..take]);
                last_rx = Some(Instant::now());
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
            Err(e) => return Err(format!("Port disconnected ({e})")),
        }
    }
}

/// A probe that cannot be written (flow control holding the line: on Windows a write timeout
/// comes back as 0 bytes written, which `write_all` reports as `WriteZero`) is skipped: the
/// candidate then simply gets no reply, and detection moves on to the next rate.
fn write_probe(writer: &mut dyn Write, bytes: &[u8]) -> Result<(), String> {
    match writer.write_all(bytes) {
        Ok(()) => Ok(()),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted | io::ErrorKind::WriteZero
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(format!("Write failed ({e})")),
    }
}

fn is_fatal_open_error(err: &str) -> bool {
    err.contains("not connected")
        || err.contains("in use")
        || err.contains("Access is denied")
        || err.contains("Invalid serial port name")
}

/// Probe `candidates` in order on `base_config.port` until a readable baud rate is found.
pub fn detect_baudrate(
    opener: &dyn PortOpener,
    base_config: &SerialConfig,
    line_ending: &str,
    candidates: &[u32],
    timing: ProbeTiming,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(AutoBaudProgress),
) -> Result<AutoBaudOutcome, String> {
    let probe_bytes = if line_ending.is_empty() { b"\r\n".as_slice() } else { line_ending.as_bytes() };
    let mut tried = Vec::with_capacity(candidates.len());
    let mut best_fallback: Option<(u32, u32)> = None;

    for (idx, &baud) in candidates.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            return Ok(AutoBaudOutcome::Cancelled { tried });
        }
        on_progress(AutoBaudProgress { baudrate: baud, index: idx + 1, total: candidates.len() });

        let cfg = SerialConfig { baudrate: baud, ..base_config.clone() };
        let halves = match opener.open_for_probe(&cfg) {
            Ok(h) => h,
            Err(e) => {
                if idx == 0 {
                    return Err(e);
                }
                sleep_interruptible(timing.reopen_delay * 2, cancel);
                if cancel.load(Ordering::SeqCst) {
                    return Ok(AutoBaudOutcome::Cancelled { tried });
                }
                match opener.open_for_probe(&cfg) {
                    Ok(h) => h,
                    Err(e2) => {
                        if is_fatal_open_error(&e2) {
                            return Err(e2);
                        }
                        continue;
                    }
                }
            }
        };

        tried.push(baud);
        let PortHalves { mut reader, mut writer } = halves;

        // Phase 1: passive listen.
        let mut sample = Vec::new();
        read_window(&mut *reader, &mut sample, timing.passive_wait, timing.passive_settle, MAX_SAMPLE_BYTES, cancel)?;
        if cancel.load(Ordering::SeqCst) {
            drop(reader);
            drop(writer);
            return Ok(AutoBaudOutcome::Cancelled { tried });
        }

        if matches!(evaluate_sample(&sample), SampleVerdict::Confident(_)) {
            drop(reader);
            drop(writer);
            sleep_interruptible(timing.reopen_delay, cancel);
            return Ok(AutoBaudOutcome::Found { baudrate: baud, tried });
        }

        if is_clearly_garbage(&sample) {
            drop(reader);
            drop(writer);
            sleep_interruptible(timing.reopen_delay, cancel);
            continue;
        }

        // Phase 2: active newline probe.
        write_probe(&mut *writer, probe_bytes)?;
        let mut reply1 = Vec::new();
        read_window(&mut *reader, &mut reply1, timing.active_wait, timing.active_settle, MAX_SAMPLE_BYTES, cancel)?;
        if cancel.load(Ordering::SeqCst) {
            drop(reader);
            drop(writer);
            return Ok(AutoBaudOutcome::Cancelled { tried });
        }

        let mut combined = sample;
        combined.extend_from_slice(&reply1);
        match evaluate_sample(&combined) {
            SampleVerdict::Confident(_) => {
                drop(reader);
                drop(writer);
                sleep_interruptible(timing.reopen_delay, cancel);
                return Ok(AutoBaudOutcome::Found { baudrate: baud, tried });
            }
            SampleVerdict::Plausible(score) => {
                // Phase 3: confirmation probe.
                write_probe(&mut *writer, probe_bytes)?;
                let mut reply2 = Vec::new();
                read_window(&mut *reader, &mut reply2, timing.confirm_wait, timing.active_settle, MAX_SAMPLE_BYTES, cancel)?;
                if cancel.load(Ordering::SeqCst) {
                    drop(reader);
                    drop(writer);
                    return Ok(AutoBaudOutcome::Cancelled { tried });
                }
                if !reply2.is_empty() {
                    if matches!(evaluate_sample(&reply2), SampleVerdict::Plausible(_) | SampleVerdict::Confident(_)) {
                        drop(reader);
                        drop(writer);
                        sleep_interruptible(timing.reopen_delay, cancel);
                        return Ok(AutoBaudOutcome::Found { baudrate: baud, tried });
                    }
                } else if best_fallback.is_none_or(|(_, best)| score > best) {
                    best_fallback = Some((baud, score));
                }
            }
            SampleVerdict::Reject => {}
        }

        drop(reader);
        drop(writer);
        sleep_interruptible(timing.reopen_delay, cancel);
    }

    if cancel.load(Ordering::SeqCst) {
        return Ok(AutoBaudOutcome::Cancelled { tried });
    }
    if let Some((baudrate, _)) = best_fallback {
        return Ok(AutoBaudOutcome::Found { baudrate, tried });
    }
    Ok(AutoBaudOutcome::NotFound { tried })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, VecDeque};
    use std::sync::{Arc, Mutex};

    use crate::demo::DemoPorts;
    use crate::serial::COMMON_BAUDRATES;

    fn fast_timing() -> ProbeTiming {
        ProbeTiming {
            passive_wait: Duration::from_millis(25),
            passive_settle: Duration::from_millis(12),
            active_wait: Duration::from_millis(30),
            active_settle: Duration::from_millis(12),
            confirm_wait: Duration::from_millis(25),
            reopen_delay: Duration::from_millis(1),
        }
    }

    /// 8N1 UART bitstream mismatch simulator: encodes `data` at `tx_baud` and samples at `rx_baud`.
    fn simulate_uart_mismatch(data: &[u8], tx_baud: u32, rx_baud: u32) -> Vec<u8> {
        if tx_baud == rx_baud {
            return data.to_vec();
        }
        let tx_bit = 1.0_f64 / tx_baud as f64;
        let rx_bit = 1.0_f64 / rx_baud as f64;
        let total_time = data.len() as f64 * 10.0 * tx_bit;

        let bit_at = |t: f64| -> bool {
            if t < 0.0 || t >= total_time {
                return true; // idle high
            }
            let frame_pos = t / tx_bit;
            let byte_idx = (frame_pos / 10.0).floor() as usize;
            if byte_idx >= data.len() {
                return true;
            }
            let bit_idx = (frame_pos - (byte_idx as f64 * 10.0)).floor() as usize;
            match bit_idx {
                0 => false, // start bit
                1..=8 => ((data[byte_idx] >> (bit_idx - 1)) & 1) != 0,
                _ => true, // stop bit
            }
        };

        let mut out = Vec::new();
        let mut t = 0.0_f64;
        let step = rx_bit / 16.0;
        while t < total_time {
            if !bit_at(t) {
                let mut byte = 0u8;
                for i in 0..8 {
                    let sample_t = t + (1.5 + i as f64) * rx_bit;
                    if bit_at(sample_t) {
                        byte |= 1 << i;
                    }
                }
                out.push(byte);
                t += 9.5 * rx_bit;
            } else {
                t += step;
            }
        }
        out
    }

    #[derive(Clone)]
    enum SimBoardMode {
        Streaming(Vec<u8>),
        CliPrompt(Vec<u8>),
        Silent,
        BinaryOnly(Vec<u8>),
    }

    struct SimPorts {
        true_baud: u32,
        mode: SimBoardMode,
        fail_first_open: Option<String>,
        open_count: Arc<Mutex<usize>>,
    }

    struct SimReader {
        rx: Arc<Mutex<VecDeque<u8>>>,
    }

    struct SimWriter {
        tx_baud: u32,
        rx_baud: u32,
        mode: SimBoardMode,
        out: Arc<Mutex<VecDeque<u8>>>,
        buf: Vec<u8>,
    }

    impl Read for SimReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut q = self.rx.lock().unwrap();
            if q.is_empty() {
                drop(q);
                thread::sleep(Duration::from_millis(5));
                return Err(io::ErrorKind::TimedOut.into());
            }
            let n = buf.len().min(q.len());
            for slot in buf.iter_mut().take(n) {
                *slot = q.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    impl Write for SimWriter {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.buf.extend_from_slice(data);
            if self.buf.iter().any(|&b| b == b'\r' || b == b'\n') {
                self.buf.clear();
                if let SimBoardMode::CliPrompt(ref reply) = self.mode {
                    let rx_bytes = simulate_uart_mismatch(reply, self.tx_baud, self.rx_baud);
                    self.out.lock().unwrap().extend(rx_bytes);
                }
            }
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl PortOpener for SimPorts {
        fn open(&self, config: &SerialConfig) -> Result<PortHalves, String> {
            *self.open_count.lock().unwrap() += 1;
            if let Some(ref err) = self.fail_first_open {
                return Err(err.clone());
            }
            let q = Arc::new(Mutex::new(VecDeque::new()));
            match &self.mode {
                SimBoardMode::Streaming(bytes) => {
                    let rx_bytes = simulate_uart_mismatch(bytes, self.true_baud, config.baudrate);
                    q.lock().unwrap().extend(rx_bytes);
                }
                SimBoardMode::BinaryOnly(bytes) => {
                    let rx_bytes = simulate_uart_mismatch(bytes, self.true_baud, config.baudrate);
                    q.lock().unwrap().extend(rx_bytes);
                }
                SimBoardMode::CliPrompt(_) | SimBoardMode::Silent => {}
            }
            Ok(PortHalves {
                reader: Box::new(SimReader { rx: q.clone() }),
                writer: Box::new(SimWriter {
                    tx_baud: self.true_baud,
                    rx_baud: config.baudrate,
                    mode: self.mode.clone(),
                    out: q,
                    buf: Vec::new(),
                }),
            })
        }
    }

    fn base_cfg(port: &str) -> SerialConfig {
        SerialConfig { port: port.into(), ..SerialConfig::default() }
    }

    #[test]
    fn candidates_match_common_baudrates() {
        let a: BTreeSet<u32> = AUTO_BAUD_CANDIDATES.into_iter().collect();
        let b: BTreeSet<u32> = COMMON_BAUDRATES.into_iter().collect();
        assert_eq!(a, b);
    }

    #[test]
    fn detects_streaming_board_at_every_standard_baud() {
        let payload = b"ACME-BOARD bootloader 1.8.3\r\nFW v2.4.1 ready\r\n> ".to_vec();
        for &true_baud in &AUTO_BAUD_CANDIDATES {
            let opener = SimPorts {
                true_baud,
                mode: SimBoardMode::Streaming(payload.clone()),
                fail_first_open: None,
                open_count: Arc::default(),
            };
            let outcome = detect_baudrate(
                &opener,
                &base_cfg("SIM1"),
                "\r\n",
                &AUTO_BAUD_CANDIDATES,
                fast_timing(),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap();
            assert_eq!(
                match outcome {
                    AutoBaudOutcome::Found { baudrate, .. } => Some(baudrate),
                    _ => None,
                },
                Some(true_baud),
                "failed for streaming baud {true_baud}"
            );
        }
    }

    #[test]
    fn detects_streaming_board_with_leading_sync_noise() {
        let mut payload = vec![0xFF, 0x01];
        payload.extend_from_slice(b"telemetry voltage=3.30V temp=42.1C\r\n");
        for &true_baud in &[9600_u32, 115_200, 921_600] {
            let opener = SimPorts {
                true_baud,
                mode: SimBoardMode::Streaming(payload.clone()),
                fail_first_open: None,
                open_count: Arc::default(),
            };
            let outcome = detect_baudrate(
                &opener,
                &base_cfg("SIM2"),
                "\r\n",
                &AUTO_BAUD_CANDIDATES,
                fast_timing(),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap();
            assert!(
                matches!(outcome, AutoBaudOutcome::Found { baudrate, .. } if baudrate == true_baud),
                "expected {true_baud}, got {outcome:?}"
            );
        }
    }

    #[test]
    fn detects_idle_cli_board_at_every_standard_baud() {
        let prompt = b"\r\n> ".to_vec();
        for &true_baud in &AUTO_BAUD_CANDIDATES {
            let opener = SimPorts {
                true_baud,
                mode: SimBoardMode::CliPrompt(prompt.clone()),
                fail_first_open: None,
                open_count: Arc::default(),
            };
            let outcome = detect_baudrate(
                &opener,
                &base_cfg("SIM3"),
                "\r\n",
                &AUTO_BAUD_CANDIDATES,
                fast_timing(),
                &AtomicBool::new(false),
                |_| {},
            )
            .unwrap();
            assert_eq!(
                match outcome {
                    AutoBaudOutcome::Found { baudrate, .. } => Some(baudrate),
                    _ => None,
                },
                Some(true_baud),
                "failed for CLI prompt baud {true_baud}"
            );
        }
    }

    #[test]
    fn detects_ansi_colored_output() {
        let payload = b"\x1b[32mOK\x1b[0m ready\r\n".to_vec();
        let opener = SimPorts {
            true_baud: 57_600,
            mode: SimBoardMode::Streaming(payload),
            fail_first_open: None,
            open_count: Arc::default(),
        };
        let outcome = detect_baudrate(
            &opener,
            &base_cfg("SIM4"),
            "\r\n",
            &AUTO_BAUD_CANDIDATES,
            fast_timing(),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert!(matches!(outcome, AutoBaudOutcome::Found { baudrate: 57_600, .. }));
    }

    #[test]
    fn silent_unsupported_and_binary_boards_return_not_found() {
        // Silent board
        let silent = SimPorts {
            true_baud: 115_200,
            mode: SimBoardMode::Silent,
            fail_first_open: None,
            open_count: Arc::default(),
        };
        let out = detect_baudrate(&silent, &base_cfg("SIM"), "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(out, AutoBaudOutcome::NotFound { tried: AUTO_BAUD_CANDIDATES.to_vec() });

        // Unsupported baud rate (74880)
        let nonstandard = SimPorts {
            true_baud: 74_880,
            mode: SimBoardMode::Streaming(b"Booting ESP8266 at 74880 baud...\r\nready\r\n".to_vec()),
            fail_first_open: None,
            open_count: Arc::default(),
        };
        let out = detect_baudrate(&nonstandard, &base_cfg("SIM"), "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &AtomicBool::new(false), |_| {}).unwrap();
        assert!(matches!(out, AutoBaudOutcome::NotFound { .. }), "74880 should not match: {out:?}");

        // Binary-only stream
        let binary = SimPorts {
            true_baud: 115_200,
            mode: SimBoardMode::BinaryOnly(vec![0xAA, 0x55, 0x00, 0xFF, 0x81, 0x90, 0x02, 0xFE, 0x13, 0x00, 0xC4, 0xD2]),
            fail_first_open: None,
            open_count: Arc::default(),
        };
        let out = detect_baudrate(&binary, &base_cfg("SIM"), "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &AtomicBool::new(false), |_| {}).unwrap();
        assert!(matches!(out, AutoBaudOutcome::NotFound { .. }), "binary stream should not match: {out:?}");
    }

    #[test]
    fn cancellation_stops_probing_early() {
        let cancel = AtomicBool::new(false);
        let opener = SimPorts {
            true_baud: 115_200,
            mode: SimBoardMode::Silent,
            fail_first_open: None,
            open_count: Arc::default(),
        };
        let mut seen = 0usize;
        let out = detect_baudrate(&opener, &base_cfg("SIM"), "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &cancel, |p| {
            seen = p.index;
            if p.index == 2 {
                cancel.store(true, Ordering::SeqCst);
            }
        })
        .unwrap();
        assert!(matches!(out, AutoBaudOutcome::Cancelled { .. }), "{out:?}");
        assert!(seen <= 2);
    }

    #[test]
    fn first_open_failure_returns_error_immediately() {
        let open_count = Arc::default();
        let opener = SimPorts {
            true_baud: 115_200,
            mode: SimBoardMode::Silent,
            fail_first_open: Some("could not open port 'COM9': the device is not connected or is in use by another program".into()),
            open_count: Arc::clone(&open_count),
        };
        let err = detect_baudrate(&opener, &base_cfg("COM9"), "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &AtomicBool::new(false), |_| {}).unwrap_err();
        assert!(err.contains("COM9"));
        assert_eq!(*open_count.lock().unwrap(), 1);
    }

    #[test]
    fn demo_board_detects_115200() {
        let out = detect_baudrate(
            &DemoPorts,
            &base_cfg(crate::demo::DEMO_PORT),
            "\r\n",
            &AUTO_BAUD_CANDIDATES,
            ProbeTiming::default(),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(out, AutoBaudOutcome::Found { baudrate: 115_200, tried: vec![115_200] });
    }

    #[test]
    fn outcome_serializes_to_api_contract() {
        let found = serde_json::to_value(AutoBaudOutcome::Found { baudrate: 9600, tried: vec![115200, 9600] }).unwrap();
        assert_eq!(found, serde_json::json!({"status": "found", "baudrate": 9600, "tried": [115200, 9600]}));
        let not_found = serde_json::to_value(AutoBaudOutcome::NotFound { tried: vec![115200] }).unwrap();
        assert_eq!(not_found, serde_json::json!({"status": "not_found", "tried": [115200]}));
        let cancelled = serde_json::to_value(AutoBaudOutcome::Cancelled { tried: vec![] }).unwrap();
        assert_eq!(cancelled, serde_json::json!({"status": "cancelled", "tried": []}));
    }

    #[test]
    fn a_stalled_probe_write_moves_on_to_the_next_rate() {
        struct Silent;
        impl Read for Silent {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        // Flow control holding the line: Windows reports a write timeout as 0 bytes written.
        struct Stalled;
        impl Write for Stalled {
            fn write(&mut self, _data: &[u8]) -> io::Result<usize> {
                Ok(0)
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        struct StalledPorts;
        impl PortOpener for StalledPorts {
            fn open(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
                Ok(PortHalves { reader: Box::new(Silent), writer: Box::new(Stalled) })
            }
        }
        let config = SerialConfig { port: "SIM".into(), ..SerialConfig::default() };
        let mut probed = Vec::new();
        let out = detect_baudrate(&StalledPorts, &config, "\r\n", &AUTO_BAUD_CANDIDATES, fast_timing(), &AtomicBool::new(false), |p| {
            probed.push(p.baudrate)
        });
        assert!(matches!(out, Ok(AutoBaudOutcome::NotFound { .. })), "{out:?}");
        assert_eq!(probed.len(), AUTO_BAUD_CANDIDATES.len());
    }

    #[test]
    fn detect_baudrate_uses_open_for_probe_and_does_not_flush_writer() {
        struct ProbeReader;
        impl Read for ProbeReader {
            fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(1));
                Err(io::ErrorKind::TimedOut.into())
            }
        }
        struct NoFlushWriter(Arc<AtomicBool>);
        impl Write for NoFlushWriter {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                Ok(data.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                self.0.store(true, Ordering::SeqCst);
                Ok(())
            }
        }
        struct ProbeOnlyPorts {
            used_probe: Arc<AtomicBool>,
            flushed: Arc<AtomicBool>,
        }
        impl PortOpener for ProbeOnlyPorts {
            fn open(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
                panic!("detect_baudrate must call open_for_probe, not open");
            }
            fn open_for_probe(&self, _config: &SerialConfig) -> Result<PortHalves, String> {
                self.used_probe.store(true, Ordering::SeqCst);
                Ok(PortHalves { reader: Box::new(ProbeReader), writer: Box::new(NoFlushWriter(self.flushed.clone())) })
            }
        }
        let opener = ProbeOnlyPorts { used_probe: Arc::default(), flushed: Arc::default() };
        let cfg = SerialConfig { port: "SIM".into(), ..SerialConfig::default() };
        let out = detect_baudrate(&opener, &cfg, "\r\n", &[115_200], fast_timing(), &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(out, AutoBaudOutcome::NotFound { tried: vec![115_200] });
        assert!(opener.used_probe.load(Ordering::SeqCst));
        assert!(!opener.flushed.load(Ordering::SeqCst));
    }
}
