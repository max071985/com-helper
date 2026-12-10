"""Thread-safe serial port discovery and reader wrapper built on pyserial."""

from __future__ import annotations

import codecs
from dataclasses import dataclass
import queue
import threading
from typing import Callable

import serial
import serial.tools.list_ports


COMMON_BAUDRATES: list[int] = [
    9600,
    19200,
    38400,
    57600,
    115200,
    230400,
    460800,
    921600,
]

PARITY_MAP: dict[str, str] = {
    "None": serial.PARITY_NONE,
    "Even": serial.PARITY_EVEN,
    "Odd": serial.PARITY_ODD,
    "Mark": serial.PARITY_MARK,
    "Space": serial.PARITY_SPACE,
}

STOPBITS_MAP: dict[str, float] = {
    "1": serial.STOPBITS_ONE,
    "1.5": serial.STOPBITS_ONE_POINT_FIVE,
    "2": serial.STOPBITS_TWO,
}

LINE_ENDING_MAP: dict[str, str] = {
    "CRLF (\\r\\n)": "\r\n",
    "LF (\\n)": "\n",
    "CR (\\r)": "\r",
    "None": "",
}


@dataclass(frozen=True)
class SerialConfig:
    """Serial connection parameters."""

    port: str
    baudrate: int = 115200
    bytesize: int = 8
    parity: str = serial.PARITY_NONE
    stopbits: float = serial.STOPBITS_ONE
    rtscts: bool = False
    xonxoff: bool = False
    timeout: float = 0.1


def list_serial_ports() -> list[tuple[str, str]]:
    """Return sorted (device, display_label) tuples for available COM ports."""
    ports = sorted(serial.tools.list_ports.comports(), key=lambda p: p.device)
    result: list[tuple[str, str]] = []
    for port in ports:
        desc = (port.description or "").strip()
        if not desc or desc == port.device:
            label = port.device
        elif f"({port.device})" in desc or desc.startswith(port.device):
            label = desc
        else:
            label = f"{port.device} — {desc}"
        result.append((port.device, label))
    return result


class SerialManager:
    """Manages a background serial reader thread and emits UI-safe events."""

    def __init__(self, serial_factory: Callable[..., object] = serial.Serial) -> None:
        self._serial_factory = serial_factory
        self._serial = None
        self._config: SerialConfig | None = None
        self._thread: threading.Thread | None = None
        self._stop_event = threading.Event()
        self._lock = threading.Lock()
        self._write_lock = threading.Lock()
        self._events: queue.Queue[tuple[str, str]] = queue.Queue()

    @property
    def is_connected(self) -> bool:
        """Return True if the serial port is currently open."""
        with self._lock:
            return self._serial is not None and bool(getattr(self._serial, "is_open", True))

    @property
    def current_config(self) -> SerialConfig | None:
        """Return the active SerialConfig, or None when disconnected."""
        with self._lock:
            return self._config

    def connect(self, config: SerialConfig) -> None:
        """Open the serial port and start the background reader thread."""
        self.disconnect()

        ser = self._serial_factory(
            port=config.port,
            baudrate=config.baudrate,
            bytesize=config.bytesize,
            parity=config.parity,
            stopbits=config.stopbits,
            rtscts=config.rtscts,
            xonxoff=config.xonxoff,
            timeout=config.timeout,
        )

        with self._lock:
            self._serial = ser
            self._config = config
            self._stop_event.clear()
            self._thread = threading.Thread(
                target=self._reader_loop,
                args=(ser,),
                name=f"SerialReader-{config.port}",
                daemon=True,
            )
            self._thread.start()

    def disconnect(self) -> None:
        """Stop the reader thread and close the serial port cleanly."""
        self._stop_event.set()
        with self._lock:
            ser = self._serial
            thread = self._thread
            self._serial = None
            self._config = None
            self._thread = None

        if ser is not None:
            try:
                ser.close()
            except Exception:
                pass

        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=0.5)

    def write(self, data: bytes) -> int:
        """Write raw bytes to the connected serial port in a thread-safe manner."""
        with self._lock:
            ser = self._serial
            is_open = ser is not None and bool(getattr(ser, "is_open", True))

        if not is_open or ser is None:
            raise serial.SerialException("Serial port is not connected.")

        with self._write_lock:
            try:
                written = ser.write(data)
                if hasattr(ser, "flush"):
                    ser.flush()
            except (serial.SerialException, OSError) as exc:
                self._close_on_error(ser)
                self._events.put(("disconnected", str(exc)))
                raise
        return int(written) if written is not None else len(data)

    def send_command(
        self,
        command: str,
        line_ending: str = "\r\n",
        encoding: str = "utf-8",
    ) -> int:
        """Encode and write a CLI command with the specified line ending."""
        payload = (command + line_ending).encode(encoding, errors="replace")
        return self.write(payload)

    def drain_events(self) -> list[tuple[str, str]]:
        """Drain all queued (event_type, payload) tuples without blocking."""
        items: list[tuple[str, str]] = []
        while True:
            try:
                items.append(self._events.get_nowait())
            except queue.Empty:
                break
        return items

    def _reader_loop(self, ser: object) -> None:
        """Read bytes from the serial port and enqueue decoded text chunks."""
        decoder = codecs.getincrementaldecoder("utf-8")("replace")
        pending_cr = False

        try:
            while not self._stop_event.is_set():
                waiting = getattr(ser, "in_waiting", 0)
                to_read = waiting if isinstance(waiting, int) and waiting > 0 else 1
                raw = ser.read(to_read)
                if not raw:
                    continue

                text = decoder.decode(raw, final=False)
                if not text:
                    continue

                if pending_cr:
                    if text.startswith("\n"):
                        text = text[1:]
                    pending_cr = False

                if text.endswith("\r"):
                    pending_cr = True
                    text = text[:-1] + "\n"

                text = text.replace("\r\n", "\n").replace("\r", "\n")
                if text:
                    self._events.put(("data", text))
        except (serial.SerialException, OSError) as exc:
            if not self._stop_event.is_set():
                self._close_on_error(ser)
                self._events.put(("disconnected", str(exc)))
        except Exception as exc:
            if not self._stop_event.is_set():
                self._close_on_error(ser)
                self._events.put(("error", str(exc)))
        finally:
            tail = decoder.decode(b"", final=True)
            if tail:
                self._events.put(("data", tail.replace("\r\n", "\n").replace("\r", "\n")))

    def _close_on_error(self, ser: object) -> None:
        """Close and clear serial handle after an unexpected read failure."""
        with self._lock:
            if self._serial is ser:
                self._serial = None
                self._config = None
        try:
            ser.close()
        except Exception:
            pass
