#![allow(dead_code)]
use std::path::PathBuf;

use comboard_core::diff::DiffOptions;
use comboard_core::workflow::{ActionKind, RunMode, RunnerAction, Workflow, WorkflowRunner};
use serde_json::{Value, json};

pub fn golden(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("golden").join(format!("{name}.json"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    serde_json::from_str(&text).expect("golden json")
}

pub fn s(v: &Value) -> &str {
    v.as_str().unwrap_or_else(|| panic!("expected string, got {v}"))
}

/// Python's `re` and fancy-regex word regex errors differently: compare messages up to
/// the pattern (`... Invalid regex "(":`) and everything else exactly.
pub fn same_message(got: &str, want: &str) -> bool {
    match want.find("Invalid regex ") {
        Some(start) => {
            let rest = &want[start..];
            let cut = rest.find("\": ").map_or(want.len(), |i| start + i + 2);
            got.starts_with(&want[..cut])
        }
        None => got == want,
    }
}

pub fn assert_error_eq(got: &Value, want: &Value, ctx: &str) {
    let (g, w) = (s(&got["message"]), s(&want["message"]));
    assert!(same_message(g, w), "{ctx}: message {g:?} != {w:?}");
    let mut got = got.clone();
    got["message"] = want["message"].clone();
    assert_eq!(&got, want, "{ctx}");
}

/// Same algorithm as the Python `Sim` in tools/gen_golden.py.
pub struct Sim {
    pub now: f64,
    pub runner: WorkflowRunner,
    entries: Vec<Value>,
    pub sent: Vec<Value>,
    pending: Vec<(f64, String)>,
    counts: std::collections::HashMap<String, i64>,
    pub messages: Vec<String>,
    pub details: Vec<String>,
    pub wakes: Vec<Option<f64>>,
}

impl Sim {
    pub fn new(entries: &Value) -> Self {
        Self {
            now: 0.0,
            runner: WorkflowRunner::new(),
            entries: entries.as_array().cloned().unwrap_or_default(),
            sent: vec![],
            pending: vec![],
            counts: Default::default(),
            messages: vec![],
            details: vec![],
            wakes: vec![],
        }
    }

    fn on_send(&mut self, action: &RunnerAction) {
        let cmd = action.command.clone();
        self.sent.push(json!([cmd, action.line_ending]));
        let n = *self.counts.get(&cmd).unwrap_or(&0);
        self.counts.insert(cmd.clone(), n + 1);
        for e in &self.entries {
            if e["cmd"] == cmd.as_str() && (e["n"].is_null() || e["n"].as_i64() == Some(n)) {
                for chunk in e["chunks"].as_array().unwrap() {
                    self.pending.push((self.now + chunk[0].as_f64().unwrap(), s(&chunk[1]).to_string()));
                }
            }
        }
        self.pending.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    }

    pub fn run(&mut self, wf: Workflow, mode: RunMode, abort_at: Option<f64>, options: DiffOptions) -> RunnerAction {
        let mut action = self.runner.start(wf, mode, options, self.now).expect("start");
        loop {
            self.messages.extend(action.messages.iter().cloned());
            if !action.detail.is_empty() && self.details.last() != Some(&action.detail) {
                self.details.push(action.detail.clone());
            }
            if action.kind == ActionKind::Send {
                self.on_send(&action);
                self.wakes.push(self.runner.next_wake_time());
            }
            if action.kind == ActionKind::Complete {
                return action;
            }
            assert!(self.now < 3600.0, "simulation did not finish");
            self.now += 0.01;
            while self.pending.first().is_some_and(|p| p.0 <= self.now) {
                let (_, text) = self.pending.remove(0);
                self.runner.feed_output(&text, self.now);
            }
            if abort_at.is_some_and(|a| self.now >= a) {
                action = self.runner.abort("Stopped by user", self.now);
                continue;
            }
            action = self.runner.tick(self.now);
        }
    }
}


/// The repository root (two levels above this crate).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..")
}
