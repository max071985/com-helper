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
/// Shorter write timeout used when probing candidate baud rates in Auto-Connect.
#[cfg(windows)]
const PROBE_WRITE_TIMEOUT_MS: u32 = 400;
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

    /// Open for auto-baud probing (uses a shorter write timeout on Windows so stalled
    /// flow-control lines do not stall each candidate baud rate for seconds).
    fn open_for_probe(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        self.open(config)
    }
}

/// Per-phase timing of opening a serial port on Windows (milliseconds).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpenTiming {
    pub create_file_ms: u64,
    pub setup_comm_ms: u64,
    pub get_comm_state_ms: u64,
    pub set_comm_state_ms: u64,
    pub set_timeouts_ms: u64,
    pub clear_error_ms: u64,
    pub total_ms: u64,
}

impl OpenTiming {
    /// Returns a human-readable summary naming the slowest Win32 phase when opening took >= 1 s.
    pub fn slow_summary(&self) -> Option<String> {
        if self.total_ms < 1_000 {
            return None;
        }
        let phases = [
            ("CreateFileW", self.create_file_ms),
            ("SetupComm", self.setup_comm_ms),
            ("GetCommState", self.get_comm_state_ms),
            ("SetCommState", self.set_comm_state_ms),
            ("SetCommTimeouts", self.set_timeouts_ms),
            ("ClearCommError", self.clear_error_ms),
        ];
        let (slowest_name, slowest_ms) = phases.into_iter().max_by_key(|(_, ms)| *ms).unwrap_or(("open", self.total_ms));
        Some(format!(
            "open took {:.1}s ({slowest_name} {:.1}s — see serial.log)",
            self.total_ms as f64 / 1000.0,
            slowest_ms as f64 / 1000.0
        ))
    }
}

static LAST_SLOW_OPEN_NOTE: Mutex<Option<String>> = Mutex::new(None);

/// Take and clear the diagnostic note from the last slow (`>= 1 s`) port open, if any.
pub fn take_last_slow_open_note() -> Option<String> {
    lock(&LAST_SLOW_OPEN_NOTE).take()
}

