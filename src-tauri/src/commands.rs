//! Tauri commands: one per entry of `ui/src/lib/api.ts`. Errors are plain strings.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use comboard_core::autobaud::{AUTO_BAUD_CANDIDATES, AutoBaudOutcome, ProbeTiming, detect_baudrate};
use comboard_core::conditions;
use comboard_core::demo::demo_port_info;
use comboard_core::diff::{DiffOptions, GOOD_LABEL, TEST_LABEL, compute_side_by_side_diff, format_normalized_diff};
use comboard_core::dto::{DiffView, DryRunState, ScriptErrorInfo, StepsDescription, TestResultView};
use comboard_core::serial::{PortInfo, SerialConfig, list_serial_ports, take_last_slow_open_note, validate_port_name};
use comboard_core::session::{SessionSnapshot, Slot, StatusTone};
use comboard_core::updater::{
    APP_EXE_NAME, APP_VERSION, DEFAULT_REPO_SLUG, HostSet, MAX_DOWNLOAD_BYTES, ReleaseAsset, UpdateCheckResult, UpdateSettings,
    UreqTransport, can_write_directory, check_for_updates, check_installable_asset_name, compare_versions, download_release_asset,
    extract_exe_from_zip, launch_windows_self_update, safe_staging_subdir, validate_https_url, validate_release_download_url,
    validate_repo_slug,
};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::{
    DEFAULT_WAIT_MS, DryRunSession, RunMode, Workflow, WorkflowStep, carry_over_baselines, format_script_text, new_id, parse_script_text,
    script_matches_steps,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_opener::OpenerExt;

type Res<T> = Result<T, String>;

const GUIDE_HTML: &str = include_str!("../../docs/scripting-guide.html");

/// The `invoke_handler` with every command registered.
pub fn handler() -> impl Fn(tauri::ipc::Invoke) -> bool + Send + Sync + 'static {
    tauri::generate_handler![
        get_snapshot,
        read_clipboard,
        write_clipboard,
        list_ports,
        connect,
        cancel_connect,
        auto_detect_baud,
        cancel_auto_baud,
        disconnect,
        configure_session,
        toggle_capture,
        send_command,
        set_log,
        diff,
        diff_report,
        run_workflow,
        stop_run,
        reevaluate,
        step_diff,
        report_text,
        save_recorded,
        parse_script,
        format_script,
        describe_steps,
        script_matches,
        carry_over,
        parse_step_line,
        explain_condition,
        dry_run_start,
        dry_run_reply,
        dry_run_stop,
        list_workflows,
        save_workflow,
        delete_workflow,
        import_workflow,
        export_workflow,
        new_workflow_id,
        open_text_file,
        save_text_file,
        open_guide,
        get_ui_settings,
        save_ui_settings,
        get_update_settings,
        save_update_settings,
        check_updates,
        download_release,
        install_release,
        auto_install_latest,
        cancel_download,
        is_packaged,
        open_url,
    ]
}

use crate::state::AppState;

// ---------------------------------------------------------------- session
// Every command that takes the session lock runs on a blocking thread (`on_state`), never on the
// main thread. That keeps the window responsive while a serial write stalls or a diff runs, and it
// makes every session event go through the event loop's FIFO queue, so the UI receives events in the
// order they were generated (see `AppState::with_session`).

/// Run `f` with the app state on a blocking thread.
async fn on_state<T: Send + 'static>(app: AppHandle, f: impl FnOnce(&AppHandle, &AppState) -> Res<T> + Send + 'static) -> Res<T> {
    blocking(move || f(&app, &app.state::<AppState>())).await
}

/// Both logs, copied under the session lock so a diff never holds it.
fn logs_copy(state: &AppState) -> (String, String) {
    let logs = state.session().snapshot().logs;
    (logs.good, logs.test)
}

#[tauri::command]
async fn get_snapshot(app: AppHandle) -> Res<SessionSnapshot> {
    on_state(app, |_, state| Ok(state.session().snapshot())).await
}

#[tauri::command]
async fn list_ports(app: AppHandle) -> Res<Vec<PortInfo>> {
    blocking(move || {
        let mut ports = list_serial_ports();
        if app.state::<AppState>().demo {
            ports.insert(0, demo_port_info());
        }
        Ok(ports)
    })
    .await
}

#[tauri::command]
async fn connect(app: AppHandle, config: SerialConfig) -> Res<()> {
    blocking(move || {
        let state = app.state::<AppState>();
        if state.auto_baud_busy.load(Ordering::SeqCst) {
            return Err("Baud rate detection is in progress.".into());
        }
        let _guard = BusyGuard::acquire(&state.connect_busy, "Connection is already in progress.")?;
        state.connect_cancel.reset();

        validate_port_name(&config.port)?;
        if config.baudrate == 0 {
            return Err("Baud rate must be greater than 0.".into());
        }

        let opener = state.with_session(&app, |s, now| {
            s.prepare_connect(&config, now);
            state.port_opener()
        });

        let open_res = state.connect_cancel.run_cancellable(|| opener.open(&config));

        if state.connect_cancel.is_cancelled() || state.shutdown.load(Ordering::SeqCst) {
            drop(open_res);
            state.with_session(&app, |s, _| {
                s.set_status_message("Connection cancelled", StatusTone::Idle);
            });
            return Err("Connection cancelled.".into());
        }

        let halves = match open_res {
            Ok(h) => h,
            Err(e) => {
                state.with_session(&app, |s, _| {
                    s.set_status_message(format!("Connection failed: {e}"), StatusTone::Error);
                });
                return Err(e);
            }
        };

        let slow_note = take_last_slow_open_note();
        state.with_session(&app, |s, _| {
            if let Err(e) = s.finish_connect(&config, halves, slow_note.as_deref()) {
                s.set_status_message(format!("Connection failed: {e}"), StatusTone::Error);
                return Err(e);
            }
            Ok(())
        })
    })
    .await
}

