//! JSON text identical to Python's `json.dumps`, and Python's `str()` / `bool()` /
//! `int()` applied to JSON values.
//!
//! Workflow and settings files are written in exactly the format the original
//! Python app wrote (`indent=2`, ASCII-only), so files can move between versions
//! and diff cleanly in version control.

use serde_json::Value;

use crate::pytext;

/// `json.dumps(value, indent=indent, ensure_ascii=ensure_ascii)`; `indent=None` gives the compact form.
pub fn dumps(value: &Value, indent: Option<usize>, ensure_ascii: bool) -> String {
    let mut out = String::new();
    write_value(&mut out, value, indent, 0, ensure_ascii);
    out
}

/// `json.dumps(value, indent=2)` as Python writes workflow and settings files.
pub fn dumps_file(value: &Value) -> String {
    dumps(value, Some(2), true)
}

fn write_value(out: &mut String, value: &Value, indent: Option<usize>, level: usize, ascii: bool) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if let Some(f) = n.as_f64().filter(|_| n.is_f64()) {
                out.push_str(&pytext::float_repr(f));
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => write_string(out, s, ascii),
        Value::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                newline(out, indent, level + 1);
                write_value(out, item, indent, level + 1, ascii);
            }
            newline(out, indent, level);
            out.push(']');
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (k, v)) in map.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                newline(out, indent, level + 1);
                write_string(out, k, ascii);
                out.push_str(": ");
                write_value(out, v, indent, level + 1, ascii);
            }
            newline(out, indent, level);
            out.push('}');
        }
    }
}

fn newline(out: &mut String, indent: Option<usize>, level: usize) {
    if let Some(n) = indent {
        out.push('\n');
        out.extend(std::iter::repeat_n(' ', n * level));
    }
}

/// A JSON string literal with Python's escaping.
pub fn write_string(out: &mut String, s: &str, ascii: bool) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c if ascii && (c as u32) > 0x7E => {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{unit:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `str(value)` for a JSON value.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

/// `repr(value)` for a JSON value (Python's literal syntax).
pub fn py_repr(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(b) => if *b { "True" } else { "False" }.into(),
        Value::Number(n) => match n.as_i64().or_else(|| n.as_u64().map(|u| u as i64)) {
            Some(i) if !n.is_f64() => i.to_string(),
            _ => pytext::float_repr(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => pytext::repr(s),
        Value::Array(items) => format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => format!(
            "{{{}}}",
            map.iter().map(|(k, v)| format!("{}: {}", pytext::repr(k), py_repr(v))).collect::<Vec<_>>().join(", ")
        ),
    }
}

/// `bool(value)` (Python truthiness).
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// `int(value)`; None where Python raises TypeError / ValueError / OverflowError.
pub fn py_int(value: &Value) -> Option<i64> {
    match value {
        Value::Bool(b) => Some(i64::from(*b)),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Some(i)
            } else if let Some(u) = n.as_u64() {
                Some(i64::try_from(u).unwrap_or(i64::MAX))
            } else {
                n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)
            }
        }
        Value::String(s) => pytext::parse_int(s),
        _ => None,
    }
}

/// `data.get(key)`, treating an absent key and the default alike.
pub fn get<'a>(data: &'a Value, key: &str) -> Option<&'a Value> {
    data.as_object().and_then(|m| m.get(key))
}

/// `str(data.get(key, default))`.
pub fn get_str(data: &Value, key: &str, default: &str) -> String {
    get(data, key).map_or_else(|| default.to_string(), py_str)
}

/// Like `get_str`, but a JSON `null` counts as a missing key. Use it for text fields
/// (commands, baselines, notes), where Python's `str(None)` would turn the null into
/// the literal text `"None"`.
pub fn get_text(data: &Value, key: &str, default: &str) -> String {
    match get(data, key) {
        None | Some(Value::Null) => default.to_string(),
        Some(v) => py_str(v),
    }
}

/// `str(data.get(key) or default)`.
pub fn get_str_or(data: &Value, key: &str, default: &str) -> String {
    match get(data, key) {
        Some(v) if truthy(v) => py_str(v),
        _ => default.to_string(),
    }
}

/// `bool(data.get(key, default))`.
pub fn get_bool(data: &Value, key: &str, default: bool) -> bool {
    get(data, key).map_or(default, truthy)
}