#[cfg(windows)]
fn record_slow_open(config: &SerialConfig, timing: &OpenTiming) {
    let Some(summary) = timing.slow_summary() else {
        return;
    };
    *lock(&LAST_SLOW_OPEN_NOTE) = Some(summary);
    let path = crate::workflow::store::app_data_file("serial.log");
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let ts = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    let line = format!(
        "[{ts}] slow_open port={} baud={} framing={}/{}/{} flow={} dtr={} rts={} total_ms={} create_file_ms={} setup_comm_ms={} get_comm_state_ms={} set_comm_state_ms={} set_timeouts_ms={} clear_error_ms={}\n",
        config.port,
        config.baudrate,
        config.bytesize,
        config.parity,
        config.stopbits,
        if config.rtscts {
            "RTS/CTS"
        } else if config.xonxoff {
            "XON/XOFF"
        } else {
            "None"
        },
        config.dtr,
        config.rts,
        timing.total_ms,
        timing.create_file_ms,
        timing.setup_comm_ms,
        timing.get_comm_state_ms,
        timing.set_comm_state_ms,
        timing.set_timeouts_ms,
        timing.clear_error_ms,
    );
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// Cancellation handle for an in-flight port open (on Windows, interrupts synchronous driver calls
/// such as `CreateFileW` / `SetCommState` via `CancelSynchronousIo`).
#[derive(Debug, Default)]
pub struct OpenCancelToken {
    cancelled: AtomicBool,
    #[cfg(windows)]
    thread_handle: Mutex<Option<isize>>,
}

impl OpenCancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&self) {
        self.cancelled.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        #[cfg(windows)]
        {
            let guard = lock(&self.thread_handle);
            if let Some(handle) = *guard {
                // SAFETY: `guard` holds the mutex so `HandleGuard::drop` cannot close `handle` concurrently.
                unsafe {
                    windows_sys::Win32::System::IO::CancelSynchronousIo(handle);
                }
            }
        }
    }

    /// Run `f` on the current thread while allowing [`OpenCancelToken::cancel`] to abort a
    /// blocked Windows synchronous I/O call (`CreateFileW`, `SetCommState`, etc.).
    pub fn run_cancellable<T>(&self, f: impl FnOnce() -> T) -> T {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{CloseHandle, DUPLICATE_SAME_ACCESS, DuplicateHandle};
            use windows_sys::Win32::System::IO::CancelSynchronousIo;
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentThread};

            struct HandleGuard<'a>(&'a Mutex<Option<isize>>, Option<isize>);
            impl Drop for HandleGuard<'_> {
                fn drop(&mut self) {
                    let mut guard = lock(self.0);
                    *guard = None;
                    if let Some(h) = self.1 {
                        // SAFETY: `guard` prevents `cancel()` from using `h` while it is closed.
                        unsafe {
                            CloseHandle(h);
                        }
                    }
                }
            }

            let mut dup: isize = 0;
            // SAFETY: duplicates the current thread pseudo-handle into a real handle for `CancelSynchronousIo`.
            let ok = unsafe { DuplicateHandle(GetCurrentProcess(), GetCurrentThread(), GetCurrentProcess(), &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) } != 0;
            let guard = if ok && dup != 0 {
                *lock(&self.thread_handle) = Some(dup);
                if self.is_cancelled() {
                    // SAFETY: `dup` is a valid thread handle for the current thread.
                    unsafe {
                        CancelSynchronousIo(dup);
                    }
                }
                Some(HandleGuard(&self.thread_handle, Some(dup)))
            } else {
                None
            };
            let out = f();
            drop(guard);
            out
        }
        #[cfg(not(windows))]
        {
            f()
        }
    }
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
        #[cfg(windows)]
        {
            open_windows_port(config, WRITE_TIMEOUT_MS)
        }
        #[cfg(not(windows))]
        {
            open_posix_port(config)
        }
    }

    fn open_for_probe(&self, config: &SerialConfig) -> Result<PortHalves, String> {
        #[cfg(windows)]
        {
            open_windows_port(config, PROBE_WRITE_TIMEOUT_MS)
        }
        #[cfg(not(windows))]
        {
            self.open(config)
        }
    }
}

