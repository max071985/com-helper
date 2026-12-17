//! COM Board Diff desktop shell: a thin Tauri 2 layer over `comboard-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod state;

use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use tauri::Manager;

/// Append a crash report to `%APPDATA%\COMBoardDiff\crash.log`. Release builds abort on panic and
/// have no console, so without this a panic on any thread closes the window with no trace.
fn install_crash_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        let thread = thread::current();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "<non-string panic payload>".into());
        let location = info.location().map_or_else(|| "<unknown>".into(), |l| format!("{}:{}:{}", l.file(), l.line(), l.column()));
        let report = format!(
            "---- panic ----\nversion: {}\ntime (unix s): {}\nthread: {}\nmessage: {message}\nlocation: {location}\nbacktrace:\n{}\n\n",
            env!("CARGO_PKG_VERSION"),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()),
            thread.name().unwrap_or("<unnamed>"),
            std::backtrace::Backtrace::force_capture(),
        );
        let path = comboard_core::workflow::store::app_data_file("crash.log");
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = f.write_all(report.as_bytes());
            let _ = f.sync_all();
        }
        default_hook(info);
    }));
}

fn main() {
    install_crash_hook();
    let result = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .setup(|app| {
            let state = state::AppState::new(std::env::var("COMBOARD_DEMO").is_ok_and(|v| v == "1"));
            app.manage(state);
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(concat!("COM Board Diff v", env!("CARGO_PKG_VERSION")));
            }
            // A self-update keeps the previous version as `<exe>.bak` until the new one has started.
            if let Ok(exe) = std::env::current_exe() {
                let _ = comboard_core::updater::remove_update_backup(&exe);
            }
            let handle = app.handle().clone();
            thread::Builder::new().name("session-poll".into()).spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(40));
                    let state = handle.state::<state::AppState>();
                    if state.shutdown.load(Ordering::Relaxed) {
                        break;
                    }
                    state.poll_and_emit(&handle);
                }
            })?;
            Ok(())
        })
        .invoke_handler(commands::handler())
        .build(tauri::generate_context!());
    match result {
        Ok(app) => {
            app.run(|handle, event| {
                if let tauri::RunEvent::Exit = event {
                    handle.state::<state::AppState>().begin_shutdown();
                }
            });
        }
        Err(e) => {
            eprintln!("COM Board Diff failed to start: {e}");
            std::process::exit(1);
        }
    }
}
