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
pub fn read_json(path: &Path) -> io::Result<Value> {
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(MAX_JSON_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JSON_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("JSON file exceeds {} MiB limit", MAX_JSON_FILE_BYTES >> 20),
        ));
    }
    let text = String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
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
    pub fn load_all(&self) -> io::Result<Vec<Workflow>> {
        if !self.path.exists() {
            return Ok(Vec::new());
        }
        let raw = match read_json(&self.path) {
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
        Ok(match raw.get("workflows") {
            Some(Value::Array(items)) => items.iter().filter(|v| v.is_object()).map(Workflow::from_value).collect(),
            _ => Vec::new(),
        })
    }

    /// The exact text written to `workflows.json`.
    pub fn store_text(workflows: &[Workflow]) -> String {
        let payload = json!({
            "schema_version": WORKFLOW_SCHEMA_VERSION,
            "workflows": workflows.iter().map(Workflow::to_value).collect::<Vec<_>>(),
        });
        pyjson::dumps_file(&payload)
    }

    pub fn save_all(&self, workflows: &[Workflow]) -> io::Result<()> {
        write_atomic(&self.path, &Self::store_text(workflows), "workflows_")
    }

    /// Insert or replace (by id), stamping `updated_at`.
    pub fn upsert(&self, workflow: &mut Workflow) -> io::Result<Vec<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut workflows = self.load_all()?;
        workflow.updated_at = utc_now_iso();
        match workflows.iter_mut().find(|w| w.id == workflow.id) {
            Some(existing) => *existing = workflow.clone(),
            None => workflows.push(workflow.clone()),
        }
        self.save_all(&workflows)?;
        Ok(workflows)
    }

    pub fn delete(&self, workflow_id: &str) -> io::Result<Vec<Workflow>> {
        let _guard = self.lock.lock().unwrap_or_else(PoisonError::into_inner);
        let workflows: Vec<Workflow> = self.load_all()?.into_iter().filter(|w| w.id != workflow_id).collect();
        self.save_all(&workflows)?;
        Ok(workflows)
    }

    pub fn export_text(workflow: &Workflow) -> String {
        pyjson::dumps_file(&json!({"schema_version": WORKFLOW_SCHEMA_VERSION, "workflow": workflow.to_value()}))
    }

    pub fn export_workflow(workflow: &Workflow, dest: &Path) -> io::Result<()> {
        if let Some(dir) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(dir)?;
        }
        fs::write(dest, Self::export_text(workflow))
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
