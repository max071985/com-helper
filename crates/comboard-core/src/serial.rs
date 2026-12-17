//! Serial port discovery, a background reader thread and line-ending normalisation.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const COMMON_BAUDRATES: [u32; 8] = [9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];
pub const PARITIES: [&str; 5] = ["None", "Even", "Odd", "Mark", "Space"];
pub const STOPBITS: [&str; 3] = ["1", "1.5", "2"];
pub const BYTESIZES: [u8; 4] = [5, 6, 7, 8];
/// Labels shown in the UI and the line ending each one sends.
pub const LINE_ENDINGS: [(&str, &str); 4] = [("CRLF (\\r\\n)", "\r\n"), ("LF (\\n)", "\n"), ("CR (\\r)", "\r"), ("None", "")];
const READ_TIMEOUT: Duration = Duration::from_millis(100);
/// How long a write may stall (CTS low, XOFF received) before it is reported as timed out.
#[cfg(windows)]
const WRITE_TIMEOUT_MS: u32 = 5_000;
/// Prefix of the error [`SerialManager::write`] returns for a stalled write; the link stays up.
pub const WRITE_TIMED_OUT: &str = "Write timed out";
/// Longest one write call to the port can block: the OS write timeout set on Windows, the
/// port timeout elsewhere.
#[cfg(windows)]
const WRITE_CALL_TIMEOUT: Duration = Duration::from_millis(WRITE_TIMEOUT_MS as u64);
#[cfg(not(windows))]
const WRITE_CALL_TIMEOUT: Duration = READ_TIMEOUT;
/// Total time one [`SerialManager::write`] may take. After a short write, another write call
/// is started only if it could block for its full [`WRITE_CALL_TIMEOUT`] and still end before
/// this, so a slow drip of short writes cannot hold the caller for many write timeouts in a
/// row. (On Windows the two are equal: a short write means the write timeout fired, and it is
/// reported as stalled at once.) [`SerialManager::send_command`] may first flush a partial
/// line, a separate write with the same bound.
const WRITE_STALL_CAP: Duration = Duration::from_millis(5_000);

/// Lock a mutex, ignoring poisoning (release builds abort on panic anyway).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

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
    /// DTR level after opening (pyserial's `dtr`). Asserted by default; boards that wire DTR to
    /// a reset / bootloader line (ESP32, Arduino) may need it released.
    #[serde(default = "default_true")]
    pub dtr: bool,
    /// RTS level after opening (pyserial's `rts`); ignored with RTS/CTS flow control, where the
    /// driver owns the line. Asserted by default.
    #[serde(default = "default_true")]
    pub rts: bool,
}

