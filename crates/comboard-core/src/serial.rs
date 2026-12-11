//! Serial port discovery, a background reader thread and line-ending normalisation.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const COMMON_BAUDRATES: [u32; 8] = [9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
pub const PARITIES: [&str; 5] = ["None", "Even", "Odd", "Mark", "Space"];
pub const STOPBITS: [&str; 3] = ["1", "1.5", "2"];
pub const BYTESIZES: [u8; 4] = [5, 6, 7, 8];
/// Labels shown in the UI and the line ending each one sends.
pub const LINE_ENDINGS: [(&str, &str); 4] = [("CRLF (\\r\\n)", "\r\n"), ("LF (\\n)", "\n"), ("CR (\\r)", "\r"), ("None", "")];
const READ_TIMEOUT: Duration = Duration::from_millis(100);

/// Serial connection parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialConfig {
    pub port: String,
    pub baudrate: u32,
    pub bytesize: u8,
    /// None / Even / Odd / Mark / Space
    pub parity: String,
    /// "1" / "1.5" / "2"
    pub stopbits: String,
    pub rtscts: bool,
    pub xonxoff: bool,
}

impl Default for SerialConfig {
    fn default() -> Self {
        Self {
            port: String::new(),
            baudrate: 115_200,
            bytesize: 8,
            parity: "None".into(),
            stopbits: "1".into(),
            rtscts: false,
            xonxoff: false,
        }
    }
}

/// One port as listed in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PortInfo {
    pub device: String,
    pub label: String,
}

fn port_label(device: &str, description: &str) -> String {
    let desc = description.trim();
    if desc.is_empty() || desc == device {
        device.to_string()
    } else if desc.contains(&format!("({device})")) || desc.starts_with(device) {
        desc.to_string()
    } else {
        format!("{device} — {desc}")
    }
}

/// Order COM2 before COM10.
fn natural_key(s: &str) -> (String, u64) {
    let digits: String = s.chars().rev().take_while(char::is_ascii_digit).collect::<Vec<_>>().into_iter().rev().collect();
    let prefix = &s[..s.len() - digits.len()];
    (prefix.to_ascii_uppercase(), digits.parse().unwrap_or(0))
}

/// Available serial ports, sorted naturally.
pub fn list_serial_ports() -> Vec<PortInfo> {
    let mut ports: Vec<PortInfo> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            let desc = match &p.port_type {
                serialport::SerialPortType::UsbPort(info) => info.product.clone().unwrap_or_default(),
                serialport::SerialPortType::BluetoothPort => "Bluetooth".into(),
                _ => String::new(),
            };
            PortInfo { label: port_label(&p.port_name, &desc), device: p.port_name }
        })
        .collect();
    ports.sort_by_key(|p| natural_key(&p.device));
    ports.dedup_by(|a, b| a.device == b.device);
    ports
}

/// Incremental UTF-8 decoding with U+FFFD for bad bytes (like Python's "replace"),
/// then CRLF / CR folded to LF, including a CR at the end of one chunk followed by an
/// LF at the start of the next.
#[derive(Debug, Default)]
pub struct TextDecoder {
    pending: Vec<u8>,
    pending_cr: bool,
}

impl TextDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    fn decode_utf8(&mut self, raw: &[u8], final_: bool) -> String {
        self.pending.extend_from_slice(raw);
        let mut out = String::new();
        let mut rest: &[u8] = &self.pending;
        loop {
            match std::str::from_utf8(rest) {
                Ok(s) => {
                    out.push_str(s);
                    rest = &[];
                    break;
                }
                Err(e) => {
                    let valid = e.valid_up_to();
                    out.push_str(std::str::from_utf8(&rest[..valid]).expect("valid prefix"));
                    match e.error_len() {
                        Some(n) => {
                            out.push('\u{FFFD}');
                            rest = &rest[valid + n..];
                        }
                        None if final_ => {
                            out.push('\u{FFFD}');
                            rest = &[];
                            break;
                        }
                        None => {
                            rest = &rest[valid..];
                            break;
                        }
                    }
                }
            }
        }
        self.pending = rest.to_vec();
        out
    }

    /// Decode a chunk of bytes into normalised text (may be empty).
    pub fn feed(&mut self, raw: &[u8]) -> String {
        let mut text = self.decode_utf8(raw, false);
        if text.is_empty() {
            return text;
        }
        if self.pending_cr {
            if let Some(rest) = text.strip_prefix('\n') {
                text = rest.to_string();
            }
            self.pending_cr = false;
        }
        if text.ends_with('\r') {
            self.pending_cr = true;
            text.pop();
            text.push('\n');
        }
        text.replace("\r\n", "\n").replace('\r', "\n")
    }

    /// Flush any incomplete UTF-8 sequence.
    pub fn finish(&mut self) -> String {
        self.decode_utf8(&[], true).replace("\r\n", "\n").replace('\r', "\n")
    }
}

/// Something the reader thread reports.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", content = "text", rename_all = "lowercase")]
pub enum SerialEvent {
    Data(String),
    Disconnected(String),
    Error(String),
}

