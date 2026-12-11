//! COM Board Diff desktop shell: a thin Tauri 2 layer over `comboard-core`.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod state;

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
            let handle = app.handle().clone();
            thread::Builder::new().name("session-poll".into()).spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(40));
                    let state = handle.state::<state::AppState>();
                    state.poll_and_emit(&handle);
                }
            })?;
            Ok(())
        })
        .invoke_handler(commands::handler())
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("COM Board Diff failed to start: {e}");
        std::process::exit(1);
    }
}
