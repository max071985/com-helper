//! Managed application state shared by the commands and the polling thread.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use comboard_core::demo::DemoPorts;
use comboard_core::serial::{OpenCancelToken, SystemPorts};
use comboard_core::session::{Session, SessionEvent};
use comboard_core::updater::{SettingsStore, UpdateCheckResult};
use comboard_core::workflow::DryRunSession;
use comboard_core::workflow::store::WorkflowStore;
use tauri::{AppHandle, Emitter};

/// Everything the commands share.
pub struct AppState {
    session: Mutex<Session>,
    /// The board-less dry run in progress or last finished.
    pub dry_run: Mutex<Option<DryRunSession>>,
    /// Set by `cancel_download`, polled by the downloader.
    pub cancel: AtomicBool,
    /// True while a release download or install is active.
    pub update_busy: AtomicBool,
    /// True while auto-baud detection is probing a port.
    pub auto_baud_busy: AtomicBool,
    /// Set by `cancel_auto_baud`, polled by the detector.
    pub auto_baud_cancel: AtomicBool,
    /// True while opening a serial port in `connect`.
    pub connect_busy: AtomicBool,
    /// Set by `cancel_connect`, interrupts a blocked Windows port open.
    pub connect_cancel: OpenCancelToken,
    /// Set during app exit so background threads stop cleanly.
    pub shutdown: AtomicBool,
    /// The last result of `check_updates`: the only source of assets `download_release` and
    /// `install_release` will fetch (the webview supplies identifiers, never URLs).
    pub last_check: Mutex<Option<UpdateCheckResult>>,
    /// Held across `save_update_settings`' compare, confirm and save, so two overlapping saves
    /// (e.g. the slug field's change event and Check Now) never both prompt.
    pub update_settings_lock: Mutex<()>,
    /// `settings.json` (update and UI preferences).
    pub settings: SettingsStore,
    /// `workflows.json`.
    pub store: WorkflowStore,
    /// Whether the simulated `DEMO` board is offered.
    pub demo: bool,
    clock: Instant,
}

impl AppState {
    /// State for the default `%APPDATA%\COMBoardDiff` files.
    pub fn new(demo: bool) -> Self {
        let store = WorkflowStore::default();
        let opener: Box<dyn comboard_core::serial::PortOpener> = if demo { Box::new(DemoPorts) } else { Box::new(SystemPorts) };
        Self {
            session: Mutex::new(Session::new(opener, store.clone(), demo)),
            dry_run: Mutex::new(None),
            cancel: AtomicBool::new(false),
            update_busy: AtomicBool::new(false),
            auto_baud_busy: AtomicBool::new(false),
            auto_baud_cancel: AtomicBool::new(false),
            connect_busy: AtomicBool::new(false),
            connect_cancel: OpenCancelToken::new(),
            shutdown: AtomicBool::new(false),
            last_check: Mutex::new(None),
            update_settings_lock: Mutex::new(()),
            settings: SettingsStore::default(),
            store,
            demo,
            clock: Instant::now(),
        }
    }

    /// Monotonic seconds since start.
    pub fn now(&self) -> f64 {
        self.clock.elapsed().as_secs_f64()
    }

    /// The session, tolerating a poisoned lock (a panicked command must not brick the app).
    pub fn session(&self) -> MutexGuard<'_, Session> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `f` on the session, then forward the events it produced to the UI.
    ///
    /// Never call this (or `poll_and_emit`) on the main thread. An emit made on the main thread is
    /// evaluated in the webview at once, while emits from other threads wait in the event loop's queue,
    /// so a main-thread emit could overtake older queued events (e.g. a stale "running" state landing
    /// after "run complete"). Emitting only from other threads, under the session lock, makes delivery
    /// order equal generation order. (This relies on tauri's `tracing` feature being off: with it, an
    /// emit from another thread waits for the main thread, which could deadlock under the lock.)
    pub fn with_session<T>(&self, app: &AppHandle, f: impl FnOnce(&mut Session, f64) -> T) -> T {
        // The guard stays alive across the emit so events are queued in generation order.
        let mut s = self.session();
        let out = f(&mut s, self.now());
        emit_all(app, s.take_events());
        out
    }

    /// One 40 ms tick: serial data, runner timers, and event delivery.
    pub fn poll_and_emit(&self, app: &AppHandle) {
        let mut s = self.session();
        let events = s.poll(self.now());
        emit_all(app, events);
    }

    /// Build a fresh `PortOpener` matching this app's demo mode.
    pub fn port_opener(&self) -> Box<dyn comboard_core::serial::PortOpener> {
        if self.demo { Box::new(DemoPorts) } else { Box::new(SystemPorts) }
    }

    /// Stop background work and disconnect any open serial port before the app exits.
    pub fn begin_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.cancel.store(true, Ordering::SeqCst);
        self.auto_baud_cancel.store(true, Ordering::SeqCst);
        self.connect_cancel.cancel();
        self.session().disconnect(self.now());
    }
}

fn emit_all(app: &AppHandle, events: Vec<SessionEvent>) {
    for event in events {
        let _ = app.emit(event.name(), event.payload());
    }
}
