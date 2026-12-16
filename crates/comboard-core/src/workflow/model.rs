//! Workflow and step data, with the exact JSON format of `workflows.json`.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::pyjson::{self, get, get_bool, get_str, get_str_or, get_text, py_int, py_str, truthy};

pub const DEFAULT_WAIT_MS: i64 = 500;
pub const MIN_RECORDED_WAIT_MS: i64 = 300;
pub const MAX_RECORDED_WAIT_MS: i64 = 10_000;
pub const RECORDED_SETTLE_MARGIN_MS: i64 = 250;
pub const WORKFLOW_SCHEMA_VERSION: i64 = 2;
pub const DEFAULT_TIMEOUT_MS: i64 = 10_000;
/// After an `@until` match, keep collecting until the board is quiet this long...
pub const UNTIL_SETTLE_MS: i64 = 150;
/// ...but never longer than this after the match (boards that stream forever).
pub const UNTIL_SETTLE_MAX_MS: i64 = 2000;
pub const MAX_REPEAT_COUNT: i64 = 100_000;
pub const MAX_DURATION_MS: i64 = 24 * 60 * 60 * 1000;
/// Guard against scripts that loop without ever sending a command or sleeping.
pub const MAX_CONTROL_OPS_PER_TICK: usize = 1_000_000;

pub const COMMAND_KIND: &str = "command";
pub const CONTROL_KINDS: [&str; 10] = ["if", "elif", "else", "end", "repeat", "break", "sleep", "log", "fail", "stop"];
pub const ON_TIMEOUT_MODES: [&str; 3] = ["fail", "continue", "stop"];

/// Current UTC time as Python's `datetime.now(timezone.utc).isoformat(timespec="seconds")`.
pub fn utc_now_iso() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S+00:00").to_string()
}

/// `uuid.uuid4().hex[:12]`.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

/// A single script step: a board command (with its expected output) or a control step.
///
/// Command steps finish after a fixed `wait_ms`, or, when `until` and/or `idle_ms` are
/// set, as soon as the output matches / goes quiet, capped by `timeout_ms`.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkflowStep {
    pub command: String,
    pub wait_ms: i64,
    pub expected_output: String,
    pub line_ending: Option<String>,
    pub note: String,
    pub kind: String,
    /// Control steps: condition / repeat count / sleep ms / message.
    pub arg: String,
    /// Condition that ends the wait early.
    pub until: String,
    /// Finish once no output arrived for this long.
    pub idle_ms: i64,
    /// 0 = DEFAULT_TIMEOUT_MS (only for `@until` / `@idle` steps).
    pub timeout_ms: i64,
    pub on_timeout: String,
    pub expects: Vec<String>,
    /// Diff against the Known-Good baseline.
    pub compare: bool,
    /// None = legacy / unknown (inferred from the workflow).
    pub has_baseline: Option<bool>,
}

impl Default for WorkflowStep {
    fn default() -> Self {
        Self {
            command: String::new(),
            wait_ms: DEFAULT_WAIT_MS,
            expected_output: String::new(),
            line_ending: None,
            note: String::new(),
            kind: COMMAND_KIND.into(),
            arg: String::new(),
            until: String::new(),
            idle_ms: 0,
            timeout_ms: 0,
            on_timeout: "fail".into(),
            expects: Vec::new(),
            compare: true,
            has_baseline: None,
        }
    }
}

impl WorkflowStep {
    pub fn command(command: impl Into<String>) -> Self {
        Self { command: command.into(), ..Self::default() }
    }

    pub fn control(kind: &str, arg: impl Into<String>) -> Self {
        Self { kind: kind.into(), arg: arg.into(), ..Self::default() }
    }

    pub fn is_command(&self) -> bool {
        self.kind == COMMAND_KIND
    }

    pub fn uses_smart_wait(&self) -> bool {
        self.is_command() && (!self.until.is_empty() || self.idle_ms > 0)
    }

    pub fn effective_timeout_ms(&self) -> i64 {
        if self.timeout_ms > 0 { self.timeout_ms } else { DEFAULT_TIMEOUT_MS }
    }