#[cfg(not(windows))]
fn open_posix_port(config: &SerialConfig) -> Result<PortHalves, String> {
    use serialport::{DataBits, FlowControl, Parity, StopBits};
    validate_port_name(&config.port)?;
    if config.baudrate == 0 {
        return Err("Baud rate must be greater than 0.".into());
    }
    if matches!(config.parity.as_str(), "Mark" | "Space") || config.stopbits == "1.5" {
        return Err(format!("{} parity / {} stop bits are only supported on Windows.", config.parity, config.stopbits));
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
    let mut port = builder.open().map_err(|e| describe_open_error(&config.port, &e))?;
    // Best effort, like pyserial: not every adapter exposes the modem lines.
    let _ = serialport::SerialPort::write_data_terminal_ready(&mut *port, config.dtr);
    if !config.rtscts {
        let _ = serialport::SerialPort::write_request_to_send(&mut *port, config.rts);
    }
    let reader = port.try_clone().map_err(|e| e.to_string())?;
    Ok(PortHalves { reader: Box::new(reader), writer: Box::new(port) })
}

#[cfg(not(windows))]
fn describe_open_error(port: &str, e: &serialport::Error) -> String {
    match e.kind() {
        serialport::ErrorKind::NoDevice => format!("could not open port '{port}': the device is not connected or is in use by another program"),
        _ => format!("could not open port '{port}': {e}"),
    }
}

#[cfg(windows)]
struct WinPortHandle(isize);

#[cfg(windows)]
impl Drop for WinPortHandle {
    fn drop(&mut self) {
        if self.0 != 0 && self.0 != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            // SAFETY: `self.0` is an owned COM port handle opened by `CreateFileW`.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
struct WinEvent(isize);

#[cfg(windows)]
impl WinEvent {
    fn new_manual_reset() -> io::Result<Self> {
        // SAFETY: creating an unnamed manual-reset unsignalled event object.
        let h = unsafe { windows_sys::Win32::System::Threading::CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if h == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(h))
        }
    }
}

#[cfg(windows)]
impl Drop for WinEvent {
    fn drop(&mut self) {
        if self.0 != 0 {
            // SAFETY: `self.0` is an owned event handle created by `CreateEventW`.
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
struct WinOverlappedReader {
    port: Arc<WinPortHandle>,
    event: WinEvent,
}

#[cfg(windows)]
impl Read for WinOverlappedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_OPERATION_ABORTED};
        use windows_sys::Win32::Storage::FileSystem::ReadFile;
        use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
        use windows_sys::Win32::System::Threading::ResetEvent;

        if buf.is_empty() {
            return Ok(0);
        }
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut transferred: u32 = 0;
        // SAFETY: `ov` stays on the stack until `GetOverlappedResult` completes (or `CancelIoEx`
        // + `GetOverlappedResult` drains it). `buf` is valid for `len` bytes for the same lifetime.
        unsafe {
            ResetEvent(self.event.0);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = self.event.0;
            let ok = ReadFile(self.port.handle(), buf.as_mut_ptr(), len, &mut transferred, &mut ov);
            if ok == 0 {
                let err = io::Error::last_os_error();
                let code = err.raw_os_error().map(|c| c as u32);
                if code == Some(ERROR_IO_PENDING) {
                    if GetOverlappedResult(self.port.handle(), &ov, &mut transferred, 1) == 0 {
                        let ov_err = io::Error::last_os_error();
                        if ov_err.raw_os_error().map(|c| c as u32) == Some(ERROR_OPERATION_ABORTED) {
                            return Err(io::Error::new(io::ErrorKind::Interrupted, ov_err));
                        }
                        return Err(ov_err);
                    }
                } else if code == Some(ERROR_OPERATION_ABORTED) {
                    return Err(io::Error::new(io::ErrorKind::Interrupted, err));
                } else {
                    let _ = CancelIoEx(self.port.handle(), &ov);
                    return Err(err);
                }
            }
        }
        if transferred == 0 {
            Err(io::Error::new(io::ErrorKind::TimedOut, "Operation timed out"))
        } else {
            Ok(transferred as usize)
        }
    }
}

#[cfg(windows)]
struct WinOverlappedWriter {
    port: Arc<WinPortHandle>,
    event: WinEvent,
}

#[cfg(windows)]
impl Write for WinOverlappedWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_OPERATION_ABORTED};
        use windows_sys::Win32::Storage::FileSystem::WriteFile;
        use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
        use windows_sys::Win32::System::Threading::ResetEvent;

        if buf.is_empty() {
            return Ok(0);
        }
        let len = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut transferred: u32 = 0;
        // SAFETY: `ov` stays on the stack until `GetOverlappedResult` completes. `buf` stays alive for this call.
        unsafe {
            ResetEvent(self.event.0);
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = self.event.0;
            let ok = WriteFile(self.port.handle(), buf.as_ptr(), len, &mut transferred, &mut ov);
            if ok == 0 {
                let err = io::Error::last_os_error();
                let code = err.raw_os_error().map(|c| c as u32);
                if code == Some(ERROR_IO_PENDING) {
                    if GetOverlappedResult(self.port.handle(), &ov, &mut transferred, 1) == 0 {
                        let ov_err = io::Error::last_os_error();
                        if ov_err.raw_os_error().map(|c| c as u32) == Some(ERROR_OPERATION_ABORTED) {
                            return Err(io::Error::new(io::ErrorKind::Interrupted, ov_err));
                        }
                        return Err(ov_err);
                    }
                } else {
                    let _ = CancelIoEx(self.port.handle(), &ov);
                    return Err(err);
                }
            }
        }
        Ok(transferred as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for WinOverlappedWriter {
    fn drop(&mut self) {
        // Wake up any blocked `ReadFile` on the reader thread immediately on disconnect.
        // SAFETY: `self.port.handle()` is a live COM port handle.
        unsafe {
            windows_sys::Win32::System::IO::CancelIoEx(self.port.handle(), std::ptr::null());
        }
    }
}

#[cfg(windows)]
impl WinPortHandle {
    fn handle(&self) -> isize {
        self.0
    }
}

/// Populate a Windows `DCB` with all framing, flow-control and DTR/RTS settings in one pass so a
/// single `SetCommState` call applies everything without a LOW->HIGH DTR/RTS reset pulse.
#[cfg(windows)]
fn configure_dcb(dcb: &mut windows_sys::Win32::Devices::Communication::DCB, config: &SerialConfig) {
    use windows_sys::Win32::Devices::Communication::{
        EVENPARITY, MARKPARITY, NOPARITY, ODDPARITY, ONE5STOPBITS, ONESTOPBIT, SPACEPARITY, TWOSTOPBITS,
    };

    const F_BINARY: u32 = 1 << 0;
    const F_PARITY: u32 = 1 << 1;
    const F_OUTX_CTS_FLOW: u32 = 1 << 2;
    const F_OUTX_DSR_FLOW: u32 = 1 << 3;
    const DTR_MASK: u32 = 0b11 << 4;
    const F_DSR_SENSITIVITY: u32 = 1 << 6;
    const F_OUT_X: u32 = 1 << 8;
    const F_IN_X: u32 = 1 << 9;
    const F_ERROR_CHAR: u32 = 1 << 10;
    const F_NULL: u32 = 1 << 11;
    const RTS_MASK: u32 = 0b11 << 12;
    const F_ABORT_ON_ERROR: u32 = 1 << 14;
    const DTR_CONTROL_ENABLE: u32 = 1 << 4;
    const DTR_CONTROL_DISABLE: u32 = 0;
    const RTS_CONTROL_ENABLE: u32 = 1 << 12;
    const RTS_CONTROL_DISABLE: u32 = 0;
    const RTS_CONTROL_HANDSHAKE: u32 = 0b10 << 12;

    dcb.BaudRate = config.baudrate;
    dcb.ByteSize = match config.bytesize {
        5..=8 => config.bytesize,
        _ => 8,
    };
    match config.parity.as_str() {
        "Even" => {
            dcb.Parity = EVENPARITY;
            dcb._bitfield |= F_PARITY;
        }
        "Odd" => {
            dcb.Parity = ODDPARITY;
            dcb._bitfield |= F_PARITY;
        }
        "Mark" => {
            dcb.Parity = MARKPARITY;
            dcb._bitfield |= F_PARITY;
        }
        "Space" => {
            dcb.Parity = SPACEPARITY;
            dcb._bitfield |= F_PARITY;
        }
        _ => {
            dcb.Parity = NOPARITY;
            dcb._bitfield &= !F_PARITY;
        }
    }
    dcb.StopBits = match config.stopbits.as_str() {
        "1.5" => ONE5STOPBITS,
        "2" => TWOSTOPBITS,
        _ => ONESTOPBIT,
    };
    dcb._bitfield &= !(F_OUTX_CTS_FLOW | F_OUTX_DSR_FLOW | DTR_MASK | F_DSR_SENSITIVITY | F_OUT_X | F_IN_X | F_ERROR_CHAR | F_NULL | RTS_MASK | F_ABORT_ON_ERROR);
    dcb._bitfield |= F_BINARY;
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
    dcb.ErrorChar = 0;
    dcb.EofChar = 26;
}

#[cfg(windows)]
fn open_windows_port(config: &SerialConfig, write_timeout_ms: u32) -> Result<PortHalves, String> {
    use windows_sys::Win32::Devices::Communication::{
        COMMTIMEOUTS, COMSTAT, ClearCommError, DCB, GetCommState, SetCommState, SetCommTimeouts, SetupComm,
    };
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_OVERLAPPED, OPEN_EXISTING};

    validate_port_name(&config.port)?;
    if config.baudrate == 0 {
        return Err("Baud rate must be greater than 0.".into());
    }

    let mut path_utf16: Vec<u16> = Vec::with_capacity(4 + config.port.len() + 1);
    if !config.port.starts_with('\\') {
        path_utf16.extend(r"\\.\".encode_utf16());
    }
    path_utf16.extend(config.port.encode_utf16());
    path_utf16.push(0);

    let total_start = Instant::now();
    let mut timing = OpenTiming::default();

    let t = Instant::now();
    // SAFETY: `path_utf16` is NUL-terminated UTF-16; returned handle is immediately wrapped in `WinPortHandle`.
    let raw_handle = unsafe {
        CreateFileW(
            path_utf16.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            0,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OVERLAPPED,
            0,
        )
    };
    timing.create_file_ms = t.elapsed().as_millis() as u64;
    if raw_handle == INVALID_HANDLE_VALUE {
        let err = io::Error::last_os_error();
        let code = err.raw_os_error().map(|c| c as u32);
        return if matches!(code, Some(ERROR_FILE_NOT_FOUND | ERROR_ACCESS_DENIED)) {
            Err(format!(
                "could not open port '{}': the device is not connected or is in use by another program",
                config.port
            ))
        } else {
            Err(format!("could not open port '{}': {err}", config.port))
        };
    }
    let port = Arc::new(WinPortHandle(raw_handle));

    let os_err = |what: &str| format!("could not {what}: {}", io::Error::last_os_error());

    let t = Instant::now();
    // Best-effort: some virtual COM drivers reject custom queue sizes.
    unsafe {
        SetupComm(port.handle(), 65_536, 16_384);
    }
    timing.setup_comm_ms = t.elapsed().as_millis() as u64;

    let t = Instant::now();
    let mut dcb: DCB = unsafe { std::mem::zeroed() };
    dcb.DCBlength = std::mem::size_of::<DCB>() as u32;
    if unsafe { GetCommState(port.handle(), &mut dcb) } == 0 {
        return Err(os_err("read port state"));
    }
    timing.get_comm_state_ms = t.elapsed().as_millis() as u64;

    configure_dcb(&mut dcb, config);

    let t = Instant::now();
    if unsafe { SetCommState(port.handle(), &dcb) } == 0 {
        return Err(os_err("configure port"));
    }
    timing.set_comm_state_ms = t.elapsed().as_millis() as u64;

    let t = Instant::now();
    let timeouts = COMMTIMEOUTS {
        ReadIntervalTimeout: u32::MAX,
        ReadTotalTimeoutMultiplier: u32::MAX,
        ReadTotalTimeoutConstant: READ_TIMEOUT.as_millis() as u32,
        WriteTotalTimeoutMultiplier: 0,
        WriteTotalTimeoutConstant: write_timeout_ms,
    };
    if unsafe { SetCommTimeouts(port.handle(), &timeouts) } == 0 {
        return Err(os_err("configure port timeouts"));
    }
    timing.set_timeouts_ms = t.elapsed().as_millis() as u64;

    let t = Instant::now();
    unsafe {
        let mut errors: u32 = 0;
        let mut comstat: COMSTAT = std::mem::zeroed();
        ClearCommError(port.handle(), &mut errors, &mut comstat);
    }
    timing.clear_error_ms = t.elapsed().as_millis() as u64;
    timing.total_ms = total_start.elapsed().as_millis() as u64;
    record_slow_open(config, &timing);

    let read_event = WinEvent::new_manual_reset().map_err(|e| format!("could not initialize port reader: {e}"))?;
    let write_event = WinEvent::new_manual_reset().map_err(|e| format!("could not initialize port writer: {e}"))?;

    Ok(PortHalves {
        reader: Box::new(WinOverlappedReader { port: port.clone(), event: read_event }),
        writer: Box::new(WinOverlappedWriter { port, event: write_event }),
    })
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
        let halves = self.opener.open(config)?;
        self.attach(config, halves)
    }

    /// Start reading on already-opened `PortHalves` (closing any previous connection first).
    pub fn attach(&self, config: &SerialConfig, halves: PortHalves) -> Result<(), String> {
        self.disconnect();
        let PortHalves { mut reader, writer } = halves;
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

    #[test]
    fn open_timing_slow_summary_reports_slowest_phase() {
        let fast = OpenTiming { create_file_ms: 120, total_ms: 150, ..OpenTiming::default() };
        assert_eq!(fast.slow_summary(), None);

        let slow = OpenTiming {
            create_file_ms: 29_800,
            set_comm_state_ms: 200,
            total_ms: 30_000,
            ..OpenTiming::default()
        };
        let msg = slow.slow_summary().expect("slow summary");
        assert!(msg.contains("30.0s"), "{msg}");
        assert!(msg.contains("CreateFileW 29.8s"), "{msg}");
    }

    #[test]
    fn open_cancel_token_transitions() {
        let tok = OpenCancelToken::new();
        assert!(!tok.is_cancelled());
        let val = tok.run_cancellable(|| 42);
        assert_eq!(val, 42);
        assert!(!tok.is_cancelled());
        tok.cancel();
        assert!(tok.is_cancelled());
        tok.reset();
        assert!(!tok.is_cancelled());
    }

    #[cfg(windows)]
    #[test]
    fn configure_dcb_sets_single_pass_framing_flow_and_modem_lines() {
        use windows_sys::Win32::Devices::Communication::{
            DCB, EVENPARITY, MARKPARITY, NOPARITY, ONE5STOPBITS, ONESTOPBIT, SPACEPARITY, TWOSTOPBITS,
        };

        let mut dcb: DCB = unsafe { std::mem::zeroed() };
        let cfg = SerialConfig::default();
        configure_dcb(&mut dcb, &cfg);
        assert_eq!(dcb.BaudRate, 115_200);
        assert_eq!(dcb.ByteSize, 8);
        assert_eq!(dcb.Parity, NOPARITY);
        assert_eq!(dcb.StopBits, ONESTOPBIT);
        // fBinary (bit 0) + DTR_ENABLE (bit 4) + RTS_ENABLE (bit 12), no parity/flow flags.
        assert_eq!(dcb._bitfield & (1 << 0), 1);
        assert_eq!(dcb._bitfield & (1 << 1), 0);
        assert_eq!((dcb._bitfield >> 4) & 0b11, 1);
        assert_eq!((dcb._bitfield >> 12) & 0b11, 1);

        let custom = SerialConfig {
            port: "COM3".into(),
            baudrate: 921_600,
            bytesize: 7,
            parity: "Mark".into(),
            stopbits: "1.5".into(),
            rtscts: true,
            xonxoff: true,
            dtr: false,
            rts: false,
        };
        configure_dcb(&mut dcb, &custom);
        assert_eq!(dcb.BaudRate, 921_600);
        assert_eq!(dcb.ByteSize, 7);
        assert_eq!(dcb.Parity, MARKPARITY);
        assert_eq!(dcb.StopBits, ONE5STOPBITS);
        assert_ne!(dcb._bitfield & (1 << 1), 0, "fParity");
        assert_ne!(dcb._bitfield & (1 << 2), 0, "fOutxCtsFlow");
        assert_eq!((dcb._bitfield >> 4) & 0b11, 0, "DTR disabled");
        assert_eq!((dcb._bitfield >> 12) & 0b11, 0b10, "RTS handshake");
        assert_ne!(dcb._bitfield & (1 << 8), 0, "fOutX");
        assert_ne!(dcb._bitfield & (1 << 9), 0, "fInX");

        for (par_str, par_val) in [("Even", EVENPARITY), ("Space", SPACEPARITY)] {
            configure_dcb(&mut dcb, &SerialConfig { parity: par_str.into(), stopbits: "2".into(), ..SerialConfig::default() });
            assert_eq!(dcb.Parity, par_val);
            assert_eq!(dcb.StopBits, TWOSTOPBITS);
        }
    }
}