fn default_true() -> bool {
    true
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
            dtr: true,
            rts: true,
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
    #[cfg(windows)]
    let friendly = friendly_names();
    let mut ports: Vec<PortInfo> = serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            #[cfg(windows)]
            if let Some(name) = friendly.get(&p.port_name.to_ascii_uppercase()) {
                return PortInfo { label: port_label(&p.port_name, name), device: p.port_name };
            }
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

/// Windows device-manager names ("USB Serial Device (COM3)") keyed by upper-case port name,
/// like pyserial's `ListPortInfo.description`. Empty when SetupAPI fails.
#[cfg(windows)]
fn friendly_names() -> std::collections::HashMap<String, String> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DICS_FLAG_GLOBAL, DIGCF_PRESENT, DIREG_DEV, SP_DEVINFO_DATA, SPDRP_FRIENDLYNAME, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInfo, SetupDiGetClassDevsW, SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey,
    };
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Registry::{HKEY, KEY_READ, REG_SZ, RegCloseKey, RegQueryValueExW};

    const PORT_NAME_KEY: [u16; 9] = [b'P' as u16, b'o' as u16, b'r' as u16, b't' as u16, b'N' as u16, b'a' as u16, b'm' as u16, b'e' as u16, 0];

    fn from_utf16(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }

    let mut out = std::collections::HashMap::new();
    // GUID_DEVCLASS_PORTS {4d36e978-e325-11ce-bfc1-08002be10318}
    let ports_class = windows_sys::core::GUID {
        data1: 0x4d36e978,
        data2: 0xe325,
        data3: 0x11ce,
        data4: [0xbf, 0xc1, 0x08, 0x00, 0x2b, 0xe1, 0x03, 0x18],
    };
    // SAFETY: plain SetupAPI calls on a device-info set that is destroyed before returning; every
    // out-pointer references a live local and every buffer length passed matches its buffer.
    unsafe {
        let set = SetupDiGetClassDevsW(&ports_class, null(), 0, DIGCF_PRESENT);
        if set == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut index = 0;
        loop {
            let mut info: SP_DEVINFO_DATA = std::mem::zeroed();
            info.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, index, &mut info) == 0 {
                break;
            }
            index += 1;

            // "PortName" under the device's registry key, e.g. "COM3".
            let key: HKEY = SetupDiOpenDevRegKey(set, &info, DICS_FLAG_GLOBAL, 0, DIREG_DEV, KEY_READ);
            if key == INVALID_HANDLE_VALUE {
                continue;
            }
            let mut name_buf = [0u16; 256];
            let mut name_bytes = std::mem::size_of_val(&name_buf) as u32;
            let mut value_type = 0u32;
            let ok = RegQueryValueExW(
                key,
                PORT_NAME_KEY.as_ptr(),
                null(),
                &mut value_type,
                name_buf.as_mut_ptr().cast(),
                &mut name_bytes,
            ) == 0;
            RegCloseKey(key);
            if !ok || value_type != REG_SZ {
                continue;
            }
            let wchar_len = (name_bytes as usize / 2).min(name_buf.len());
            let port = from_utf16(&name_buf[..wchar_len]);
            if !port.to_ascii_uppercase().starts_with("COM") {
                continue;
            }

            let mut friendly = [0u16; 256];
            let got = SetupDiGetDeviceRegistryPropertyW(
                set,
                &info,
                SPDRP_FRIENDLYNAME,
                null_mut(),
                friendly.as_mut_ptr().cast(),
                std::mem::size_of_val(&friendly) as u32,
                null_mut(),
            ) != 0;
            let friendly = from_utf16(&friendly);
            if got && !friendly.is_empty() {
                out.insert(port.to_ascii_uppercase(), friendly);
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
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
        if self.pending_cr && text.starts_with('\n') {
            text.remove(0);
        }
        // Remember a trailing CR without touching the text: rewriting it to LF here would turn
        // a trailing "\r\r" into "\r\n", which the fold below collapses into one line break.
        self.pending_cr = text.ends_with('\r');
        text.replace("\r\n", "\n").replace('\r', "\n")
    }

    /// Flush any incomplete UTF-8 sequence.
    pub fn finish(&mut self) -> String {
        self.decode_utf8(&[], true).replace("\r\n", "\n").replace('\r', "\n")
    }
}

/// Something the reader thread reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SerialEvent {
    /// Decoded text and the moment the reader received its bytes from the port, so the
    /// session can time output by arrival rather than by when it happened to poll.
    Data { text: String, at: Instant },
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

/// Validate a serial port device name before passing it to the OS.
pub fn validate_port_name(port: &str) -> Result<(), String> {
    let trimmed = port.trim();
    if trimmed.is_empty() || trimmed != port || port.contains('\0') || port.contains("..") {
        return Err(format!("Invalid serial port name: '{}'.", port));
    }
    #[cfg(windows)]
    {
        let rest = port.strip_prefix(r"\\.\").unwrap_or(port);
        if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) {
            return Err(format!("Invalid serial port name: '{}'.", port));
        }
    }
    #[cfg(not(windows))]
    {
        let valid_chars = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'/'));
        if let Some(dev_rest) = port.strip_prefix("/dev/") {
            if !valid_chars(dev_rest) {
                return Err(format!("Invalid serial port name: '{}'.", port));
            }
        } else if !port.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-')) {
            return Err(format!("Invalid serial port name: '{}'.", port));
        }
    }
    Ok(())
}

