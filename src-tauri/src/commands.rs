//! Tauri commands: one per entry of `ui/src/lib/api.ts`. Errors are plain strings.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use comboard_core::conditions;
use comboard_core::demo::demo_port_info;
use comboard_core::diff::DiffOptions;
use comboard_core::dto::{DiffView, DryRunState, ScriptErrorInfo, StepsDescription, TestResultView};
use comboard_core::serial::{PortInfo, SerialConfig, list_serial_ports};
use comboard_core::session::{SessionSnapshot, Slot};
use comboard_core::updater::{
    APP_VERSION, HostSet, MAX_DOWNLOAD_BYTES, ReleaseAsset, UpdateCheckResult, UpdateSettings, UreqTransport, check_for_updates,
    can_write_directory, download_release_asset, extract_exe_from_zip, launch_windows_self_update, safe_staging_subdir, validate_https_url,
    validate_release_download_url, validate_repo_slug,
};
use comboard_core::workflow::store::WorkflowStore;
use comboard_core::workflow::{
    DEFAULT_WAIT_MS, DryRunSession, RunMode, Workflow, WorkflowStep, carry_over_baselines, format_script_text, new_id, parse_script_text,
    script_matches_steps,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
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
        cancel_download,
        is_packaged,
        open_url,
    ]
}

use crate::state::AppState;

// ---------------------------------------------------------------- session

#[tauri::command]
fn get_snapshot(state: State<'_, AppState>) -> SessionSnapshot {
    state.session().snapshot()
}

#[tauri::command]
fn list_ports(state: State<'_, AppState>) -> Vec<PortInfo> {
    let mut ports = list_serial_ports();
    if state.demo {
        ports.insert(0, demo_port_info());
    }
    ports
}

#[tauri::command]
fn connect(app: AppHandle, state: State<'_, AppState>, config: SerialConfig) -> Res<()> {
    state.with_session(&app, |s, now| s.connect(&config, now))
}

#[tauri::command]
fn disconnect(app: AppHandle, state: State<'_, AppState>) {
    state.with_session(&app, |s, now| s.disconnect(now));
}

#[tauri::command]
fn configure_session(state: State<'_, AppState>, line_ending: String, local_echo: bool) {
    state.session().configure_session(&line_ending, local_echo);
}

#[tauri::command]
fn toggle_capture(app: AppHandle, state: State<'_, AppState>, slot: Slot) -> Res<()> {
    state.with_session(&app, |s, _| s.toggle_capture(slot))
}

#[tauri::command]
fn send_command(app: AppHandle, state: State<'_, AppState>, slot: Slot, command: String) -> Res<()> {
    state.with_session(&app, |s, now| s.send_command(slot, &command, now))
}

#[tauri::command]
fn set_log(app: AppHandle, state: State<'_, AppState>, slot: Slot, text: String) -> Res<()> {
    state.with_session(&app, |s, _| s.set_log(slot, &text))
}

#[tauri::command]
fn diff(state: State<'_, AppState>, options: DiffOptions) -> DiffView {
    state.session().diff(&options)
}

#[tauri::command]
fn diff_report(state: State<'_, AppState>, options: DiffOptions) -> String {
    state.session().diff_report(&options)
}

#[tauri::command]
fn run_workflow(app: AppHandle, state: State<'_, AppState>, workflow: Workflow, mode: RunMode, options: DiffOptions) -> Res<()> {
    state.with_session(&app, |s, now| s.run_workflow(workflow, mode, options, now))
}

#[tauri::command]
fn stop_run(app: AppHandle, state: State<'_, AppState>) {
    state.with_session(&app, |s, now| s.stop_run(now));
}

#[tauri::command]
fn reevaluate(state: State<'_, AppState>, options: DiffOptions) -> Option<TestResultView> {
    state.session().reevaluate(&options)
}

#[tauri::command]
fn step_diff(state: State<'_, AppState>, step_index: usize, options: DiffOptions) -> Option<DiffView> {
    state.session().step_diff(step_index, &options)
}

#[tauri::command]
fn report_text(state: State<'_, AppState>) -> Option<String> {
    state.session().report_text()
}