/// An open port split into a reading and a writing half.
pub struct PortHalves {
    /// Reads return `Ok(0)` or a `TimedOut` / `WouldBlock` error when no data arrived.
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

/// Opens ports: the real one uses `serialport`; tests and the demo board plug in others.
pub trait PortOpener: Send + Sync {
    fn open(&self, config: &SerialConfig) -> Result<PortHalves, String>;
}

/// Opens real serial ports.
pub struct SystemPorts;

impl PortOpener for SystemPorts {
    fn open(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        use serialport::{DataBits, FlowControl, Parity, StopBits};
        let data_bits = match config.bytesize {
            5 => DataBits::Five,
            6 => DataBits::Six,
            7 => DataBits::Seven,
            _ => DataBits::Eight,
        };
        let parity = match config.parity.as_str() {
            "Even" => Parity::Even,
            "Odd" => Parity::Odd,
            _ => Parity::None,
        };
        let stop_bits = if config.stopbits == "2" { StopBits::Two } else { StopBits::One };
        let flow = if config.rtscts {
            FlowControl::Hardware
        } else if config.xonxoff {
            FlowControl::Software
        } else {
            FlowControl::None
        };
        let builder = serialport::new(&config.port, config.baudrate)
            .data_bits(data_bits)
            .parity(parity)
            .stop_bits(stop_bits)
            .flow_control(flow)
            .timeout(READ_TIMEOUT);
        #[cfg(windows)]
        {
            let port = builder.open_native().map_err(|e| describe_open_error(&config.port, &e))?;
            apply_extended_settings(&port, config)?;
            let reader = port.try_clone_native().map_err(|e| e.to_string())?;
            Ok(PortHalves { reader: Box::new(reader), writer: Box::new(port) })
        }
        #[cfg(not(windows))]
        {
            if matches!(config.parity.as_str(), "Mark" | "Space") || config.stopbits == "1.5" {
                return Err(format!("{} parity / {} stop bits are only supported on Windows.", config.parity, config.stopbits));
            }
            let port = builder.open().map_err(|e| describe_open_error(&config.port, &e))?;
            let reader = port.try_clone().map_err(|e| e.to_string())?;
            Ok(PortHalves { reader: Box::new(reader), writer: Box::new(port) })
        }
    }
}

fn describe_open_error(port: &str, e: &serialport::Error) -> String {
    match e.kind() {
        serialport::ErrorKind::NoDevice => format!("could not open port '{port}': the device is not connected or is in use by another program"),
        _ => format!("could not open port '{port}': {e}"),
    }
}

/// Mark / Space parity and 1.5 stop bits, which `serialport` does not expose.
#[cfg(windows)]
fn apply_extended_settings(port: &serialport::COMPort, config: &SerialConfig) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Devices::Communication::{DCB, GetCommState, MARKPARITY, ONE5STOPBITS, SPACEPARITY, SetCommState};
    let parity = match config.parity.as_str() {
        "Mark" => Some(MARKPARITY),
        "Space" => Some(SPACEPARITY),
        _ => None,
    };
    let one5 = config.stopbits == "1.5";
    if parity.is_none() && !one5 {
        return Ok(());
    }
    let handle = port.as_raw_handle() as isize;
    // SAFETY: `handle` is the open COM port owned by `port`; DCB is plain data.
    unsafe {
        let mut dcb: DCB = std::mem::zeroed();
        dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
        if GetCommState(handle, &mut dcb) == 0 {
            return Err(format!("could not configure port: {}", io::Error::last_os_error()));
        }
        if let Some(p) = parity {
            dcb.Parity = p;
            dcb._bitfield |= 0b10; // fParity
        }
        if one5 {
            dcb.StopBits = ONE5STOPBITS;
        }
        if SetCommState(handle, &dcb) == 0 {
            return Err(format!("could not configure port: {}", io::Error::last_os_error()));
        }
    }
    Ok(())
}

struct Active {
    config: SerialConfig,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    stop: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    done: Receiver<()>,
}

/// Owns the connection and a background reader thread that reports [`SerialEvent`]s.
pub struct SerialManager {
    opener: Box<dyn PortOpener>,
    active: Mutex<Option<Active>>,
    tx: Sender<SerialEvent>,
    rx: Mutex<Receiver<SerialEvent>>,
}