impl PortOpener for SystemPorts {
    fn open(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        use serialport::{DataBits, FlowControl, Parity, StopBits};
        validate_port_name(&config.port)?;
        if config.baudrate == 0 {
            return Err("Baud rate must be greater than 0.".into());
        }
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
            let mut port = builder.open().map_err(|e| describe_open_error(&config.port, &e))?;
            // Best effort, like pyserial: not every adapter exposes the modem lines.
            let _ = serialport::SerialPort::write_data_terminal_ready(&mut *port, config.dtr);
            if !config.rtscts {
                let _ = serialport::SerialPort::write_request_to_send(&mut *port, config.rts);
            }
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

/// Mirrors pyserial's `_reconfigure_port` on Windows for what `serialport` cannot express:
/// Mark / Space parity, 1.5 stop bits, DTR and RTS as configured (asserted by default) or CTS handshake, and RTS/CTS
/// plus XON/XOFF together. Also gives writes a long timeout (pyserial blocks) while leaving the
/// read timeouts alone.
#[cfg(windows)]
fn apply_extended_settings(port: &serialport::COMPort, config: &SerialConfig) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Devices::Communication::{
        COMMTIMEOUTS, DCB, GetCommState, GetCommTimeouts, MARKPARITY, ONE5STOPBITS, SPACEPARITY, SetCommState, SetCommTimeouts,
    };
    // DCB bitfield layout (winbase.h).
    const F_PARITY: u32 = 1 << 1;
    const F_OUTX_CTS_FLOW: u32 = 1 << 2;
    const F_OUTX_DSR_FLOW: u32 = 1 << 3;
    const DTR_MASK: u32 = 0b11 << 4;
    const F_OUT_X: u32 = 1 << 8;
    const F_IN_X: u32 = 1 << 9;
    const RTS_MASK: u32 = 0b11 << 12;
    const DTR_CONTROL_ENABLE: u32 = 1 << 4;
    const DTR_CONTROL_DISABLE: u32 = 0;
    const RTS_CONTROL_ENABLE: u32 = 1 << 12;
    const RTS_CONTROL_DISABLE: u32 = 0;
    const RTS_CONTROL_HANDSHAKE: u32 = 0b10 << 12;

    let os_err = || format!("could not configure port: {}", io::Error::last_os_error());
    let handle = port.as_raw_handle() as isize;
    // SAFETY: `handle` is the open COM port owned by `port`; DCB and COMMTIMEOUTS are plain data
    // and every pointer passed refers to a live local.
    unsafe {
        let mut dcb: DCB = std::mem::zeroed();
        dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
        if GetCommState(handle, &mut dcb) == 0 {
            return Err(os_err());
        }
        match config.parity.as_str() {
            "Mark" => {
                dcb.Parity = MARKPARITY;
                dcb._bitfield |= F_PARITY;
            }
            "Space" => {
                dcb.Parity = SPACEPARITY;
                dcb._bitfield |= F_PARITY;
            }
            _ => {}
        }
        if config.stopbits == "1.5" {
            dcb.StopBits = ONE5STOPBITS;
        }
        // DTR on, DSR flow off; RTS on or CTS handshake; XON/XOFF independent of RTS/CTS.
        dcb._bitfield &= !(DTR_MASK | RTS_MASK | F_OUTX_CTS_FLOW | F_OUTX_DSR_FLOW | F_OUT_X | F_IN_X);
        dcb._bitfield |= if config.dtr { DTR_CONTROL_ENABLE } else { DTR_CONTROL_DISABLE };
        if config.rtscts {
            dcb._bitfield |= RTS_CONTROL_HANDSHAKE | F_OUTX_CTS_FLOW;
        } else {
            dcb._bitfield |= if config.rts { RTS_CONTROL_ENABLE } else { RTS_CONTROL_DISABLE };
        }
        if config.xonxoff {
            dcb._bitfield |= F_OUT_X | F_IN_X;
        }
        dcb.XonChar = 17;
        dcb.XoffChar = 19;
        if SetCommState(handle, &dcb) == 0 {
            return Err(os_err());
        }

        // Long write timeout; the read fields stay as `serialport` set them.
        let mut timeouts: COMMTIMEOUTS = std::mem::zeroed();
        if GetCommTimeouts(handle, &mut timeouts) == 0 {
            return Err(os_err());
        }
        timeouts.WriteTotalTimeoutConstant = WRITE_TIMEOUT_MS;
        timeouts.WriteTotalTimeoutMultiplier = 0;
        if SetCommTimeouts(handle, &timeouts) == 0 {
            return Err(os_err());
        }
    }
    Ok(())
}

struct Active {
    config: SerialConfig,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    stop: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    /// A write timed out after some bytes went out: the board may hold a partial command line.
    line_dirty: Arc<AtomicBool>,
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
        lock(&self.active).as_ref().is_some_and(|a| !a.closed.load(Ordering::SeqCst))
    }

