//! Script text: display, parse, format and compile.

use std::collections::{BTreeMap, HashMap};
use std::fmt;

use serde::Serialize;
use serde_json::Value;

use super::model::*;
use crate::conditions::{Condition, parse_condition};
use crate::pytext;
use crate::seqmatch::{SequenceMatcher, Tag};

/// A script structure or syntax error. `step_index` / `line` locate it when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScriptError {
    pub message: String,
    pub step_index: Option<usize>,
    pub line: Option<usize>,
}

impl ScriptError {
    fn at_line(message: impl Into<String>, line: usize) -> Self {
        Self { message: message.into(), step_index: None, line: Some(line) }
    }
    fn at_step(message: impl Into<String>, step_index: usize) -> Self {
        Self { message: message.into(), step_index: Some(step_index), line: None }
    }
}

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ScriptError {}

/// A double-quoted string that `unquote_text` reads back exactly. Besides `\"`, every
/// line break is written as `\u{hex}` so the text stays on one script line, and so is a
/// backslash that would otherwise start `\u{`. Other backslashes stay as they are.
fn quote_text(text: &str) -> String {
    let mut out = String::from('"');
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' if chars.peek() == Some(&'u') && chars.clone().nth(1) == Some('{') => out.push_str("\\u{5c}"),
            c if pytext::is_line_break(c) => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The body of a quoted string with its escapes decoded, or None if it contains an
/// unescaped quote. The escapes are `\<quote>` and `\u{hex}` (1-6 hex digits naming a
/// character); every other backslash is literal.
fn decode_quoted(inner: &[char], q: char) -> Option<String> {
    let mut out = String::with_capacity(inner.len());
    let mut i = 0;
    while i < inner.len() {
        let c = inner[i];
        if c == q {
            return None;
        }
        if c == '\\' {
            if inner.get(i + 1) == Some(&q) {
                out.push(q);
                i += 2;
                continue;
            }
            if inner.get(i + 1) == Some(&'u') && inner.get(i + 2) == Some(&'{') {
                let digits: String = inner[i + 3..].iter().take_while(|d| d.is_ascii_hexdigit()).take(6).collect();
                let close = i + 3 + digits.len();
                let decoded = (!digits.is_empty() && inner.get(close) == Some(&'}'))
                    .then(|| u32::from_str_radix(&digits, 16).ok().and_then(char::from_u32))
                    .flatten();
                if let Some(d) = decoded {
                    out.push(d);
                    i = close + 1;
                    continue;
                }
            }
        }
        out.push(c);
        i += 1;
    }
    Some(out)
}

/// Strip one pair of surrounding quotes (decoding the escapes `quote_text` writes)
/// if the text is one quoted string.
pub fn unquote_text(text: &str) -> String {
    let t = pytext::strip(text);
    let chars: Vec<char> = t.chars().collect();
    if chars.len() >= 2 && (chars[0] == '"' || chars[0] == '\'') && chars[chars.len() - 1] == chars[0] {
        if let Some(inner) = decode_quoted(&chars[1..chars.len() - 1], chars[0]) {
            return inner;
        }
    }
    t.to_string()
}

/// Text written raw into a script line (conditions, numbers) with every line break
/// turned into a space, so it can never spill onto a second line. `compile_program`
/// rejects conditions with line breaks, so a workflow that needs this never runs.
fn one_line(text: &str) -> String {
    text.chars().map(|c| if pytext::is_line_break(c) { ' ' } else { c }).collect()
}

/// Quote a `@log`/`@fail` message only when needed to round-trip it exactly.
fn message_text(text: &str) -> String {
    let starts_quoted = text.starts_with('"') || text.starts_with('\'');
    if text != pytext::strip(text) || text.contains(pytext::is_line_break) || (starts_quoted && unquote_text(text) != text) {
        quote_text(text)
    } else {
        text.to_string()
    }
}

/// The letter of `@ctrl <letter>` for a one-character control command.
pub(super) fn ctrl_letter(command: &str) -> Option<char> {
    let mut it = command.chars();
    match (it.next(), it.next()) {
        (Some(c), None) if (0..=31).contains(&(c as u32)) => char::from_u32(c as u32 + 64).map(|l| l.to_ascii_lowercase()),
        _ => None,
    }
}

fn command_needs_send(command: &str) -> bool {
    if command.is_empty() || command != pytext::lstrip(command) {
        return true;
    }
    if command.starts_with('@') || command.starts_with('#') {
        return true;
    }
    command.chars().any(|c| ((c as u32) < 32 && c != '\t') || pytext::is_line_break(c))
}

/// One-line script form of a step (the command, or the `@directive`).
pub fn step_display_text(step: &WorkflowStep) -> String {
    if step.is_command() {
        if let Some(letter) = ctrl_letter(&step.command) {
            if step.line_ending.as_deref() == Some("") {
                return format!("@ctrl {letter}");
            }
        }
        if command_needs_send(&step.command) {
            return format!("@send {}", quote_text(&step.command));
        }
        return step.command.clone();
    }
    match step.kind.as_str() {
        "else" | "end" | "break" | "stop" => format!("@{}", step.kind),
        "log" | "fail" => pytext::rstrip(&format!("@{} {}", step.kind, message_text(&step.arg))).to_string(),
        _ => pytext::rstrip(&format!("@{} {}", step.kind, one_line(&step.arg))).to_string(),
    }
}

pub fn fmt_ms(ms: i64) -> String {
    if ms >= 1000 && ms % 1000 == 0 {
        format!("{}s", ms / 1000)
    } else if ms >= 1000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        format!("{ms}ms")
    }
}

/// Short description of how a step decides it's finished (Steps table "Wait" column).
pub fn describe_wait(step: &WorkflowStep) -> String {
    if !step.is_command() {
        if step.kind == "sleep" {
            return match pytext::parse_int(&step.arg) {
                Some(ms) => format!("sleep {}", fmt_ms(ms)),
                None => "sleep".into(),
            };
        }
        return String::new();
    }
    if !step.uses_smart_wait() {
        return step.wait_ms.to_string();
    }
    let mut parts = Vec::new();
    if !step.until.is_empty() {
        parts.push("until".to_string());
    }
    if step.idle_ms != 0 {
        parts.push(format!("idle {}", fmt_ms(step.idle_ms)));
    }
    parts.push(format!("≤{}", fmt_ms(step.effective_timeout_ms())));
    parts.join(" ")
}

pub fn describe_wait_long(step: &WorkflowStep) -> String {
    if !step.is_command() {
        return describe_wait(step);
    }
    if !step.uses_smart_wait() {
        return format!("fixed wait {} ms", step.wait_ms);
    }
    let mut parts = Vec::new();
    if !step.until.is_empty() {
        parts.push(format!("until {}", step.until));
    }
    if step.idle_ms != 0 {
        parts.push(format!("quiet for {} ms", step.idle_ms));
    }
    format!("{}, timeout {} ms", parts.join(" and "), step.effective_timeout_ms())
}

/// Compiled jump tables for a step list.
#[derive(Debug, Clone, Default)]
pub struct Program {
    /// if/elif -> next elif/else/end when the condition is false
    pub next_branch: BTreeMap<usize, usize>,
    /// elif/else -> @end of its if-chain (when falling into it)
    pub chain_end: BTreeMap<usize, usize>,
    /// repeat -> its @end
    pub loop_end: BTreeMap<usize, usize>,
    /// @end of a repeat -> the repeat
    pub loop_start: BTreeMap<usize, usize>,
    /// break -> @end of the innermost repeat
    pub break_target: BTreeMap<usize, usize>,
    /// if/elif -> parsed condition
    pub conditions: HashMap<usize, Condition>,
    /// command -> parsed @until
    pub until: HashMap<usize, Condition>,
    /// command -> parsed @expect list
    pub expects: HashMap<usize, Vec<Condition>>,
    /// repeat count / sleep ms
    pub numbers: BTreeMap<usize, i64>,
}

fn parse_cond(text: &str, idx: usize, what: &str) -> Result<Condition, ScriptError> {
    if text.contains(pytext::is_line_break) {
        // A script line cannot hold one, so such a step could not be shown or edited as a script.
        return Err(ScriptError::at_step(format!("{what}: a condition cannot contain a line break."), idx));
    }
    parse_condition(text).map_err(|e| ScriptError::at_step(format!("{what}: {e}"), idx))
}

fn parse_nonneg_int(text: &str, idx: usize, what: &str, maximum: i64) -> Result<i64, ScriptError> {
    let val = pytext::parse_int(text).ok_or_else(|| ScriptError::at_step(format!("{what} needs a whole number, got '{text}'."), idx))?;
    if val < 0 {
        return Err(ScriptError::at_step(format!("{what} cannot be negative."), idx));
    }
    if val > maximum {
        return Err(ScriptError::at_step(format!("{what} is too large (max {maximum})."), idx));
    }
    Ok(val)
}

enum Block {
    If { open: usize, branches: Vec<usize>, seen_else: bool },
    Repeat { open: usize, breaks: Vec<usize> },
}

/// Validate block structure and conditions, returning jump tables.
pub fn compile_program(steps: &[WorkflowStep]) -> Result<Program, ScriptError> {
    let mut p = Program::default();
    let mut stack: Vec<Block> = Vec::new();
    for (idx, step) in steps.iter().enumerate() {
        match step.kind.as_str() {
            COMMAND_KIND => {
                if !step.until.is_empty() {
                    let cond = parse_cond(&step.until, idx, "@until")?;
                    if cond.uses_status_terms() {
                        return Err(ScriptError::at_step(
                            "@until can only look for text (timeout/empty make no sense while waiting).",
                            idx,
                        ));
                    }
                    p.until.insert(idx, cond);
                }
                if !step.expects.is_empty() {
                    let conds = step.expects.iter().map(|e| parse_cond(e, idx, "@expect")).collect::<Result<Vec<_>, _>>()?;
                    p.expects.insert(idx, conds);
                }
                if !ON_TIMEOUT_MODES.contains(&step.on_timeout.as_str()) {
                    return Err(ScriptError::at_step(format!("@on_timeout must be one of: {}.", ON_TIMEOUT_MODES.join(", ")), idx));
                }
                // Same cap as the script parser, for steps that were not parsed from a script.
                for (what, ms) in [("wait", step.wait_ms), ("idle", step.idle_ms), ("timeout", step.timeout_ms)] {
                    if ms > MAX_DURATION_MS {
                        return Err(ScriptError::at_step(format!("{what} duration is too large (max 24 hours)."), idx));
                    }
                }
            }
            "if" => {
                p.conditions.insert(idx, parse_cond(&step.arg, idx, "@if")?);
                stack.push(Block::If { open: idx, branches: vec![idx], seen_else: false });
            }
            kind @ ("elif" | "else") => {
                let Some(Block::If { branches, seen_else, .. }) = stack.last_mut() else {
                    let where_ = if stack.is_empty() { "" } else { " (inside a @repeat — close it with @end first)" };
                    return Err(ScriptError::at_step(format!("@{kind} without a matching @if{where_}."), idx));
                };
                if *seen_else {
                    return Err(ScriptError::at_step(format!("@{kind} cannot come after @else in the same @if block."), idx));
                }
                if kind == "elif" {
                    p.conditions.insert(idx, parse_cond(&step.arg, idx, "@elif")?);
                } else {
                    *seen_else = true;
                }
                branches.push(idx);
            }
            "end" => match stack.pop() {
                None => return Err(ScriptError::at_step("@end without a matching @if or @repeat.", idx)),
                Some(Block::If { branches, .. }) => {
                    for (i, &b) in branches.iter().enumerate() {
                        if p.conditions.contains_key(&b) {
                            p.next_branch.insert(b, branches.get(i + 1).copied().unwrap_or(idx));
                        }
                        if i > 0 {
                            p.chain_end.insert(b, idx);
                        }
                    }
                }
                Some(Block::Repeat { open, breaks }) => {
                    p.loop_end.insert(open, idx);
                    p.loop_start.insert(idx, open);
                    for b in breaks {
                        p.break_target.insert(b, idx);
                    }
                }
            },
            "repeat" => {
                p.numbers.insert(idx, parse_nonneg_int(&step.arg, idx, "@repeat", MAX_REPEAT_COUNT)?);
                stack.push(Block::Repeat { open: idx, breaks: Vec::new() });
            }
            "break" => {
                let target = stack.iter_mut().rev().find_map(|b| match b {
                    Block::Repeat { breaks, .. } => Some(breaks),
                    Block::If { .. } => None,
                });
                match target {
                    Some(breaks) => breaks.push(idx),
                    None => return Err(ScriptError::at_step("@break can only be used inside a @repeat block.", idx)),
                }
            }
            "sleep" => {
                p.numbers.insert(idx, parse_nonneg_int(&step.arg, idx, "@sleep", MAX_DURATION_MS)?);
            }
            _ => {}
        }
    }
    if let Some(top) = stack.last() {
        let (kind, open) = match top {
            Block::If { open, .. } => ("if", *open),
            Block::Repeat { open, .. } => ("repeat", *open),
        };
        return Err(ScriptError::at_step(format!("@{kind} is never closed — add an @end line after its block."), open));
    }
    Ok(p)
}

const STEP_MODIFIERS: [&str; 8] = ["wait", "until", "idle", "timeout", "on_timeout", "expect", "nocompare", "compare"];
const WAIT_MODE_DIRECTIVES: [&str; 3] = ["wait", "until", "idle"];

#[derive(Debug, Clone)]
struct Defaults {
    wait_ms: i64,
    until: String,
    idle_ms: i64,
    timeout_ms: i64,
    on_timeout: String,
    compare: bool,
}

/// Parse a duration: milliseconds, or with an `ms` / `s` / `m` suffix.
fn parse_ms(value: &str, lineno: usize, what: &str) -> Result<i64, ScriptError> {
    let shown = pytext::strip(value).to_string();
    let mut text = shown.to_lowercase();
    let mut mult = 1.0;
    for (suffix, factor) in [("ms", 1.0), ("s", 1000.0), ("m", 60000.0)] {
        if let Some(head) = text.strip_suffix(suffix) {
            if pytext::is_digit_str(&pytext::strip(head).replacen('.', "", 1)) {
                text = pytext::strip(head).to_string();
                mult = factor;
                break;
            }
        }
    }
    let invalid = || {
        ScriptError::at_line(
            format!("invalid {what} duration '{shown}' (use milliseconds, e.g. 1500, or 2s / 1m)."),
            lineno,
        )
    };
    let val = pytext::parse_float(&text).ok_or_else(invalid)? * mult;
    if val < 0.0 || val.is_nan() {
        return Err(invalid());
    }
    if val > MAX_DURATION_MS as f64 {
        return Err(ScriptError::at_line(format!("{what} duration is too large (max 24 hours)."), lineno));
    }
    Ok(pytext::round_half_even(val))
}

fn check_condition_line(text: &str, lineno: usize, what: &str) -> Result<String, ScriptError> {
    let cond = parse_condition(text).map_err(|e| ScriptError::at_line(format!("{what}: {e}"), lineno))?;
    if what == "@until" && cond.uses_status_terms() {
        return Err(ScriptError::at_line(
            "@until can only look for text (timeout/empty make no sense while waiting).",
            lineno,
        ));
    }
    Ok(cond.source)
}

/// `@name rest` → (lowercase name, stripped rest), or None if '@' isn't followed by a name.
fn match_directive(stripped: &str) -> Option<(String, String)> {
    let body = stripped.strip_prefix('@')?;
    let name_len = body.bytes().take_while(|b| b.is_ascii_alphabetic() || *b == b'_').count();
    if name_len == 0 {
        return None;
    }
    let (name, tail) = body.split_at(name_len);
    if tail.is_empty() {
        return Some((name.to_lowercase(), String::new()));
    }
    let first = tail.chars().next()?;
    if !pytext::is_space(first) {
        return None;
    }
    Some((name.to_lowercase(), pytext::strip(tail).to_string()))
}

struct Parser {
    steps: Vec<WorkflowStep>,
    step_lines: Vec<usize>,
    defaults: Defaults,
    pending_note: String,
    cur: Option<usize>,
    cur_explicit: Vec<&'static str>,
    cur_defaults: Option<Defaults>,
    cur_lines: HashMap<&'static str, usize>,
}

impl Parser {
    fn explicit(&self, key: &str) -> bool {
        self.cur_explicit.contains(&key)
    }

    fn finalize(&mut self) -> Result<(), ScriptError> {
        let (Some(ci), Some(d)) = (self.cur, self.cur_defaults.clone()) else {
            return Ok(());
        };
        let has_wait_mode = WAIT_MODE_DIRECTIVES.iter().any(|k| self.explicit(k));
        let explicit_timeout = self.explicit("timeout");
        let explicit_on_timeout = self.explicit("on_timeout");
        let explicit_compare = self.explicit("compare");
        let cur = &mut self.steps[ci];
        if !has_wait_mode {
            if !d.until.is_empty() || d.idle_ms != 0 {
                cur.until = d.until.clone();
                cur.idle_ms = d.idle_ms;
            } else {
                cur.wait_ms = d.wait_ms;
            }
        }
        let smart = !cur.until.is_empty() || cur.idle_ms > 0;
        if smart && !explicit_timeout && d.timeout_ms != 0 {
            cur.timeout_ms = d.timeout_ms;
        }
        if smart && !explicit_on_timeout {
            cur.on_timeout = d.on_timeout.clone();
        }
        if !explicit_compare {
            cur.compare = d.compare;
        }
        if self.explicit("wait") && (self.explicit("until") || self.explicit("idle")) {
            let line = ["wait", "until", "idle"].iter().map(|k| self.cur_lines.get(k).copied().unwrap_or(0)).max().unwrap_or(0);
            return Err(ScriptError::at_line(
                "@wait cannot be combined with @until/@idle on the same command (use @timeout to cap @until/@idle instead).",
                line,
            ));
        }
        if !smart {
            for key in ["timeout", "on_timeout"] {
                if self.explicit(key) {
                    return Err(ScriptError::at_line(
                        format!("@{key} only applies to a command that uses @until or @idle."),
                        self.cur_lines[key],
                    ));
                }
            }
        }
        self.cur = None;
        self.cur_explicit.clear();
        self.cur_defaults = None;
        self.cur_lines.clear();
        Ok(())
    }

    fn add_step(&mut self, mut step: WorkflowStep, lineno: usize, is_cmd: bool) -> Result<(), ScriptError> {
        self.finalize()?;
        step.note = std::mem::take(&mut self.pending_note);
        self.steps.push(step);
        self.step_lines.push(lineno);
        if is_cmd {
            self.cur = Some(self.steps.len() - 1);
            self.cur_explicit.clear();
            self.cur_defaults = Some(self.defaults.clone());
        }
        Ok(())
    }

    fn line(&mut self, lineno: usize, raw_line: &str, stripped: &str, name: &str, rest: &str, is_directive: bool) -> Result<bool, ScriptError> {
        if !is_directive {
            let command = pytext::lstrip(raw_line.trim_end_matches(['\r', '\n'])).to_string();
            let wait = self.defaults.wait_ms;
            self.add_step(WorkflowStep { command, wait_ms: wait, ..WorkflowStep::default() }, lineno, true)?;
            return Ok(true);
        }
        if let Some(&modifier) = STEP_MODIFIERS.iter().find(|m| **m == name) {
            if modifier == "wait" && self.steps.is_empty() && self.cur.is_none() {
                // Legacy: @wait before any command sets the default wait.
                if rest.is_empty() {
                    return Err(ScriptError::at_line("expected '@wait <milliseconds>'.", lineno));
                }
                self.defaults.wait_ms = parse_ms(rest, lineno, "wait")?;
                return Ok(true);
            }
            let Some(ci) = self.cur else {
                let hint = if modifier == "wait" {
                    " To pause without sending anything, use @sleep <ms>."
                } else {
                    " To set it for all following commands, use @default."
                };
                return Err(ScriptError::at_line(format!("@{modifier} must come right after a command (it changes that command).{hint}"), lineno));
            };
            if modifier == "nocompare" || modifier == "compare" {
                if !rest.is_empty() {
                    return Err(ScriptError::at_line(format!("@{modifier} takes no value."), lineno));
                }
                self.steps[ci].compare = modifier == "compare";
                if !self.explicit("compare") {
                    self.cur_explicit.push("compare");
                }
                return Ok(true);
            }
            if modifier == "expect" {
                let cond = check_condition_line(rest, lineno, "@expect")?;
                self.steps[ci].expects.push(cond);
                return Ok(true);
            }
            if rest.is_empty() {
                let example = match modifier {
                    "wait" => "@wait 1000",
                    "until" => "@until \"Done\"",
                    "idle" => "@idle 300",
                    "timeout" => "@timeout 60000",
                    _ => "@on_timeout continue",
                };
                return Err(ScriptError::at_line(format!("@{modifier} needs a value, e.g. {example}"), lineno));
            }
            if self.explicit(modifier) {
                return Err(ScriptError::at_line(format!("@{modifier} is set twice for the same command."), lineno));
            }
            self.cur_explicit.push(modifier);
            self.cur_lines.insert(modifier, lineno);
            match modifier {
                "wait" => self.steps[ci].wait_ms = parse_ms(rest, lineno, "wait")?,
                "until" => self.steps[ci].until = check_condition_line(rest, lineno, "@until")?,
                "idle" => {
                    let v = parse_ms(rest, lineno, "idle")?;
                    self.steps[ci].idle_ms = v;
                    if v == 0 {
                        return Err(ScriptError::at_line("@idle must be greater than 0.", lineno));
                    }
                }
                "timeout" => {
                    let v = parse_ms(rest, lineno, "timeout")?;
                    self.steps[ci].timeout_ms = v;
                    if v == 0 {
                        return Err(ScriptError::at_line("@timeout must be greater than 0.", lineno));
                    }
                }
                _ => {
                    let mut mode = rest.to_lowercase();
                    if mode == "abort" {
                        mode = "stop".into();
                    }
                    if !ON_TIMEOUT_MODES.contains(&mode.as_str()) {
                        return Err(ScriptError::at_line(format!("@on_timeout must be one of: {}.", ON_TIMEOUT_MODES.join(", ")), lineno));
                    }
                    self.steps[ci].on_timeout = mode;
                }
            }
            return Ok(true);
        }

        match name {
            "default" => {
                self.finalize()?;
                let Some(key) = pytext::split_ws(rest).first().map(|k| k.to_lowercase()) else {
                    return Err(ScriptError::at_line(
                        "@default needs a setting, e.g. @default until \"> \"  or  @default timeout 5000",
                        lineno,
                    ));
                };
                let after_key = pytext::lstrip(rest).trim_start_matches(|c: char| !pytext::is_space(c));
                let value = pytext::strip(after_key).to_string();
                if key == "nocompare" {
                    self.defaults.compare = false;
                    return Ok(true);
                }
                if value.is_empty() {
                    return Err(ScriptError::at_line(format!("@default {key} needs a value."), lineno));
                }
                let lower = value.to_lowercase();
                let off = lower == "off" || lower == "none";
                match key.as_str() {
                    "wait" => {
                        self.defaults.wait_ms = parse_ms(&value, lineno, "wait")?;
                        self.defaults.until.clear();
                        self.defaults.idle_ms = 0;
                    }
                    "until" => self.defaults.until = if off { String::new() } else { check_condition_line(&value, lineno, "@until")? },
                    "idle" => self.defaults.idle_ms = if off { 0 } else { parse_ms(&value, lineno, "idle")? },
                    "timeout" => self.defaults.timeout_ms = if off { 0 } else { parse_ms(&value, lineno, "timeout")? },
                    "on_timeout" => {
                        let mode = if lower == "abort" { "stop".to_string() } else { lower };
                        if !ON_TIMEOUT_MODES.contains(&mode.as_str()) {
                            return Err(ScriptError::at_line(
                                format!("@default on_timeout must be one of: {}.", ON_TIMEOUT_MODES.join(", ")),
                                lineno,
                            ));
                        }
                        self.defaults.on_timeout = mode;
                    }
                    "compare" => {
                        if !["on", "off", "yes", "no", "true", "false"].contains(&lower.as_str()) {
                            return Err(ScriptError::at_line("@default compare must be 'on' or 'off'.", lineno));
                        }
                        self.defaults.compare = ["on", "yes", "true"].contains(&lower.as_str());
                    }
                    _ => {
                        return Err(ScriptError::at_line(
                            format!("unknown @default setting '{key}'. Use one of: wait, until, idle, timeout, on_timeout, compare."),
                            lineno,
                        ));
                    }
                }
                Ok(true)
            }
            "send" => {
                let text = if rest.is_empty() { String::new() } else { unquote_text(rest) };
                let wait = self.defaults.wait_ms;
                self.add_step(WorkflowStep { command: text, wait_ms: wait, ..WorkflowStep::default() }, lineno, true)?;
                Ok(true)
            }
            "ctrl" => {
                let key = pytext::strip(rest);
                let mut chars = key.chars();
                let letter = match (chars.next(), chars.next()) {
                    (Some(c), None) => {
                        let up: Vec<char> = c.to_uppercase().collect();
                        (up.len() == 1 && ('@'..='_').contains(&up[0])).then_some(up[0])
                    }
                    _ => None,
                };
                let Some(up) = letter else {
                    return Err(ScriptError::at_line("@ctrl needs one letter, e.g. @ctrl c  (sends Ctrl+C).", lineno));
                };
                let code = char::from_u32(up as u32 - 64).expect("control char").to_string();
                let wait = self.defaults.wait_ms;
                self.add_step(
                    WorkflowStep { command: code, wait_ms: wait, line_ending: Some(String::new()), ..WorkflowStep::default() },
                    lineno,
                    true,
                )?;
                Ok(true)
            }
            "if" | "elif" => {
                let cond = check_condition_line(rest, lineno, &format!("@{name}"))?;
                self.add_step(WorkflowStep::control(name, cond), lineno, false)?;
                Ok(true)
            }
            "else" | "end" | "break" | "stop" => {
                if !rest.is_empty() {
                    return Err(ScriptError::at_line(format!("@{name} takes no value."), lineno));
                }
                self.add_step(WorkflowStep::control(name, ""), lineno, false)?;
                Ok(true)
            }
            "endif" | "endrepeat" => {
                self.add_step(WorkflowStep::control("end", ""), lineno, false)?;
                Ok(true)
            }
            "repeat" => {
                if rest.is_empty() {
                    return Err(ScriptError::at_line("@repeat needs a count, e.g. @repeat 10", lineno));
                }
                let count = pytext::parse_int(rest).filter(|c| (0..=MAX_REPEAT_COUNT).contains(c)).ok_or_else(|| {
                    ScriptError::at_line(format!("@repeat needs a whole number between 0 and {MAX_REPEAT_COUNT}."), lineno)
                })?;
                self.add_step(WorkflowStep::control("repeat", count.to_string()), lineno, false)?;
                Ok(true)
            }
            "sleep" => {
                if rest.is_empty() {
                    return Err(ScriptError::at_line("@sleep needs a duration, e.g. @sleep 2000", lineno));
                }
                let ms = parse_ms(rest, lineno, "sleep")?;
                self.add_step(WorkflowStep::control("sleep", ms.to_string()), lineno, false)?;
                Ok(true)
            }
            "log" | "echo" => {
                self.add_step(WorkflowStep::control("log", unquote_text(rest)), lineno, false)?;
                Ok(true)
            }
            "fail" => {
                let msg = unquote_text(rest);
                let msg = if msg.is_empty() { "Failed by script".to_string() } else { msg };
                self.add_step(WorkflowStep::control("fail", msg), lineno, false)?;
                Ok(true)
            }
            _ => {
                let _ = stripped;
                Ok(false)
            }
        }
    }
}

/// Parse a plain-text script into steps. See `.claude/skills/board-scripting/SKILL.md`.
pub fn parse_script_text(script_text: &str, default_wait_ms: i64, validate_blocks: bool) -> Result<Vec<WorkflowStep>, ScriptError> {
    let mut p = Parser {
        steps: Vec::new(),
        step_lines: Vec::new(),
        defaults: Defaults {
            wait_ms: default_wait_ms.max(0),
            until: String::new(),
            idle_ms: 0,
            timeout_ms: 0,
            on_timeout: "fail".into(),
            compare: true,
        },
        pending_note: String::new(),
        cur: None,
        cur_explicit: Vec::new(),
        cur_defaults: None,
        cur_lines: HashMap::new(),
    };
    for (i, raw_line) in pytext::splitlines(script_text).into_iter().enumerate() {
        let lineno = i + 1;
        let stripped = pytext::strip(raw_line);
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with('#') {
            let note = pytext::strip(stripped.trim_start_matches('#'));
            p.pending_note = if p.pending_note.is_empty() { note.to_string() } else { format!("{}; {note}", p.pending_note) };
            continue;
        }
        let directive = if stripped.starts_with('@') { match_directive(stripped) } else { None };
        if stripped.starts_with('@') && directive.is_none() {
            return Err(ScriptError::at_line(
                format!(
                    "Line {lineno}: '@' must be followed by a directive name. To send text that starts with '@' to the board, write: @send \"@text\""
                ),
                lineno,
            ));
        }
        let (name, rest) = directive.clone().unwrap_or_default();
        match p.line(lineno, raw_line, stripped, &name, &rest, directive.is_some()) {
            Ok(true) => {}
            Ok(false) => {
                return Err(ScriptError::at_line(
                    format!(
                        "Line {lineno}: unknown directive '@{name}'. To send text that starts with '@' to the board, write: @send \"{stripped}\""
                    ),
                    lineno,
                ));
            }
            Err(e) => {
                let line = e.line.unwrap_or(lineno);
                return Err(ScriptError::at_line(format!("Line {line}: {}", e.message), line));
            }
        }
    }
    if let Err(e) = p.finalize() {
        let line = e.line.unwrap_or(0);
        return Err(ScriptError::at_line(format!("Line {line}: {}", e.message), line));
    }
    if validate_blocks {
        if let Err(e) = compile_program(&p.steps) {
            let line = e.step_index.map(|i| p.step_lines[i]);
            let prefix = line.map_or_else(String::new, |l| format!("Line {l}: "));
            return Err(ScriptError { message: format!("{prefix}{}", e.message), step_index: e.step_index, line });
        }
    }
    Ok(p.steps)
}

/// Parse with the default wait and block validation (the common case).
pub fn parse_script(script_text: &str) -> Result<Vec<WorkflowStep>, ScriptError> {
    parse_script_text(script_text, DEFAULT_WAIT_MS, true)
}

/// Format steps back into editable script text (round-trips through the parser).
pub fn format_script_text(steps: &[WorkflowStep], default_wait_ms: i64) -> String {
    let mut lines = Vec::new();
    let mut depth = 0usize;
    for step in steps {
        if matches!(step.kind.as_str(), "elif" | "else" | "end") {
            depth = depth.saturating_sub(1);
        }
        let indent = "  ".repeat(depth);
        if !step.note.is_empty() {
            // Every line break starts a new comment line, so a note never becomes a command.
            for part in step.note.split(pytext::is_line_break).filter(|l| !l.is_empty()).flat_map(|l| l.split("; ")) {
                lines.push(format!("{indent}# {part}"));
            }
        }
        lines.push(format!("{indent}{}", step_display_text(step)));
        if step.is_command() {
            if step.uses_smart_wait() {
                if !step.until.is_empty() {
                    lines.push(format!("{indent}@until {}", one_line(&step.until)));
                }
                if step.idle_ms != 0 {
                    lines.push(format!("{indent}@idle {}", step.idle_ms));
                }
                if step.timeout_ms != 0 {
                    lines.push(format!("{indent}@timeout {}", step.timeout_ms));
                }
                if step.on_timeout != "fail" {
                    lines.push(format!("{indent}@on_timeout {}", step.on_timeout));
                }
            } else if step.wait_ms != default_wait_ms {
                lines.push(format!("{indent}@wait {}", step.wait_ms));
            }
            for exp in &step.expects {
                lines.push(format!("{indent}@expect {}", one_line(exp)));
            }
            if !step.compare {
                lines.push(format!("{indent}@nocompare"));
            }
        }
        if matches!(step.kind.as_str(), "if" | "elif" | "else" | "repeat") {
            depth += 1;
        }
    }
    if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" }
}

/// Indentation depth of each step (tolerates broken block structure).
pub fn step_depths(steps: &[WorkflowStep]) -> Vec<usize> {
    let mut depths = Vec::with_capacity(steps.len());
    let mut depth = 0usize;
    for step in steps {
        if matches!(step.kind.as_str(), "elif" | "else" | "end") {
            depth = depth.saturating_sub(1);
        }
        depths.push(depth);
        if matches!(step.kind.as_str(), "if" | "elif" | "else" | "repeat") {
            depth += 1;
        }
    }
    depths
}

/// What the script text of a step says about it: everything but the baseline, and of the
/// line ending only whether the command is sent with none at all. The script shows that
/// (`@ctrl c`), and a plain command line never means it, so a step that would silently be sent
/// without Enter does not match a script that shows it as a plain command. This is the one
/// deliberate gap in the `format_script_text` round trip: a plain (non-control) command pinned
/// to `line_ending: ""` (left by older recordings) has no script form, so
/// `script_matches_steps(&format_script_text(steps, ..), steps)` is false for it.
fn signature(step: &WorkflowStep) -> Value {
    let mut v = step.to_value();
    if let Some(m) = v.as_object_mut() {
        for key in ["expected_output", "has_baseline", "line_ending"] {
            m.shift_remove(key);
        }
        if step.line_ending.as_deref() == Some("") {
            m.insert("no_line_ending".into(), Value::Bool(true));
        }
    }
    v
}

/// True if `script_text` parses to exactly `steps` (ignoring baselines).
pub fn script_matches_steps(script_text: &str, steps: &[WorkflowStep]) -> bool {
    match parse_script(script_text) {
        Ok(parsed) => same_steps_ignoring_baselines(&parsed, steps),
        Err(_) => false,
    }
}

/// True if both step lists are the same script, ignoring baselines (as [`script_matches_steps`]).
pub fn same_steps_ignoring_baselines(a: &[WorkflowStep], b: &[WorkflowStep]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| signature(x) == signature(y))
}