impl SerialManager {
    pub fn new(opener: Box<dyn PortOpener>) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { opener, active: Mutex::new(None), tx, rx: Mutex::new(rx) }
    }

    pub fn is_connected(&self) -> bool {
        self.active.lock().expect("serial lock").as_ref().is_some_and(|a| !a.closed.load(Ordering::SeqCst))
    }

    pub fn current_config(&self) -> Option<SerialConfig> {
        let guard = self.active.lock().expect("serial lock");
        guard.as_ref().filter(|a| !a.closed.load(Ordering::SeqCst)).map(|a| a.config.clone())
    }

    /// Open the port and start reading (closing any previous connection first).
    pub fn connect(&self, config: &SerialConfig) -> Result<(), String> {
        self.disconnect();
        let PortHalves { mut reader, writer } = self.opener.open(config)?;
        let stop = Arc::new(AtomicBool::new(false));
        let closed = Arc::new(AtomicBool::new(false));
        let (done_tx, done) = mpsc::channel();
        let tx = self.tx.clone();
        let (stop_r, closed_r) = (stop.clone(), closed.clone());
        thread::Builder::new()
            .name(format!("SerialReader-{}", config.port))
            .spawn(move || {
                let mut decoder = TextDecoder::new();
                let mut buf = [0u8; 4096];
                while !stop_r.load(Ordering::SeqCst) {
                    match reader.read(&mut buf) {
                        Ok(0) => thread::sleep(Duration::from_millis(5)),
                        Ok(n) => {
                            let text = decoder.feed(&buf[..n]);
                            if !text.is_empty() {
                                let _ = tx.send(SerialEvent::Data(text));
                            }
                        }
                        Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted) => {}
                        Err(e) => {
                            if !stop_r.load(Ordering::SeqCst) {
                                closed_r.store(true, Ordering::SeqCst);
                                let _ = tx.send(SerialEvent::Disconnected(e.to_string()));
                            }
                            break;
                        }
                    }
                }
                let tail = decoder.finish();
                if !tail.is_empty() {
                    let _ = tx.send(SerialEvent::Data(tail));
                }
                drop(reader);
                let _ = done_tx.send(());
            })
            .map_err(|e| e.to_string())?;
        *self.active.lock().expect("serial lock") =
            Some(Active { config: config.clone(), writer: Arc::new(Mutex::new(writer)), stop, closed, done });
        Ok(())
    }

    /// Stop the reader and close the port (waits up to 0.5 s for the reader to let go).
    pub fn disconnect(&self) {
        let active = self.active.lock().expect("serial lock").take();
        if let Some(a) = active {
            a.stop.store(true, Ordering::SeqCst);
            drop(a.writer);
            let _ = a.done.recv_timeout(Duration::from_millis(500));
        }
    }

    /// Write raw bytes. A write failure closes the connection and reports it.
    pub fn write(&self, data: &[u8]) -> Result<usize, String> {
        let (writer, closed) = {
            let guard = self.active.lock().expect("serial lock");
            match guard.as_ref().filter(|a| !a.closed.load(Ordering::SeqCst)) {
                Some(a) => (a.writer.clone(), a.closed.clone()),
                None => return Err("Serial port is not connected.".into()),
            }
        };
        let mut w = writer.lock().expect("writer lock");
        let result = w.write_all(data).and_then(|()| w.flush());
        match result {
            Ok(()) => Ok(data.len()),
            Err(e) => {
                closed.store(true, Ordering::SeqCst);
                let _ = self.tx.send(SerialEvent::Disconnected(e.to_string()));
                Err(e.to_string())
            }
        }
    }

    /// Send a CLI command followed by `line_ending`.
    pub fn send_command(&self, command: &str, line_ending: &str) -> Result<usize, String> {
        self.write(format!("{command}{line_ending}").as_bytes())
    }

    /// Everything the reader reported since the last call.
    pub fn drain_events(&self) -> Vec<SerialEvent> {
        let rx = self.rx.lock().expect("event lock");
        let mut events: Vec<SerialEvent> = rx.try_iter().collect();
        // A dead connection is cleaned up once the UI has heard about it.
        if events.iter().any(|e| !matches!(e, SerialEvent::Data(_))) {
            let mut guard = self.active.lock().expect("serial lock");
            if guard.as_ref().is_some_and(|a| a.closed.load(Ordering::SeqCst)) {
                if let Some(a) = guard.take() {
                    a.stop.store(true, Ordering::SeqCst);
                }
            }
        }
        events.shrink_to_fit();
        events
    }
}

impl Drop for SerialManager {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoder_folds_line_endings_across_chunks() {
        let mut d = TextDecoder::new();
        assert_eq!(d.feed(b"a\r"), "a\n");
        assert_eq!(d.feed(b"\nb\r\nc\rd"), "b\nc\nd");
        assert_eq!(d.feed(b"\r"), "\n");
        assert_eq!(d.feed(b"x"), "x");
    }

    #[test]
    fn decoder_handles_split_and_bad_utf8() {
        let mut d = TextDecoder::new();
        let check = "✓".as_bytes();
        assert_eq!(d.feed(&check[..1]), "");
        assert_eq!(d.feed(&check[1..]), "✓");
        assert_eq!(d.feed(b"\xffok"), "\u{FFFD}ok");
        assert_eq!(d.feed(&check[..2]), "");
        assert_eq!(d.finish(), "\u{FFFD}");
    }

    #[test]
    fn labels_match_python() {
        assert_eq!(port_label("COM3", ""), "COM3");
        assert_eq!(port_label("COM3", "COM3"), "COM3");
        assert_eq!(port_label("COM3", "USB Serial Device (COM3)"), "USB Serial Device (COM3)");
        assert_eq!(port_label("COM3", "Silicon Labs CP210x"), "COM3 — Silicon Labs CP210x");
    }

    #[test]
    fn natural_port_order() {
        let mut v = vec!["COM10", "COM2", "COM1"];
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, ["COM1", "COM2", "COM10"]);
    }
}
