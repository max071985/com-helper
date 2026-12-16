//! COM Board Diff desktop shell: a thin Tauri 2 layer over `comboard-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod state;

use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;

use tauri::Manager;

fn main() {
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