/// Copy expected outputs from old steps onto edited steps whose command is unchanged.
///
/// Commands are aligned by sequence (not index), so inserting an `@if` block or a new
/// command does not shift baselines onto the wrong steps. Commands that are new in the
/// edited script get `has_baseline = false` until "Run on Good" captures one.
pub fn carry_over_baselines(old_steps: &[WorkflowStep], new_steps: &mut [WorkflowStep]) {
    let key = |s: &WorkflowStep| (s.kind.clone(), if s.is_command() { s.command.clone() } else { String::new() });
    let old_idx: Vec<usize> = (0..old_steps.len()).filter(|&i| old_steps[i].is_command()).collect();
    let new_idx: Vec<usize> = (0..new_steps.len()).filter(|&i| new_steps[i].is_command()).collect();
    let a: Vec<_> = old_idx.iter().map(|&i| key(&old_steps[i])).collect();
    let b: Vec<_> = new_idx.iter().map(|&i| key(&new_steps[i])).collect();
    for &j in &new_idx {
        new_steps[j].has_baseline = Some(false);
    }
    let sm = SequenceMatcher::new(&a, &b, false);
    for op in sm.opcodes() {
        if op.tag != Tag::Equal {
            continue;
        }
        for (oi, nj) in (op.i1..op.i2).zip(op.j1..op.j2) {
            let old = &old_steps[old_idx[oi]];
            let new = &mut new_steps[new_idx[nj]];
            new.expected_output = old.expected_output.clone();
            new.has_baseline = old.has_baseline;
            // A step the script shows as a plain command must not inherit "send no line
            // ending" (an edited `@ctrl` step, or one pinned that way): `@ctrl` sets it itself.
            if new.line_ending.is_none() && old.line_ending.as_deref() != Some("") {
                new.line_ending = old.line_ending.clone();
            }
        }
    }
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// e.g. "12 commands, 2 smart waits, 2 @if blocks, 1 @repeat loop".
pub fn summarize_steps(steps: &[WorkflowStep]) -> String {
    let cmds = steps.iter().filter(|s| s.is_command()).count();
    let ifs = steps.iter().filter(|s| s.kind == "if").count();
    let loops = steps.iter().filter(|s| s.kind == "repeat").count();
    let smart = steps.iter().filter(|s| s.uses_smart_wait()).count();
    let mut parts = vec![plural(cmds, "command")];
    if smart > 0 {
        parts.push(plural(smart, "smart wait"));
    }
    if ifs > 0 {
        parts.push(plural(ifs, "@if block"));
    }
    if loops > 0 {
        parts.push(plural(loops, "@repeat loop"));
    }
    parts.join(", ")
}