#[tauri::command]
fn save_recorded(state: State<'_, AppState>, name: String) -> Res<Workflow> {
    state.session().save_recorded(&name)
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
fn dry_run_start(state: State<'_, AppState>, workflow: Workflow) -> Res<DryRunState> {
    let mut dry = DryRunSession::new(workflow);
    dry.start().map_err(|e| e.to_string())?;
    let out = dry_state(&dry);
    *state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(dry);
    Ok(out)
}

#[tauri::command]
fn dry_run_reply(state: State<'_, AppState>, text: String) -> Res<DryRunState> {
    let mut guard = state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dry = guard.as_mut().ok_or("No dry run in progress.")?;
    dry.reply(&text);
    Ok(dry_state(dry))
}

#[tauri::command]
fn dry_run_stop(state: State<'_, AppState>) -> Res<DryRunState> {
    let mut guard = state.dry_run.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let dry = guard.as_mut().ok_or("No dry run in progress.")?;
    dry.stop();
    Ok(dry_state(dry))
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

#[tauri::command]
fn save_update_settings(state: State<'_, AppState>, mut settings: UpdateSettings) -> Res<()> {
    settings.repo_slug = validate_repo_slug(settings.repo_slug.trim()).map_err(|e| e.to_string())?;
    {
        let mut guard = state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.as_ref().is_some_and(|c| !c.repo_slug.eq_ignore_ascii_case(&settings.repo_slug)) {
            *guard = None;
        }
    }
    state.settings.save(&settings).map_err(|e| format!("Could not save settings: {e}"))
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
fn cached_asset(state: &AppState, tag_name: &str, asset_name: &str) -> Res<ReleaseAsset> {
    const NEED_CHECK: &str = "Check for updates first.";
    let guard = state.last_check.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let check = guard.as_ref().ok_or(NEED_CHECK)?;
    let mut asset = check
        .available_releases
        .iter()
        .find(|r| r.tag_name == tag_name)
        .and_then(|r| r.assets.iter().find(|a| a.name == asset_name))
        .cloned()
        .ok_or(NEED_CHECK)?;
    validate_release_download_url(&asset.download_url, &check.repo_slug).map_err(|e| e.to_string())?;
    asset.name = asset.name.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' }).collect();
    let lower = asset.name.to_ascii_lowercase();
    if !(lower.ends_with(".exe") || lower.ends_with(".zip")) {
        return Err("Only .exe and .zip release assets can be downloaded.".into());
    }
    Ok(asset)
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

struct UpdateGuard<'a>(&'a AtomicBool);

impl<'a> UpdateGuard<'a> {
    fn acquire(flag: &'a AtomicBool) -> Res<Self> {
        flag.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .map(|_| Self(flag))
            .map_err(|_| "An update download or installation is already in progress.".to_string())
    }
}

impl Drop for UpdateGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Download a release asset of the last check into a folder the user picks; `None` if they cancel.
#[tauri::command]
async fn download_release(app: AppHandle, tag_name: String, asset_name: String) -> Res<Option<String>> {
    blocking(move || {
        let state = app.state::<AppState>();
        let _guard = UpdateGuard::acquire(&state.update_busy)?;
        let asset = cached_asset(&state, &tag_name, &asset_name)?;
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

#[tauri::command]
async fn install_release(app: AppHandle, tag_name: String, asset_name: String) -> Res<()> {
    if cfg!(debug_assertions) {
        return Err("Install & Restart is only available in the released app.".into());
    }
    let handle = app.clone();
    blocking(move || {
        let state = handle.state::<AppState>();
        let _guard = UpdateGuard::acquire(&state.update_busy)?;
        let asset = cached_asset(&state, &tag_name, &asset_name)?;
        if !asset.digest.trim().to_ascii_lowercase().starts_with("sha256:") {
            return Err("This release has no checksum; use Download… and install manually.".into());
        }
        let target = std::env::current_exe().map_err(|e| format!("Could not locate the running app: {e}"))?;
        if let Some(dir) = target.parent().filter(|d| !can_write_directory(d)) {
            return Err(format!("Cannot write to '{}'. Choose a folder with 'Download…' instead.", dir.display()));
        }
        let label = asset.name.rsplit_once('.').map_or(asset.name.as_str(), |(stem, _)| stem);
        let staging = safe_staging_subdir(&format!("{label}_{}", new_id()), None).map_err(|e| e.to_string())?;
        let downloaded = download_with_progress(&handle, &state.cancel, &asset, &staging)?;
        let is_zip = downloaded.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip"));
        let source = if is_zip { extract_exe_from_zip(&downloaded, &staging, MAX_DOWNLOAD_BYTES).map_err(|e| e.to_string())? } else { downloaded };
        state.with_session(&handle, |s, now| s.disconnect(now));
        launch_windows_self_update(&source, &target, Some(&staging)).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    app.exit(0);
    Ok(())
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