    /// The on-disk dictionary (defaults omitted, as the Python app wrote it).
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("command".into(), json!(self.command));
        m.insert("wait_ms".into(), json!(self.wait_ms.max(0)));
        m.insert("expected_output".into(), json!(self.expected_output));
        m.insert("line_ending".into(), json!(self.line_ending));
        m.insert("note".into(), json!(self.note));
        if self.kind != COMMAND_KIND {
            m.insert("kind".into(), json!(self.kind));
        }
        if !self.arg.is_empty() {
            m.insert("arg".into(), json!(self.arg));
        }
        if !self.until.is_empty() {
            m.insert("until".into(), json!(self.until));
        }
        if self.idle_ms != 0 {
            m.insert("idle_ms".into(), json!(self.idle_ms));
        }
        if self.timeout_ms != 0 {
            m.insert("timeout_ms".into(), json!(self.timeout_ms));
        }
        if self.on_timeout != "fail" {
            m.insert("on_timeout".into(), json!(self.on_timeout));
        }
        if !self.expects.is_empty() {
            m.insert("expects".into(), json!(self.expects));
        }
        if !self.compare {
            m.insert("compare".into(), json!(false));
        }
        if let Some(b) = self.has_baseline {
            m.insert("has_baseline".into(), json!(b));
        }
        Value::Object(m)
    }

    /// Read a step dictionary leniently, like the Python app did, with two exceptions:
    /// a JSON `null` in a text field reads as empty (not the text `"None"`), and the
    /// durations are capped at `MAX_DURATION_MS`, the limit the script parser enforces.
    pub fn from_value(data: &Value) -> Self {
        let duration = |key: &str, default: i64| -> i64 {
            match get(data, key) {
                None => default,
                Some(v) => py_int(v).map_or(default, |i| i.clamp(0, MAX_DURATION_MS)),
            }
        };
        let line_ending = match get(data, "line_ending") {
            None | Some(Value::Null) => None,
            Some(v) => Some(py_str(v)),
        };
        let mut kind = get_str_or(data, "kind", COMMAND_KIND);
        let mut arg = get_text(data, "arg", "");
        if kind != COMMAND_KIND && !CONTROL_KINDS.contains(&kind.as_str()) {
            // Written by a newer version: never send it to the board as a command.
            arg = format!("Unsupported step type '{kind}' was skipped");
            kind = "log".into();
        }
        let mut on_timeout = get_str(data, "on_timeout", "fail");
        if !ON_TIMEOUT_MODES.contains(&on_timeout.as_str()) {
            on_timeout = "fail".into();
        }
        let expects = match get(data, "expects") {
            Some(Value::Array(items)) => items.iter().filter(|v| !v.is_null()).map(py_str).collect(),
            _ => Vec::new(),
        };
        let has_baseline = match get(data, "has_baseline") {
            None | Some(Value::Null) => None,
            Some(v) => Some(truthy(v)),
        };
        Self {
            command: get_text(data, "command", ""),
            wait_ms: duration("wait_ms", DEFAULT_WAIT_MS),
            expected_output: get_text(data, "expected_output", ""),
            line_ending,
            note: get_text(data, "note", ""),
            kind,
            arg,
            until: get_text(data, "until", ""),
            idle_ms: duration("idle_ms", 0),
            timeout_ms: duration("timeout_ms", 0),
            on_timeout,
            expects,
            compare: get_bool(data, "compare", true),
            has_baseline,
        }
    }
}

impl Serialize for WorkflowStep {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for WorkflowStep {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(deserializer)?;
        if !v.is_object() {
            return Err(D::Error::custom("a workflow step must be a JSON object"));
        }
        Ok(Self::from_value(&v))
    }
}

/// A named, reusable script with an optional Known-Good baseline.
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    pub id: String,
    pub name: String,
    pub steps: Vec<WorkflowStep>,
    pub description: String,
    pub line_ending: String,
    pub known_good_log: String,
    pub baseline_captured: bool,
    pub created_at: String,
    pub updated_at: String,
    /// The script as the user last wrote it (keeps `@default` lines and layout).
    pub script_text: String,
}