    pub fn current_config(&self) -> Option<SerialConfig> {
        let guard = lock(&self.active);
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
                            let at = Instant::now();
                            let text = decoder.feed(&buf[..n]);
                            if !text.is_empty() {
                                let _ = tx.send(SerialEvent::Data { text, at });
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
                    let _ = tx.send(SerialEvent::Data { text: tail, at: Instant::now() });
                }
                drop(reader);
                let _ = done_tx.send(());
            })
            .map_err(|e| e.to_string())?;
        *lock(&self.active) = Some(Active {
            config: config.clone(),
            writer: Arc::new(Mutex::new(writer)),
            stop,
            closed,
            line_dirty: Arc::default(),
            done,
        });
        Ok(())
    }

    /// Stop the reader and close the port (waits up to 0.5 s for the reader to let go).
    pub fn disconnect(&self) {
        let active = lock(&self.active).take();
        if let Some(a) = active {
            a.stop.store(true, Ordering::SeqCst);
            drop(a.writer);
            let _ = a.done.recv_timeout(Duration::from_millis(500));
        }
    }

    /// Write raw bytes. A real I/O error closes the connection and reports it; a write that
    /// stalls (flow control) returns `Err("Write timed out ...")` and leaves the link up. If
    /// part of the data already went out, the line is marked dirty (see
    /// [`SerialManager::flush_partial_line`]).
    pub fn write(&self, data: &[u8]) -> Result<usize, String> {
        let (writer, closed, line_dirty) = {
            let guard = lock(&self.active);
            match guard.as_ref().filter(|a| !a.closed.load(Ordering::SeqCst)) {
                Some(a) => (a.writer.clone(), a.closed.clone(), a.line_dirty.clone()),
                None => return Err("Serial port is not connected.".into()),
            }
        };
        let mut w = lock(&writer);
        let deadline = Instant::now() + WRITE_STALL_CAP;
        let mut sent = 0;
        let timed_out = |sent: usize| {
            // `sent` is only a lower bound (an adapter may still push out what it buffered),
            // so any partial command is assumed to be sitting in the board's input line.
            if sent > 0 {
                line_dirty.store(true, Ordering::SeqCst);
            }
            Err(format!("{WRITE_TIMED_OUT} ({sent} of {} bytes sent; check flow control)", data.len()))
        };
        while sent < data.len() {
            match w.write(&data[sent..]) {
                Ok(0) => return timed_out(sent),
                Ok(n) => {
                    sent += n;
                    if sent < data.len() && deadline.saturating_duration_since(Instant::now()) < WRITE_CALL_TIMEOUT {
                        return timed_out(sent);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => return timed_out(sent),
                Err(e) => {
                    closed.store(true, Ordering::SeqCst);
                    let _ = self.tx.send(SerialEvent::Disconnected(e.to_string()));
                    return Err(e.to_string());
                }
            }
        }
        Ok(data.len())
    }

    /// Send a CLI command followed by `line_ending`, first terminating a partial command a
    /// stalled write may have left on the board (see [`SerialManager::flush_partial_line`]).
    pub fn send_command(&self, command: &str, line_ending: &str) -> Result<usize, String> {
        self.flush_partial_line(line_ending)?;
        self.write(format!("{command}{line_ending}").as_bytes())
    }

    /// Whether a timed-out write left part of a command in the board's input line.
    pub fn line_dirty(&self) -> bool {
        lock(&self.active).as_ref().is_some_and(|a| a.line_dirty.load(Ordering::SeqCst))
    }

    /// If a timed-out write left a partial command on the board, send `line_ending` on its own
    /// so the board finishes (and rejects) that line instead of prefixing it to the next
    /// command. Returns whether anything was sent. With no line ending there is nothing to
    /// terminate the line with, so the flag is just cleared.
    pub fn flush_partial_line(&self, line_ending: &str) -> Result<bool, String> {
        let dirty = lock(&self.active).as_ref().is_some_and(|a| a.line_dirty.swap(false, Ordering::SeqCst));
        if !dirty || line_ending.is_empty() {
            return Ok(false);
        }
        if let Err(e) = self.write(line_ending.as_bytes()) {
            // The partial command is still on the board: flush it before the next send.
            if let Some(a) = lock(&self.active).as_ref() {
                a.line_dirty.store(true, Ordering::SeqCst);
            }
            return Err(e);
        }
        Ok(true)
    }

    /// Everything the reader reported since the last call.
    pub fn drain_events(&self) -> Vec<SerialEvent> {
        let rx = lock(&self.rx);
        let mut events: Vec<SerialEvent> = rx.try_iter().collect();
        // A dead connection is cleaned up once the UI has heard about it.
        if events.iter().any(|e| !matches!(e, SerialEvent::Data { .. })) {
            let mut guard = lock(&self.active);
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
    fn decoder_output_does_not_depend_on_read_boundaries() {
        for raw in [&b"x\r\r\ny"[..], b"x\r\ry", b"ok\r\r\r", b"a\r\n\r\nb\r"] {
            let whole = TextDecoder::new().feed(raw);
            for cut in 0..=raw.len() {
                let mut d = TextDecoder::new();
                let split = d.feed(&raw[..cut]) + &d.feed(&raw[cut..]);
                assert_eq!(split, whole, "{raw:?} split at {cut}");
            }
        }
        assert_eq!(TextDecoder::new().feed(b"x\r\r\ny"), "x\n\ny");
        assert_eq!(TextDecoder::new().feed(b"x\r\ry"), "x\n\ny");
        // Every pair of cuts too, so a lone CR chunk between two others is covered.
        let raw = b"x\r\r\ny";
        for i in 0..=raw.len() {
            for j in i..=raw.len() {
                let mut d = TextDecoder::new();
                let split = d.feed(&raw[..i]) + &d.feed(&raw[i..j]) + &d.feed(&raw[j..]);
                assert_eq!(split, "x\n\ny", "cuts at {i} and {j}");
            }
        }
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
    #[ignore = "prints the ports of the machine it runs on"]
    fn print_local_ports() {
        for p in list_serial_ports() {
            println!("{} => {}", p.device, p.label);
        }
    }

    #[test]
    fn natural_port_order() {
        let mut v = vec!["COM10", "COM2", "COM1"];
        v.sort_by_key(|s| natural_key(s));
        assert_eq!(v, ["COM1", "COM2", "COM10"]);
    }

    #[test]
    fn port_name_validation_blocks_traversal_and_unc() {
        assert!(validate_port_name("COM3").is_ok());
        assert!(validate_port_name("CNCA0").is_ok());
        #[cfg(windows)]
        assert!(validate_port_name(r"\\.\COM12").is_ok());
        for bad in ["", " ", "COM1\0", "../COM1", r"\\evil\share\foo", r"C:\Windows\foo"] {
            assert!(validate_port_name(bad).is_err(), "{bad:?}");
        }
    }
}
