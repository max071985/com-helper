//! `workflows.json` storage, import and export, in the same format as the Python app.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use serde_json::{Value, json};

use super::model::*;
use crate::pyjson;

/// `%APPDATA%\COMBoardDiff\<name>`, or `~/.comboarddiff/<name>` without APPDATA.
pub fn app_data_file(name: &str) -> PathBuf {
    match std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        Some(appdata) => PathBuf::from(appdata).join("COMBoardDiff").join(name),
        None => home_dir().join(".comboarddiff").join(name),
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map_or_else(|| PathBuf::from("."), PathBuf::from)
}

pub fn default_workflows_path() -> PathBuf {
    app_data_file("workflows.json")
}

pub const MAX_JSON_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Read a JSON file (a UTF-8 byte-order mark is tolerated), capped at `MAX_JSON_FILE_BYTES`.
///
/// A file over the cap fails with `ErrorKind::FileTooLarge`; only text that is not
/// UTF-8 or not JSON fails with `ErrorKind::InvalidData`.
pub fn read_json(path: &Path) -> io::Result<Value> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(MAX_JSON_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!("JSON file exceeds {} MiB limit", MAX_JSON_FILE_BYTES >> 20),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Refuse to write JSON text that `read_json` could not read back.
fn check_json_size(text: &str, what: &str) -> io::Result<()> {
    if text.len() as u64 > MAX_JSON_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::FileTooLarge,
            format!(
                "{what} would be {} MiB, over the {} MiB limit. Remove or shorten large Known-Good baselines and try again.",
                text.len().div_ceil(1 << 20),
                MAX_JSON_FILE_BYTES >> 20
            ),
        ));
    }
    Ok(())
}