#[tauri::command]
fn cancel_connect(state: State<'_, AppState>) {
    state.connect_cancel.cancel();
}

#[tauri::command]
async fn auto_detect_baud(app: AppHandle, config: SerialConfig) -> Res<AutoBaudOutcome> {
    blocking(move || {
        let state = app.state::<AppState>();
        if state.connect_busy.load(Ordering::SeqCst) {
            return Err("Connection is in progress.".into());
        }
        let _guard = BusyGuard::acquire(&state.auto_baud_busy, "Baud rate detection is already in progress.")?;
        state.auto_baud_cancel.store(false, Ordering::SeqCst);

        let (line_ending, opener) = state.with_session(&app, |s, _| -> Res<(String, Box<dyn comboard_core::serial::PortOpener>)> {
            if s.is_connected() {
                return Err("Disconnect before auto-detecting the baud rate.".into());
            }
            s.set_status_message(format!("Auto-detecting baud rate on {}…", config.port), StatusTone::Busy);
            Ok((s.line_ending().to_string(), state.port_opener()))
        })?;

        let port_name = config.port.clone();
        let res = detect_baudrate(
            &*opener,
            &config,
            &line_ending,
            &AUTO_BAUD_CANDIDATES,
            ProbeTiming::default(),
            &state.auto_baud_cancel,
            |p| {
                state.with_session(&app, |s, _| {
                    s.set_status_message(
                        format!("Auto-detecting baud on {port_name} — trying {} ({}/{})…", p.baudrate, p.index, p.total),
                        StatusTone::Busy,
                    );
                });
            },
        );

        match res {
            Ok(AutoBaudOutcome::Found { baudrate, tried }) => {
                if state.auto_baud_cancel.load(Ordering::SeqCst) {
                    state.with_session(&app, |s, _| s.set_status_message("Baud rate detection cancelled", StatusTone::Idle));
                    return Ok(AutoBaudOutcome::Cancelled { tried });
                }
                let winning = SerialConfig { baudrate, ..config };
                state.with_session(&app, |s, now| -> Res<()> {
                    if let Err(e) = s.connect(&winning, now) {
                        // Do not leave the last "trying N…" progress message showing as busy.
                        s.set_status_message(format!("Connection failed: {e}"), StatusTone::Error);
                        return Err(e);
                    }
                    s.set_status_message(
                        format!("Auto-detected {baudrate} baud — connected to {} @ {baudrate}", winning.port),
                        StatusTone::Ok,
                    );
                    Ok(())
                })?;
                Ok(AutoBaudOutcome::Found { baudrate, tried })
            }
            Ok(AutoBaudOutcome::NotFound { tried }) => {
                state.with_session(&app, |s, _| {
                    s.set_status_message(format!("No fit baud rate found on {}", config.port), StatusTone::Warn);
                });
                Ok(AutoBaudOutcome::NotFound { tried })
            }
            Ok(AutoBaudOutcome::Cancelled { tried }) => {
                state.with_session(&app, |s, _| s.set_status_message("Baud rate detection cancelled", StatusTone::Idle));
                Ok(AutoBaudOutcome::Cancelled { tried })
            }
            Err(e) => {
                state.with_session(&app, |s, _| s.set_status_message(format!("Connection failed: {e}"), StatusTone::Error));
                Err(e)
            }
        }
    })
    .await
}