impl Workflow {
    pub fn new(id: impl Into<String>, name: impl Into<String>, steps: Vec<WorkflowStep>) -> Self {
        let now = utc_now_iso();
        Self {
            id: id.into(),
            name: name.into(),
            steps,
            description: String::new(),
            line_ending: "\r\n".into(),
            known_good_log: String::new(),
            baseline_captured: false,
            created_at: now.clone(),
            updated_at: now,
            script_text: String::new(),
        }
    }

    pub fn has_baseline(&self) -> bool {
        self.baseline_captured || !self.known_good_log.is_empty() || self.steps.iter().any(|s| !s.expected_output.is_empty())
    }

    pub fn command_count(&self) -> usize {
        self.steps.iter().filter(|s| s.is_command()).count()
    }

    pub fn combined_expected_output(&self) -> String {
        self.steps.iter().map(|s| s.expected_output.as_str()).collect()
    }

    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("id".into(), json!(self.id));
        m.insert("name".into(), json!(self.name));
        m.insert("description".into(), json!(self.description));
        m.insert("line_ending".into(), json!(self.line_ending));
        m.insert("known_good_log".into(), json!(self.known_good_log));
        m.insert("baseline_captured".into(), json!(self.baseline_captured));
        m.insert("created_at".into(), json!(self.created_at));
        m.insert("updated_at".into(), json!(self.updated_at));
        m.insert("steps".into(), Value::Array(self.steps.iter().map(WorkflowStep::to_value).collect()));
        if !self.script_text.is_empty() {
            m.insert("script_text".into(), json!(self.script_text));
        }
        Value::Object(m)
    }

    pub fn from_value(data: &Value) -> Self {
        let steps = match get(data, "steps") {
            Some(Value::Array(items)) => items.iter().filter(|v| v.is_object()).map(WorkflowStep::from_value).collect(),
            _ => Vec::new(),
        };
        let now = utc_now_iso();
        Self {
            id: match get(data, "id") {
                Some(v) if truthy(v) => py_str(v),
                _ => new_id(),
            },
            name: get_str_or(data, "name", "Untitled Workflow"),
            steps,
            description: get_text(data, "description", ""),
            line_ending: get_text(data, "line_ending", "\r\n"),
            known_good_log: get_text(data, "known_good_log", ""),
            baseline_captured: get_bool(data, "baseline_captured", false),
            created_at: get_str_or(data, "created_at", &now),
            updated_at: get_str_or(data, "updated_at", &now),
            script_text: get_text(data, "script_text", ""),
        }
    }

    pub fn clone_as(&self, new_name: Option<&str>) -> Self {
        let now = utc_now_iso();
        Self {
            id: new_id(),
            name: new_name.map_or_else(|| self.name.clone(), str::to_string),
            created_at: now.clone(),
            updated_at: now,
            ..self.clone()
        }
    }
}

impl Serialize for Workflow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.to_value().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Workflow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v = Value::deserialize(deserializer)?;
        if !v.is_object() {
            return Err(D::Error::custom("a workflow must be a JSON object"));
        }
        Ok(Self::from_value(&v))
    }
}

/// Whether a command step has a captured Known-Good output to diff against.
pub fn step_has_baseline(step: &WorkflowStep, workflow: &Workflow) -> bool {
    step.has_baseline.unwrap_or_else(|| workflow.has_baseline())
}

/// Recorded interactive commands and the board's responses.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecordedSession {
    pub steps: Vec<WorkflowStep>,
    pub preamble_output: String,
    pub full_output: String,
    pub line_ending: String,
}

impl RecordedSession {
    /// A named workflow with the recording as its baseline.
    pub fn to_workflow(&self, name: &str, description: &str) -> Workflow {
        let steps: Vec<WorkflowStep> = self.steps.iter().map(|s| WorkflowStep { has_baseline: Some(true), ..s.clone() }).collect();
        let trimmed = crate::pytext::strip(name);
        let mut wf = Workflow::new(new_id(), if trimmed.is_empty() { "Recorded Workflow" } else { trimmed }, steps);
        wf.description = description.into();
        wf.line_ending = self.line_ending.clone();
        wf.known_good_log = wf.combined_expected_output();
        wf.baseline_captured = true;
        wf
    }
}

/// `json.dumps` text of a value, as the Python app wrote files.
pub fn file_text(value: &Value) -> String {
    pyjson::dumps_file(value)
}