/// Write `text` to `path` atomically: a temp file in the same folder, then a rename.
pub fn write_atomic(path: &Path, text: &str, prefix: &str) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!("{prefix}{}.tmp", new_id()));
    let result = (|| {
        let mut f = fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

/// Persistent JSON storage for workflows.
#[derive(Debug, Clone)]
pub struct WorkflowStore {
    pub path: PathBuf,
    /// Serializes read-modify-write mutations (`upsert` / `delete`).
    lock: Arc<Mutex<()>>,
    /// Set when an unreadable `workflows.json` was moved aside; handed out once by `take_warning`.
    warning: Arc<Mutex<Option<String>>>,
}

impl Default for WorkflowStore {
    fn default() -> Self {
        Self::new(default_workflows_path())
    }
}

impl WorkflowStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, lock: Arc::default(), warning: Arc::default() }
    }

    /// The one-time notice about a corrupt `workflows.json` that was backed up, if any.
    pub fn take_warning(&self) -> Option<String> {
        self.warning.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    /// All workflows. A file that is not valid JSON is renamed to
    /// `workflows.json.corrupt-<YYYYMMDD-HHMMSS>` and the list starts empty (see `take_warning`).
    /// A file over `MAX_JSON_FILE_BYTES` is an error and is left untouched.
    ///
    /// Workflows without an id (or timestamps), e.g. from a hand-written file, get them
    /// here, and the file is rewritten once so the ids stay the same on the next read.
    pub fn load_all(&self) -> io::Result<Vec<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.load_unlocked()
    }

    /// `load_all` for callers that already hold `self.lock`.
    fn load_unlocked(&self) -> io::Result<Vec<Workflow>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let mut raw = match read_json(&self.path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
                let name = self.path.file_name().map_or_else(|| "workflows.json".into(), |n| n.to_string_lossy().into_owned());
                let backup = self.path.with_file_name(format!("{name}.corrupt-{stamp}"));
                fs::rename(&self.path, &backup)?;
                *self.warning.lock().unwrap_or_else(PoisonError::into_inner) = Some(format!(
                    "{name} could not be read ({e}). It was saved as {} and the workflow list was reset.",
                    backup.display()
                ));
                return Ok(Vec::new());
            }
            Err(e) => return Err(e),
        };
        let Some(Value::Array(items)) = raw.get_mut("workflows") else {
            return Ok(Vec::new());
        };
        // Patch the raw JSON (not `to_value`) so nothing else in the file is rewritten.
        let mut patched = false;
        let now = utc_now_iso();
        for item in items.iter_mut() {
            let Some(map) = item.as_object_mut() else { continue };
            for (key, fresh) in [("id", new_id()), ("created_at", now.clone()), ("updated_at", now.clone())] {
                if !map.get(key).is_some_and(pyjson::truthy) {
                    map.insert(key.into(), Value::String(fresh));
                    patched = true;
                }
            }
        }
        let workflows = items.iter().filter(|v| v.is_object()).map(Workflow::from_value).collect();
        if patched {
            // Best effort: if it cannot be written, the list is still usable this time.
            let text = pyjson::dumps_file(&raw);
            if check_json_size(&text, "workflows.json").is_ok() {
                let _ = write_atomic(&self.path, &text, "workflows_");
            }
        }
        Ok(workflows)
    }

    /// The exact text written to `workflows.json`.
    pub fn store_text(workflows: &[Workflow]) -> String {
        let payload = json!({
            "schema_version": WORKFLOW_SCHEMA_VERSION,
            "workflows": workflows.iter().map(Workflow::to_value).collect::<Vec<_>>(),
        });
        pyjson::dumps_file(&payload)
    }

    /// Write all workflows. Fails with `ErrorKind::FileTooLarge`, leaving the file as it
    /// was, if the text would be over `MAX_JSON_FILE_BYTES` (`load_all` could not read it).
    pub fn save_all(&self, workflows: &[Workflow]) -> io::Result<()> {
        let text = Self::store_text(workflows);
        check_json_size(&text, "workflows.json")?;
        write_atomic(&self.path, &text, "workflows_")
    }

    /// Insert or replace (by id), stamping `updated_at`.
    pub fn upsert(&self, workflow: &mut Workflow) -> io::Result<Vec<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut workflows = self.load_unlocked()?;
        workflow.updated_at = utc_now_iso();
        match workflows.iter_mut().find(|w| w.id == workflow.id) {
            Some(existing) => *existing = workflow.clone(),
            None => workflows.push(workflow.clone()),
        }
        self.save_all(&workflows)?;
        Ok(workflows)
    }

    /// Change the stored workflow `id` in place: load, `f`, stamp `updated_at` and save, all
    /// under the store lock, so a save or delete in between is neither lost nor undone. Returns
    /// the updated workflow, or `None` (nothing written) if no workflow has that id.
    pub fn update_with(&self, id: &str, f: impl FnOnce(&mut Workflow)) -> io::Result<Option<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut workflows = self.load_unlocked()?;
        let Some(workflow) = workflows.iter_mut().find(|w| w.id == id) else {
            return Ok(None);
        };
        f(workflow);
        workflow.id = id.to_string();
        workflow.updated_at = utc_now_iso();
        let updated = workflow.clone();
        self.save_all(&workflows)?;
        Ok(Some(updated))
    }

    pub fn delete(&self, workflow_id: &str) -> io::Result<Vec<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let workflows: Vec<Workflow> = self.load_unlocked()?.into_iter().filter(|w| w.id != workflow_id).collect();
        self.save_all(&workflows)?;
        Ok(workflows)
    }

    pub fn export_text(workflow: &Workflow) -> String {
        pyjson::dumps_file(&json!({"schema_version": WORKFLOW_SCHEMA_VERSION, "workflow": workflow.to_value()}))
    }

    /// Fails with `ErrorKind::FileTooLarge` if `import_workflow` could not read the file back.
    pub fn export_workflow(workflow: &Workflow, dest: &Path) -> io::Result<()> {
        let text = Self::export_text(workflow);
        check_json_size(&text, "The exported workflow")?;
        if let Some(dir) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        fs::write(dest, text)
    }

    /// Accepts an exported file (`{"workflow": {...}}`) or a bare workflow object.
    pub fn import_workflow(src: &Path) -> io::Result<Workflow> {
        let raw = read_json(src)?;
        if let Some(wf) = raw.get("workflow").filter(|v| v.is_object()) {
            return Ok(Workflow::from_value(wf));
        }
        if raw.is_object() && raw.get("steps").is_some() {
            return Ok(Workflow::from_value(&raw));
        }
        Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid workflow JSON format."))
    }
}