#[tauri::command]
fn cancel_auto_baud(state: State<'_, AppState>) {
    state.auto_baud_cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
async fn disconnect(app: AppHandle) -> Res<()> {
    on_state(app, |app, state| {
        state.with_session(app, |s, now| s.disconnect(now));
        Ok(())
    })
    .await
}

#[tauri::command]
async fn configure_session(app: AppHandle, line_ending: String, local_echo: bool) -> Res<()> {
    on_state(app, move |_, state| {
        state.session().configure_session(&line_ending, local_echo);
        Ok(())
    })
    .await
}

#[tauri::command]
async fn toggle_capture(app: AppHandle, slot: Slot) -> Res<()> {
    on_state(app, move |app, state| state.with_session(app, |s, _| s.toggle_capture(slot))).await
}

#[tauri::command]
async fn send_command(app: AppHandle, slot: Slot, command: String) -> Res<()> {
    on_state(app, move |app, state| state.with_session(app, |s, now| s.send_command(slot, &command, now))).await
}

#[tauri::command]
async fn set_log(app: AppHandle, slot: Slot, text: String) -> Res<()> {
    on_state(app, move |app, state| state.with_session(app, |s, _| s.set_log(slot, &text))).await
}

#[tauri::command]
async fn diff(app: AppHandle, options: DiffOptions) -> Res<DiffView> {
    on_state(app, move |_, state| {
        let (good, test) = logs_copy(state);
        Ok(DiffView::from_result(&compute_side_by_side_diff(&good, &test, &options)))
    })
    .await
}

#[tauri::command]
async fn diff_report(app: AppHandle, options: DiffOptions) -> Res<String> {
    on_state(app, move |_, state| {
        let (good, test) = logs_copy(state);
        Ok(diff_report_text(&good, &test, &options))
    })
    .await
}

/// The exported report pairs lines on the same normalised keys as the verdict and the side-by-side
/// view, so it honours the user's diff options.
fn diff_report_text(good: &str, test: &str, options: &DiffOptions) -> String {
    format_normalized_diff(good, test, options, GOOD_LABEL, TEST_LABEL)
}

#[tauri::command]
async fn run_workflow(app: AppHandle, workflow: Workflow, mode: RunMode, options: DiffOptions) -> Res<()> {
    on_state(app, move |app, state| state.with_session(app, |s, now| s.run_workflow(workflow, mode, options, now))).await
}

#[tauri::command]
async fn stop_run(app: AppHandle) -> Res<()> {
    on_state(app, |app, state| {
        state.with_session(app, |s, now| s.stop_run(now));
        Ok(())
    })
    .await
}

#[tauri::command]
async fn reevaluate(app: AppHandle, options: DiffOptions) -> Res<Option<TestResultView>> {
    on_state(app, move |_, state| {
        // Snapshot under the session lock, diff without it (a long log must not stall the poll
        // thread), then apply under it again. A stale outcome (a run started or finished, or a
        // later re-evaluation won) is dropped and reported as None, which the UI ignores.
        let Some(job) = state.session().reevaluate_snapshot() else { return Ok(None) };
        let outcome = job.with_options(options).compute();
        let view = outcome.view.clone();
        Ok(state.session().apply_reevaluation(outcome).then_some(view))
    })
    .await
}

#[tauri::command]
async fn step_diff(app: AppHandle, step_index: usize, options: DiffOptions) -> Res<Option<DiffView>> {
    on_state(app, move |_, state| {
        // Copy the step's texts under the lock; diff them after releasing it.
        let step = state.session().snapshot().last_result.and_then(|r| r.steps.into_iter().nth(step_index));
        Ok(step.map(|st| DiffView::from_result(&compute_side_by_side_diff(&st.expected_output, &st.actual_output, &options))))
    })
    .await
}

#[tauri::command]
async fn report_text(app: AppHandle) -> Res<Option<String>> {
    on_state(app, |_, state| Ok(state.session().report_text())).await
}

#[tauri::command]
async fn save_recorded(app: AppHandle, name: String) -> Res<Workflow> {
    on_state(app, move |_, state| state.session().save_recorded(&name)).await
}

// ---------------------------------------------------------------- script helpers

#[tauri::command]
fn parse_script(text: String, default_wait: i64) -> Value {
    match parse_script_text(&text, default_wait, false) {
        Ok(steps) => {
            let mut d = StepsDescription::describe(&steps);
            if d.compile_error.is_some() {
                // The validating parse knows the script line ("Line 7: @if is never closed ...").
                if let Err(e) = parse_script_text(&text, default_wait, true) {
                    d.compile_error = Some(ScriptErrorInfo { message: e.message, line: e.line, step_index: e.step_index });
                }
            }
            json!({"ok": true, "steps": steps, "views": d.views, "summary": d.summary, "compile_error": d.compile_error})
        }
        Err(e) => json!({"ok": false, "error": ScriptErrorInfo::new(&e, &[])}),
    }
}

#[tauri::command]
fn format_script(steps: Vec<WorkflowStep>, default_wait: i64) -> String {
    format_script_text(&steps, default_wait)
}

#[tauri::command]
fn describe_steps(steps: Vec<WorkflowStep>) -> StepsDescription {
    StepsDescription::describe(&steps)
}

#[tauri::command]
fn script_matches(text: String, steps: Vec<WorkflowStep>) -> bool {
    script_matches_steps(&text, &steps)
}

#[tauri::command]
fn carry_over(old_steps: Vec<WorkflowStep>, new_steps: Vec<WorkflowStep>) -> Vec<WorkflowStep> {
    let mut steps = new_steps;
    carry_over_baselines(&old_steps, &mut steps);
    steps
}

/// One line from the "add step" entry (port of `_parse_step_entry`): a command, or a
/// single `@directive` line.
#[tauri::command]
fn parse_step_line(line: String, default_wait: i64) -> Res<WorkflowStep> {
    let cmd = line.trim_end_matches(['\r', '\n']);
    if cmd.is_empty() {
        return Err("Enter a command or an @directive.".into());
    }
    let wait_ms = default_wait.max(0);
    if cmd.trim_start().starts_with('@') {
        let parsed = parse_script_text(cmd.trim(), DEFAULT_WAIT_MS, false).map_err(|e| {
            format!("{e}\n\nOptions such as @until, @timeout or @expect belong under a command: use Script Editor… to add them.")
        })?;
        let [mut step] = <[WorkflowStep; 1]>::try_from(parsed).map_err(|_| "Enter a single command or @directive line.".to_string())?;
        if step.is_command() {
            step.wait_ms = wait_ms;
        }
        step.has_baseline = if step.is_command() { Some(false) } else { None };
        return Ok(step);
    }
    Ok(WorkflowStep { wait_ms, has_baseline: Some(false), ..WorkflowStep::command(cmd) })
}

#[tauri::command]
fn explain_condition(condition: String, sample: String, timed_out: bool) -> Value {
    match conditions::explain_condition(&condition, &sample, timed_out) {
        Ok((result, lines)) => json!({"ok": true, "result": result, "lines": lines}),
        Err(e) => json!({"ok": false, "error": e.0}),
    }
}

fn dry_state(session: &DryRunSession) -> DryRunState {
    DryRunState::from_session(session)
}

#[tauri::command]
async fn dry_run_start(app: AppHandle, workflow: Workflow) -> Res<DryRunState> {
    on_state(app, move |_, state| {
        let mut dry = DryRunSession::new(workflow);
        dry.start().map_err(|e| e.to_string())?;
        let out = dry_state(&dry);
        *state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dry);
        Ok(out)
    })
    .await
}

#[tauri::command]
async fn dry_run_reply(app: AppHandle, text: String) -> Res<DryRunState> {
    on_state(app, move |_, state| {
        let mut guard = state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dry = guard.as_mut().ok_or("No dry run in progress.")?;
        dry.reply(&text);
        Ok(dry_state(dry))
    })
    .await
}

#[tauri::command]
async fn dry_run_stop(app: AppHandle) -> Res<DryRunState> {
    on_state(app, |_, state| {
        let mut guard = state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let dry = guard.as_mut().ok_or("No dry run in progress.")?;
        dry.stop();
        Ok(dry_state(dry))
    })
    .await
}

// ---------------------------------------------------------------- workflows & files

#[derive(Serialize)]
struct WorkflowList {
    workflows: Vec<Workflow>,
    /// Set once when an unreadable `workflows.json` was backed up and the list reset.
    warning: Option<String>,
}

#[tauri::command]
fn list_workflows(state: State<'_, AppState>) -> Res<WorkflowList> {
    let workflows = state.store.load_all().map_err(|e| format!("Could not read workflows: {e}"))?;
    Ok(WorkflowList { workflows, warning: state.store.take_warning() })
}

#[tauri::command]
fn save_workflow(state: State<'_, AppState>, mut workflow: Workflow) -> Res<Vec<Workflow>> {
    state.store.upsert(&mut workflow).map_err(|e| format!("Could not save workflow: {e}"))
}

#[tauri::command]
fn delete_workflow(state: State<'_, AppState>, id: String) -> Res<Vec<Workflow>> {
    state.store.delete(&id).map_err(|e| format!("Could not delete workflow: {e}"))
}

#[tauri::command]
fn new_workflow_id() -> String {
    new_id()
}

/// Largest file the app will read into memory.
const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// A file type entry of a native dialog (`{name: "Log files", extensions: ["log"]}`).
#[derive(Deserialize)]
struct FileFilter {
    name: String,
    extensions: Vec<String>,
}

#[derive(Serialize)]
struct OpenedFile {
    path: String,
    name: String,
    text: String,
}

/// Show a native open/save dialog and wait for it. Must run off the main thread (see `blocking`).
fn pick_file(app: &AppHandle, title: &str, filters: &[FileFilter], default_name: Option<&str>) -> Res<Option<PathBuf>> {
    let mut dialog = app.dialog().file().set_title(title);
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.set_parent(&window);
    }
    for f in filters {
        let exts: Vec<&str> = f.extensions.iter().map(String::as_str).collect();
        dialog = dialog.add_filter(&f.name, &exts);
    }
    let picked = match default_name {
        Some(name) => dialog.set_file_name(name).blocking_save_file(),
        None => dialog.blocking_pick_file(),
    };
    picked.map(|p| p.into_path().map_err(|e| format!("Could not use the chosen file: {e}"))).transpose()
}

/// Read a text file (lossy UTF-8, BOM stripped), refusing anything over `MAX_READ_BYTES`.
fn read_capped(path: &Path) -> Res<String> {
    let fail = |e: &dyn std::fmt::Display| format!("Could not read {}: {e}", path.display());
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|e| fail(&e))?.take(MAX_READ_BYTES + 1).read_to_end(&mut bytes).map_err(|e| fail(&e))?;
    if bytes.len() as u64 > MAX_READ_BYTES {
        return Err(format!("{} is larger than {} MiB and cannot be opened.", path.display(), MAX_READ_BYTES >> 20));
    }
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.strip_prefix('\u{feff}').unwrap_or(&text).to_string())
}

/// "Open" dialog, then the file's text; `None` when cancelled.
#[tauri::command]
async fn open_text_file(app: AppHandle, title: String, filters: Vec<FileFilter>) -> Res<Option<OpenedFile>> {
    blocking(move || {
        let Some(path) = pick_file(&app, &title, &filters, None)? else { return Ok(None) };
        let text = read_capped(&path)?;
        let name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
        Ok(Some(OpenedFile { path: path.to_string_lossy().into_owned(), name, text }))
    })
    .await
}

/// "Save" dialog, then write `text`; the saved path, or `None` when cancelled.
#[tauri::command]
async fn save_text_file(app: AppHandle, title: String, default_name: String, filters: Vec<FileFilter>, text: String) -> Res<Option<String>> {
    blocking(move || {
        let Some(path) = pick_file(&app, &title, &filters, Some(&default_name))? else { return Ok(None) };
        fs::write(&path, text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

fn json_filters() -> Vec<FileFilter> {
    vec![
        FileFilter { name: "Workflow JSON".into(), extensions: vec!["json".into()] },
        FileFilter { name: "All files".into(), extensions: vec!["*".into()] },
    ]
}

#[tauri::command]
async fn import_workflow(app: AppHandle) -> Res<Option<Workflow>> {
    blocking(move || {
        let Some(path) = pick_file(&app, "Import Workflow", &json_filters(), None)? else { return Ok(None) };
        WorkflowStore::import_workflow(&path).map(Some).map_err(|e| format!("Could not import workflow: {e}"))
    })
    .await
}

#[tauri::command]
async fn export_workflow(app: AppHandle, workflow: Workflow, default_name: String) -> Res<Option<String>> {
    blocking(move || {
        let Some(path) = pick_file(&app, "Export Workflow", &json_filters(), Some(&default_name))? else { return Ok(None) };
        WorkflowStore::export_workflow(&workflow, &path).map_err(|e| format!("Could not export workflow: {e}"))?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

fn guide_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()).map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("COMBoardDiff").join("Scripting Guide.html")
}

#[tauri::command]
fn open_guide(app: AppHandle) -> Res<()> {
    let path = guide_path();
    let current = fs::read_to_string(&path).ok();
    if current.as_deref() != Some(GUIDE_HTML) {
        comboard_core::workflow::store::write_atomic(&path, GUIDE_HTML, "guide_")
            .map_err(|e| format!("Could not prepare the guide: {e}"))?;
    }
    app.opener().open_path(path.to_string_lossy(), None::<&str>).map_err(|e| format!("Could not open the guide: {e}"))
}

const MAX_UI_SETTINGS_BYTES: usize = 256 * 1024;

#[tauri::command]
fn get_ui_settings(state: State<'_, AppState>) -> Value {
    state.settings.load_ui()
}

#[tauri::command]
fn save_ui_settings(state: State<'_, AppState>, ui: Value) -> Res<()> {
    if !ui.is_object() {
        return Err("UI settings must be a JSON object.".into());
    }
    let encoded_len = serde_json::to_string(&ui).map_err(|e| format!("Invalid UI settings: {e}"))?.len();
    if encoded_len > MAX_UI_SETTINGS_BYTES {
        return Err("UI settings are too large.".into());
    }
    state.settings.save_ui(ui).map_err(|e| format!("Could not save settings: {e}"))
}

// ---------------------------------------------------------------- updates

#[tauri::command]
fn get_update_settings(state: State<'_, AppState>) -> UpdateSettings {
    state.settings.load()
}

/// Ask the user in a native (not webview) dialog; `false` if they decline. Must run off the main thread.
fn confirm_native(app: &AppHandle, title: &str, message: String, ok_label: &str) -> bool {
    let mut dialog = app
        .dialog()
        .message(message)
        .title(title)
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom(ok_label.into(), "Cancel".into()));
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.parent(&window);
    }
    dialog.blocking_show()
}

fn is_default_repo(slug: &str) -> bool {
    slug.eq_ignore_ascii_case(DEFAULT_REPO_SLUG)
}

/// Saves the update settings. Switching updates to another repository than the official one is
/// confirmed in a native dialog, so script running in the webview cannot redirect updates on its own.
#[tauri::command]
async fn save_update_settings(app: AppHandle, mut settings: UpdateSettings) -> Res<()> {
    settings.repo_slug = validate_repo_slug(settings.repo_slug.trim()).map_err(|e| e.to_string())?;
    blocking(move || {
        let state = app.state::<AppState>();
        // One save at a time: a second save of the same slug then sees it saved and does not ask again.
        let _serial = state.update_settings_lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = state.settings.load().repo_slug;
        if !settings.repo_slug.eq_ignore_ascii_case(&current) && !is_default_repo(&settings.repo_slug) {
            let message = format!(
                "Check for updates in the repository {} instead of the official {DEFAULT_REPO_SLUG}?\n\n\
                 Install & Restart runs whatever program that repository publishes. Only continue if you trust its owner.",
                settings.repo_slug
            );
            if !confirm_native(&app, "Change Update Repository", message, "Use This Repository") {
                return Err("Repository change cancelled.".into());
            }
        }
        {
            let mut guard = state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard.as_ref().is_some_and(|c| !c.repo_slug.eq_ignore_ascii_case(&settings.repo_slug)) {
                *guard = None;
            }
        }
        state.settings.save(&settings).map_err(|e| format!("Could not save settings: {e}"))
    })
    .await
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("Background task failed: {e}"))?
}

#[tauri::command]
async fn check_updates(state: State<'_, AppState>) -> Res<UpdateCheckResult> {
    let settings = state.settings.load();
    let result = blocking(move || {
        check_for_updates(&UreqTransport, APP_VERSION, &settings.repo_slug, settings.include_prereleases).map_err(|e| e.to_string())
    })
    .await?;
    *state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(result.clone());
    Ok(result)
}

/// The asset `tag_name`/`asset_name` of the last `check_updates` result, validated: a download URL inside the
/// checked repository and a plain `.exe`/`.zip` file name. Nothing the webview sends is trusted beyond the identifiers.
/// Also returns the checked repository's slug and the release's version (its tag when it has none).
fn cached_asset(state: &AppState, tag_name: &str, asset_name: &str) -> Res<(ReleaseAsset, String, String)> {
    const NEED_CHECK: &str = "Check for updates first.";
    let guard = state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let check = guard.as_ref().ok_or(NEED_CHECK)?;
    let release = check.available_releases.iter().find(|r| r.tag_name == tag_name).ok_or(NEED_CHECK)?;
    let mut asset = release.assets.iter().find(|a| a.name == asset_name).cloned().ok_or(NEED_CHECK)?;
    let version = if release.version.is_empty() { release.tag_name.clone() } else { release.version.clone() };
    validate_release_download_url(&asset.download_url, &check.repo_slug).map_err(|e| e.to_string())?;
    asset.name = asset.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let lower = asset.name.to_ascii_lowercase();
    if !(lower.ends_with(".exe") || lower.ends_with(".zip")) {
        return Err("Only .exe and .zip release assets can be downloaded.".into());
    }
    Ok((asset, check.repo_slug.clone(), version))
}

#[derive(Serialize, Clone)]
struct ProgressEvent {
    downloaded: u64,
    total: u64,
}

/// Download `asset` into `dest`, reporting `update://progress` (at most every 100 ms).
fn download_with_progress(app: &AppHandle, cancel: &std::sync::atomic::AtomicBool, asset: &ReleaseAsset, dest: &Path) -> Res<PathBuf> {
    cancel.store(false, Ordering::SeqCst);
    let mut last = Instant::now().checked_sub(Duration::from_secs(1)).unwrap_or_else(Instant::now);
    let mut progress = |downloaded: u64, total: u64| {
        if last.elapsed() >= Duration::from_millis(100) || (total > 0 && downloaded >= total) {
            last = Instant::now();
            let _ = app.emit("update://progress", ProgressEvent { downloaded, total });
        }
    };
    download_release_asset(&UreqTransport, asset, dest, &mut progress, cancel, MAX_DOWNLOAD_BYTES).map_err(|e| e.to_string())
}

struct BusyGuard<'a>(&'a AtomicBool);

impl<'a> BusyGuard<'a> {
    fn acquire(flag: &'a AtomicBool, err: &str) -> Res<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Self(flag))
            .map_err(|_| err.to_string())
    }
}

impl Drop for BusyGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Download a release asset of the last check into a folder the user picks; `None` if they cancel.
#[tauri::command]
async fn download_release(app: AppHandle, tag_name: String, asset_name: String) -> Res<Option<String>> {
    blocking(move || {
        let state = app.state::<AppState>();
        let _guard = BusyGuard::acquire(&state.update_busy, "An update download or installation is already in progress.")?;
        let (asset, _, _) = cached_asset(&state, &tag_name, &asset_name)?;
        let mut dialog = app.dialog().file().set_title("Choose Folder to Save Release");
        if let Some(window) = app.get_webview_window("main") {
            dialog = dialog.set_parent(&window);
        }
        let Some(dir) = dialog.blocking_pick_folder() else { return Ok(None) };
        let dir = dir.into_path().map_err(|e| format!("Could not use the chosen folder: {e}"))?;
        let path = download_with_progress(&app, &state.cancel, &asset, &dir)?;
        Ok(Some(path.to_string_lossy().into_owned()))
    })
    .await
}

fn select_install_asset(assets: &[ReleaseAsset]) -> Option<&ReleaseAsset> {
    assets
        .iter()
        .find(|a| a.name.eq_ignore_ascii_case(APP_EXE_NAME))
        .or_else(|| assets.iter().find(|a| a.name.eq_ignore_ascii_case("COMBoardDiff.zip")))
}

fn can_auto_install(settings: &UpdateSettings, check: &UpdateCheckResult, current_version: &str) -> Option<(String, ReleaseAsset)> {
    if !settings.auto_install || !check.update_available {
        return None;
    }
    let rel = check.latest_release.as_ref()?;
    let ver = if rel.version.is_empty() { rel.tag_name.as_str() } else { rel.version.as_str() };
    if compare_versions(ver, current_version) != Some(1) {
        return None;
    }
    let asset = select_install_asset(&rel.assets)?;
    if !asset.digest.trim().to_ascii_lowercase().starts_with("sha256:") {
        return None;
    }
    check_installable_asset_name(&asset.name).ok()?;
    validate_release_download_url(&asset.download_url, &check.repo_slug).ok()?;
    Some((rel.tag_name.clone(), asset.clone()))
}

fn stage_and_launch_update(handle: &AppHandle, state: &AppState, asset: &ReleaseAsset) -> Res<()> {
    let target = std::env::current_exe().map_err(|e| format!("Could not locate the running app: {e}"))?;
    let target_dir = target.parent().ok_or("Could not locate the running app's folder.")?.to_path_buf();
    if !can_write_directory(&target_dir) {
        return Err(format!("Cannot write to '{}'. Choose a folder with 'Download…' instead.", target_dir.display()));
    }
    let label = asset.name.rsplit_once('.').map_or(asset.name.as_str(), |(stem, _)| stem);
    let staging = safe_staging_subdir(&format!("{label}_{}", new_id()), Some(&target_dir)).map_err(|e| e.to_string())?;
    let staged = (|| {
        let downloaded = download_with_progress(handle, &state.cancel, asset, &staging)?;
        let is_zip = downloaded.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        if is_zip { extract_exe_from_zip(&downloaded, &staging, MAX_DOWNLOAD_BYTES).map_err(|e| e.to_string()) } else { Ok(downloaded) }
    })();
    let launched = staged.and_then(|source| {
        state.with_session(handle, |s, now| s.disconnect(now));
        launch_windows_self_update(&source, &target, Some(&staging)).map_err(|e| e.to_string())
    });
    if launched.is_err() {
        let _ = fs::remove_dir_all(&staging);
    }
    launched.map(|_| ())
}

/// Download a release asset of the last check and replace the running app with it, then exit.
///
/// Only the app's own `COMBoardDiff.exe` (directly or inside a .zip) is installed, after a native
/// confirmation naming the repository, release and asset. The download is staged, and the swap script
/// written, next to the installed exe: a folder this process has just proved it can write, and which is
/// protected when the app is installed for all users, so nothing less privileged can swap them.
#[tauri::command]
async fn install_release(app: AppHandle, tag_name: String, asset_name: String) -> Res<()> {
    if cfg!(debug_assertions) {
        return Err("Install & Restart is only available in the released app.".into());
    }
    let handle = app.clone();
    blocking(move || {
        let state = handle.state::<AppState>();
        let _guard = BusyGuard::acquire(&state.update_busy, "An update download or installation is already in progress.")?;
        let (asset, repo_slug, version) = cached_asset(&state, &tag_name, &asset_name)?;
        if !asset.digest.trim().to_ascii_lowercase().starts_with("sha256:") {
            return Err("This release has no checksum; use Download… and install manually.".into());
        }
        check_installable_asset_name(&asset.name).map_err(|e| e.to_string())?;
        let target = std::env::current_exe().map_err(|e| format!("Could not locate the running app: {e}"))?;
        let target_dir = target.parent().ok_or("Could not locate the running app's folder.")?.to_path_buf();
        if !can_write_directory(&target_dir) {
            return Err(format!("Cannot write to '{}'. Choose a folder with 'Download…' instead.", target_dir.display()));
        }
        let message = install_confirm_message(&repo_slug, &tag_name, &version, &asset, APP_VERSION);
        if !confirm_native(&handle, "Install & Restart", message, "Install & Restart") {
            return Err("Install cancelled.".into());
        }
        stage_and_launch_update(&handle, &state, &asset)
    })
    .await?;
    app.exit(0);
    Ok(())
}

/// Automatically download and install the latest verified update when `auto_install` is enabled.
/// Returns `false` if disabled, not packaged, up-to-date, or another update operation is busy.
#[tauri::command]
async fn auto_install_latest(app: AppHandle) -> Res<bool> {
    if cfg!(debug_assertions) {
        return Ok(false);
    }
    let handle = app.clone();
    let installed = blocking(move || {
        let state = handle.state::<AppState>();
        let settings = state.settings.load();
        if !settings.auto_install {
            return Ok(false);
        }
        let Ok(_guard) = BusyGuard::acquire(&state.update_busy, "An update download or installation is already in progress.") else {
            return Ok(false);
        };
        let candidate = {
            let guard = state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.as_ref().and_then(|c| can_auto_install(&settings, c, APP_VERSION))
        };
        let Some((tag_name, asset)) = candidate else {
            return Ok(false);
        };
        let (verified_asset, _, _) = cached_asset(&state, &tag_name, &asset.name)?;
        state.with_session(&handle, |s, _| {
            s.set_status_message(format!("Auto-updating to {tag_name}…"), StatusTone::Busy);
        });
        if let Err(e) = stage_and_launch_update(&handle, &state, &verified_asset) {
            state.with_session(&handle, |s, _| {
                s.set_status_message(format!("Auto-update skipped: {e}"), StatusTone::Warn);
            });
            return Err(e);
        }
        Ok(true)
    })
    .await?;
    if installed {
        app.exit(0);
    }
    Ok(installed)
}

/// The text of the one Install & Restart confirmation: repository, release and asset, with a warning
/// for a repository other than the official one and for a release older than the running `current`.
fn install_confirm_message(repo_slug: &str, tag_name: &str, version: &str, asset: &ReleaseAsset, current: &str) -> String {
    let mut warnings = Vec::new();
    if !is_default_repo(repo_slug) {
        warnings.push(format!(
            "WARNING: this release comes from {repo_slug}, not the official repository {DEFAULT_REPO_SLUG}. \
             Only continue if you trust whoever publishes releases there: the downloaded program runs with your permissions."
        ));
    }
    if compare_versions(version, current) == Some(-1) {
        warnings.push(format!(
            "WARNING: this is a DOWNGRADE. {tag_name} is older than the installed v{current}, \
             so fixes made since then (including security fixes) will be removed."
        ));
    }
    let size = if asset.size > 0 { format!(", {:.1} MB", asset.size as f64 / (1024.0 * 1024.0)) } else { String::new() };
    let mut message: String = warnings.iter().map(|w| format!("{w}\n\n")).collect();
    message.push_str(&format!(
        "Download {tag_name} ({}{size}) from github.com/{repo_slug}, replace the installed program and restart it?\n\n\
         The application will close while it updates.",
        asset.name
    ));
    message
}

/// Whether this is a packaged release build (the only one that can replace itself).
#[tauri::command]
fn is_packaged() -> bool {
    !cfg!(debug_assertions)
}

#[tauri::command]
fn cancel_download(state: State<'_, AppState>) {
    state.cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn open_url(app: AppHandle, url: String) -> Res<()> {
    let checked = validate_https_url(&url, HostSet::Web).map_err(|e| e.to_string())?;
    app.opener().open_url(checked, None::<&str>).map_err(|e| format!("Could not open the link: {e}"))
}

// ---------------------------------------------------------------- clipboard
// Read and written on the Rust side: the webview's own clipboard API asks the user
// for permission on every read, and the webview gets no clipboard capability.

/// The clipboard's text, or "" when it holds no text.
#[tauri::command]
fn read_clipboard(app: AppHandle) -> String {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().read_text().unwrap_or_default()
}

#[tauri::command]
fn write_clipboard(app: AppHandle, text: String) -> Res<()> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    app.clipboard().write_text(text).map_err(|e| format!("Could not copy to the clipboard: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset(name: &str) -> ReleaseAsset {
        ReleaseAsset { name: name.into(), download_url: String::new(), size: 3 * 1024 * 1024, content_type: String::new(), digest: String::new() }
    }

    #[test]
    fn diff_report_honours_the_diff_options() {
        let opts = DiffOptions { ignore_whitespace: true, ignore_case: true, ..DiffOptions::default() };
        let report = diff_report_text("  Lead\ntrail  \n", "lead\nTRAIL\n", &opts);
        assert!(report.contains("hunks=0"), "{report}");
        assert!(!report.contains("@@"), "lines the options treat as equal must not be listed as changes:\n{report}");
        let report = diff_report_text("lead\n", "LEAD\n", &DiffOptions::default());
        assert!(report.contains("@@") && report.contains("-lead") && report.contains("+LEAD"), "{report}");
    }

    #[test]
    fn install_confirm_names_repository_release_and_asset() {
        let m = install_confirm_message(DEFAULT_REPO_SLUG, "v9.0.0", "9.0.0", &asset("COMBoardDiff.exe"), "0.2.2");
        assert!(m.starts_with("Download v9.0.0 (COMBoardDiff.exe, 3.0 MB) from github.com/max071985/com-helper,"), "{m}");
        assert!(!m.contains("WARNING"), "{m}");
    }

    #[test]
    fn install_confirm_warns_about_another_repository() {
        let m = install_confirm_message("someone/fork", "v9.0.0", "9.0.0", &asset("COMBoardDiff.exe"), "0.2.2");
        assert!(m.starts_with("WARNING: this release comes from someone/fork, not the official repository max071985/com-helper."), "{m}");
        assert!(m.contains("from github.com/someone/fork,"), "{m}");
        assert!(!m.contains("DOWNGRADE"), "{m}");
        // The official repository in another case is still the official one (GitHub slugs ignore case).
        let m = install_confirm_message("Max071985/COM-Helper", "v9.0.0", "9.0.0", &asset("COMBoardDiff.exe"), "0.2.2");
        assert!(!m.contains("WARNING"), "{m}");
    }

    #[test]
    fn install_confirm_warns_about_a_downgrade_only_for_an_older_release() {
        let m = install_confirm_message(DEFAULT_REPO_SLUG, "v0.2.0", "0.2.0", &asset("COMBoardDiff.zip"), "0.2.2");
        assert!(m.starts_with("WARNING: this is a DOWNGRADE. v0.2.0 is older than the installed v0.2.2,"), "{m}");
        for newer_or_same in ["0.2.2", "0.2.3", "1.0.0", "not-a-version"] {
            let m = install_confirm_message(DEFAULT_REPO_SLUG, "vX", newer_or_same, &asset("COMBoardDiff.exe"), "0.2.2");
            assert!(!m.contains("DOWNGRADE"), "{newer_or_same}: {m}");
        }
        // A pre-release of the installed version is older than it.
        let m = install_confirm_message(DEFAULT_REPO_SLUG, "v0.2.2-rc1", "0.2.2-rc1", &asset("COMBoardDiff.exe"), "0.2.2");
        assert!(m.contains("DOWNGRADE"), "{m}");
    }

    #[test]
    fn install_confirm_lists_both_warnings() {
        let m = install_confirm_message("someone/fork", "v0.1.0", "0.1.0", &asset("COMBoardDiff.exe"), "0.2.2");
        let fork = m.find("not the official repository").expect("fork warning");
        let down = m.find("DOWNGRADE").expect("downgrade warning");
        let ask = m.find("Download v0.1.0").expect("question");
        assert!(fork < down && down < ask, "{m}");
    }

    #[test]
    fn auto_install_requires_opt_in_newer_version_and_signed_app_asset() {
        use comboard_core::updater::ReleaseInfo;

        let signed_exe = ReleaseAsset {
            name: "COMBoardDiff.exe".into(),
            download_url: format!("https://github.com/{DEFAULT_REPO_SLUG}/releases/download/v0.4.0/COMBoardDiff.exe"),
            size: 1024,
            content_type: String::new(),
            digest: format!("sha256:{}", "a".repeat(64)),
        };
        let unsigned_exe = ReleaseAsset { digest: String::new(), ..signed_exe.clone() };
        let other_exe = ReleaseAsset { name: "installer.exe".into(), ..signed_exe.clone() };

        assert_eq!(select_install_asset(&[other_exe.clone(), signed_exe.clone()]).map(|a| a.name.as_str()), Some("COMBoardDiff.exe"));
        assert!(select_install_asset(&[other_exe.clone()]).is_none());

        let make_check = |ver: &str, update_available: bool, assets: Vec<ReleaseAsset>| UpdateCheckResult {
            current_version: "0.3.1".into(),
            latest_release: Some(ReleaseInfo {
                tag_name: format!("v{ver}"),
                version: ver.into(),
                name: format!("v{ver}"),
                body: String::new(),
                html_url: String::new(),
                published_at: String::new(),
                prerelease: false,
                draft: false,
                assets,
            }),
            available_releases: Vec::new(),
            update_available,
            repo_slug: DEFAULT_REPO_SLUG.into(),
            status_message: String::new(),
        };

        let disabled = UpdateSettings::default();
        let enabled = UpdateSettings { auto_install: true, ..UpdateSettings::default() };
        let good_check = make_check("0.4.0", true, vec![signed_exe.clone()]);

        assert!(can_auto_install(&disabled, &good_check, "0.3.1").is_none());
        assert!(can_auto_install(&enabled, &good_check, "0.3.1").is_some());
        assert!(can_auto_install(&enabled, &make_check("0.3.1", false, vec![signed_exe.clone()]), "0.3.1").is_none());
        assert!(can_auto_install(&enabled, &make_check("0.2.0", true, vec![signed_exe]), "0.3.1").is_none());
        assert!(can_auto_install(&enabled, &make_check("0.4.0", true, vec![unsigned_exe]), "0.3.1").is_none());
        assert!(can_auto_install(&enabled, &make_check("0.4.0", true, vec![other_exe]), "0.3.1").is_none());
    }
}
