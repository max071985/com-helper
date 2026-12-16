//! Same inputs give the same steps and saved files: the workflow store never loses data,
//! ids stay stable, and scripts survive a format / parse round trip unchanged.

mod common;

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use comboard_core::pytext;
use comboard_core::workflow::store::{MAX_JSON_FILE_BYTES, WorkflowStore};
use comboard_core::workflow::*;
use common::{golden, s};
use serde_json::{Value, json};

fn temp_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("comboard-det-{name}-{}", new_id()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn file_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

fn values(steps: &[WorkflowStep]) -> Value {
    Value::Array(steps.iter().map(WorkflowStep::to_value).collect())
}

// ------------------------------------------------------------------ store size

#[test]
fn oversized_store_is_an_error_and_is_never_moved_aside() {
    let dir = temp_dir("oversized");
    let path = dir.join("workflows.json");
    let f = std::fs::File::create(&path).unwrap();
    f.set_len(MAX_JSON_FILE_BYTES + 1).unwrap();
    drop(f);
    let store = WorkflowStore::new(path.clone());

    let err = store.load_all().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::FileTooLarge);
    assert!(store.take_warning().is_none(), "a large file is not reported as corrupt");
    let mut wf = Workflow::new("w1", "New", vec![WorkflowStep::command("a")]);
    assert_eq!(store.upsert(&mut wf).unwrap_err().kind(), ErrorKind::FileTooLarge);
    assert_eq!(store.delete("w1").unwrap_err().kind(), ErrorKind::FileTooLarge);
    assert_eq!(file_names(&dir), ["workflows.json"], "no .corrupt-* backup and no new store");
    assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_JSON_FILE_BYTES + 1, "the file is untouched");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn store_refuses_to_write_what_it_could_not_read_back() {
    let dir = temp_dir("writecap");
    let store = WorkflowStore::new(dir.join("workflows.json"));
    let mut keep = Workflow::new("w1", "Keep", vec![WorkflowStep::command("ver")]);
    store.upsert(&mut keep).unwrap();
    let before = std::fs::read(&store.path).unwrap();

    // Each U+FFFD is written as a 6-byte `\ufffd` escape: ~67 MB of JSON.
    let mut big = Workflow::new("w2", "Big", vec![WorkflowStep::command("ver")]);
    big.known_good_log = "\u{fffd}".repeat(11_200_000);
    let err = store.upsert(&mut big).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::FileTooLarge);
    assert!(err.to_string().contains("64 MiB"), "{err}");
    assert_eq!(std::fs::read(&store.path).unwrap(), before, "the store is unchanged");
    assert_eq!(store.load_all().unwrap(), vec![keep]);

    let dest = dir.join("big.json");
    assert_eq!(WorkflowStore::export_workflow(&big, &dest).unwrap_err().kind(), ErrorKind::FileTooLarge);
    assert!(!dest.exists());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn unparsable_store_is_still_backed_up() {
    let dir = temp_dir("corrupt");
    let path = dir.join("workflows.json");
    std::fs::write(&path, [0xff, 0xfe, b'{']).unwrap();
    let store = WorkflowStore::new(path);
    assert!(store.load_all().unwrap().is_empty());
    assert!(store.take_warning().is_some());
    assert!(file_names(&dir)[0].starts_with("workflows.json.corrupt-"));
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------------ missing ids

#[test]
fn workflow_without_id_gets_one_stable_persisted_id() {
    let dir = temp_dir("noid");
    let path = dir.join("workflows.json");
    std::fs::write(&path, r#"{"workflows": [{"name": "Legacy", "steps": [{"command": "ver", "kind": "teleport"}]}, {"id": "", "name": "Blank"}]}"#)
        .unwrap();
    let store = WorkflowStore::new(path.clone());

    let first = store.load_all().unwrap();
    let second = store.load_all().unwrap();
    assert_eq!(first, second, "ids and timestamps are the same on every read");
    assert_eq!(first.len(), 2);
    assert_ne!(first[0].id, first[1].id);
    assert!(first.iter().all(|w| !w.id.is_empty() && !w.created_at.is_empty() && !w.updated_at.is_empty()));

    // Only the missing fields were added; the rest of the file (an unknown step kind) is kept.
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(raw["workflows"][0]["id"], json!(first[0].id));
    assert_eq!(raw["workflows"][0]["steps"], json!([{"command": "ver", "kind": "teleport"}]));

    let mut edited = first[0].clone();
    edited.name = "Legacy edited".into();
    let saved = store.upsert(&mut edited).unwrap();
    assert_eq!(saved.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(), ["Legacy edited", "Blank"], "no duplicate");
    assert_eq!(store.delete(&first[1].id).unwrap().len(), 1, "delete finds the workflow");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn complete_store_is_not_rewritten_by_reading_it() {
    let dir = temp_dir("norewrite");
    let path = dir.join("workflows.json");
    let text = r#"{"workflows":[{"id":"a1","name":"x","created_at":"c","updated_at":"u","steps":[]}]}"#;
    std::fs::write(&path, text).unwrap();
    let store = WorkflowStore::new(path.clone());
    assert_eq!(store.load_all().unwrap()[0].id, "a1");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    let _ = std::fs::remove_dir_all(dir);
}

// ------------------------------------------------------------------ JSON model

#[test]
fn json_null_text_fields_read_as_empty() {
    let wf = Workflow::from_value(&json!({
        "id": "n1", "name": null, "description": null, "line_ending": null, "known_good_log": null, "script_text": null,
        "steps": [{"command": null, "expected_output": null, "note": null, "until": null, "arg": null, "expects": [null, "\"ok\""]}],
    }));
    assert_eq!(wf.name, "Untitled Workflow");
    assert_eq!((wf.description.as_str(), wf.line_ending.as_str(), wf.known_good_log.as_str(), wf.script_text.as_str()), ("", "\r\n", "", ""));
    let st = &wf.steps[0];
    assert_eq!((st.command.as_str(), st.expected_output.as_str(), st.note.as_str(), st.until.as_str(), st.arg.as_str()), ("", "", "", "", ""));
    assert_eq!(st.expects, ["\"ok\""]);
}

#[test]
fn imported_durations_get_the_script_parser_cap() {
    let step = WorkflowStep::from_value(&json!({
        "command": "status", "until": "\"> \"", "timeout_ms": 9_223_372_036_854_775_807_i64, "idle_ms": u64::MAX,
    }));
    assert_eq!((step.timeout_ms, step.idle_ms), (MAX_DURATION_MS, MAX_DURATION_MS));
    assert_eq!(WorkflowStep::from_value(&json!({"command": "x", "wait_ms": 1e300})).wait_ms, MAX_DURATION_MS);
    // The same step goes through the IPC (serde) path.
    let via_serde: WorkflowStep = serde_json::from_value(json!({"command": "x", "timeout_ms": 90_000_000_000_i64})).unwrap();
    assert_eq!(via_serde.timeout_ms, MAX_DURATION_MS);
    // ...and still round-trips through the Script Editor.
    let steps = vec![step];
    assert!(compile_program(&steps).is_ok());
    assert_eq!(values(&parse_script(&format_script_text(&steps, DEFAULT_WAIT_MS)).unwrap()), values(&steps));

    // Steps built in code are checked when compiled, with the parser's wording.
    for (field, what) in [("wait", "wait"), ("idle", "idle"), ("timeout", "timeout")] {
        let mut st = WorkflowStep { until: "\"> \"".into(), ..WorkflowStep::command("x") };
        match field {
            "wait" => st.wait_ms = MAX_DURATION_MS + 1,
            "idle" => st.idle_ms = MAX_DURATION_MS + 1,
            _ => st.timeout_ms = MAX_DURATION_MS + 1,
        }
        let err = compile_program(&[st]).unwrap_err();
        assert_eq!(err.message, format!("{what} duration is too large (max 24 hours)."));
        assert_eq!(err.step_index, Some(0));
    }
}

// ------------------------------------------------------------------ script round trip

fn assert_round_trips(steps: &[WorkflowStep], ctx: &str) {
    let text = format_script_text(steps, DEFAULT_WAIT_MS);
    let parsed = parse_script_text(&text, DEFAULT_WAIT_MS, false).unwrap_or_else(|e| panic!("{ctx}: {e} in {text:?}"));
    assert_eq!(values(&parsed), values(steps), "{ctx}: formatted as {text:?}");
}

#[test]
fn every_golden_script_round_trips_through_format_and_parse() {
    let cases = golden("scripts");
    let mut checked = 0;
    for case in cases.as_array().unwrap() {
        let script = s(&case["script"]);
        if let Ok(steps) = parse_script(script) {
            assert_round_trips(&steps, &format!("script={script:?}"));
            checked += 1;
        }
    }
    let valid = cases.as_array().unwrap().iter().filter(|c| c.get("error").is_none()).count();
    assert_eq!(checked, valid);
    assert!(checked > 90, "only {checked} golden scripts parsed");
}

const BREAKS: [char; 10] = ['\n', '\r', '\u{0b}', '\u{0c}', '\u{1c}', '\u{1d}', '\u{1e}', '\u{85}', '\u{2028}', '\u{2029}'];

#[test]
fn commands_and_messages_with_line_breaks_backslashes_and_quotes_round_trip() {
    let mut texts: Vec<String> = BREAKS.iter().flat_map(|c| [format!("a{c}b"), c.to_string(), format!("{c}x{c}")]).collect();
    texts.extend(
        [
            "a\r\nreboot", "back\\slash", "a\\nb", "a\\\\nb", "trail\\", "\\u{41}", "\\u{zz}", "\\x", "say \"hi\"", "\"quoted\"",
            "'single'", "\"a\\\"b\"", "@x", "#x", "  lead", "tail  ", "tab\tx", "\t", "x\u{7f}", "\u{1}\u{2}", "C:\\new\\dir",
        ]
        .map(String::from),
    );
    // The same texts again, forced into a quoted `@send` / quoted message.
    let forced: Vec<String> = texts.iter().flat_map(|t| [format!("  {t}"), format!("@{t}"), format!("\"{t}\"")]).collect();
    texts.extend(forced);
    texts.extend(["\\u{41}", "a\\\"b", "\\\n", "end\\"].map(|t| format!("  {t}")));
    for text in &texts {
        assert_round_trips(&[WorkflowStep::command(text.as_str())], &format!("command {text:?}"));
        assert_round_trips(&[WorkflowStep::control("log", text.as_str())], &format!("@log {text:?}"));
        assert_round_trips(&[WorkflowStep::control("fail", text.as_str())], &format!("@fail {text:?}"));
    }
}

#[test]
fn every_ctrl_key_round_trips_without_gaining_a_line_ending() {
    for code in 0u32..=31 {
        let step = WorkflowStep { line_ending: Some(String::new()), ..WorkflowStep::command(char::from_u32(code).unwrap().to_string()) };
        let text = format_script_text(std::slice::from_ref(&step), DEFAULT_WAIT_MS);
        assert!(text.starts_with("@ctrl "), "{code}: {text:?}");
        assert_round_trips(&[step], &format!("ctrl {code}"));
    }
    let steps = parse_script("@ctrl @\n").unwrap();
    assert_eq!((steps[0].command.as_str(), steps[0].line_ending.as_deref()), ("\0", Some("")));
    assert_eq!(format_script_text(&steps, DEFAULT_WAIT_MS), "@ctrl @\n");
}

#[test]
fn a_note_with_line_breaks_never_becomes_a_command() {
    for c in BREAKS {
        let step = WorkflowStep { note: format!("x{c}reboot"), ..WorkflowStep::command("ver") };
        let text = format_script_text(std::slice::from_ref(&step), DEFAULT_WAIT_MS);
        let parsed = parse_script(&text).unwrap();
        assert_eq!(parsed.len(), 1, "{c:?}: {text:?}");
        assert_eq!(parsed[0].command, "ver");
        assert_eq!(parsed[0].note, "x; reboot");
    }
}

#[test]
fn conditions_with_line_breaks_are_rejected_and_never_spill_onto_new_lines() {
    for c in BREAKS {
        let until = WorkflowStep { until: format!("\"a\"{c}reboot"), ..WorkflowStep::command("ver") };
        let expect = WorkflowStep { expects: vec![format!("\"a\"{c}reboot")], ..WorkflowStep::command("ver") };
        let cond = vec![WorkflowStep::control("if", format!("\"a\"{c}reboot")), WorkflowStep::control("end", "")];
        for (steps, what) in [(vec![until], "@until"), (vec![expect], "@expect"), (cond, "@if")] {
            let err = compile_program(&steps).unwrap_err();
            assert_eq!(err.message, format!("{what}: a condition cannot contain a line break."), "{c:?}");
            let text = format_script_text(&steps, DEFAULT_WAIT_MS);
            assert_eq!(pytext::splitlines(&text).len(), 2, "{what} {c:?}: {text:?}");
            let commands: Vec<String> =
                parse_script_text(&text, DEFAULT_WAIT_MS, false).map(|p| p.into_iter().filter(|s| s.is_command()).map(|s| s.command).collect()).unwrap_or_default();
            assert!(!commands.contains(&"reboot".to_string()), "{what} {c:?}: {text:?}");
        }
    }
}

#[test]
fn quoted_text_only_decodes_quote_and_unicode_escapes() {
    for (script, want) in [
        ("@send \"\\x\"", "\\x"),
        ("@send \"C:\\dir\\file\"", "C:\\dir\\file"),
        ("@send \"a\\\"b\"", "a\"b"),
        ("@send 'it\\'s'", "it's"),
        ("@send \"\\u{zz}\"", "\\u{zz}"),
        ("@send \"\\u{110000}\"", "\\u{110000}"),
        ("@send \"printf 'a\\nb'\"", "printf 'a\\nb'"),
        ("@send \"a\\\\b\"", "a\\\\b"),
        ("@send \"tab\\t \\r\"", "tab\\t \\r"),
        ("@send \"\\u{41}\\u{2028}\"", "A\u{2028}"),
    ] {
        assert_eq!(parse_script(script).unwrap()[0].command, want, "{script}");
    }
}

#[test]
fn update_with_patches_the_stored_record_and_never_resurrects_a_deleted_one() {
    let dir = temp_dir("update_with");
    let store = WorkflowStore::new(dir.join("workflows.json"));
    let mut wf = Workflow::new(new_id(), "Boot", vec![WorkflowStep::command("version")]);
    store.upsert(&mut wf).unwrap();
    let mut renamed = wf.clone();
    renamed.name = "Boot v2".into();
    store.upsert(&mut renamed).unwrap();

    let updated = store.update_with(&wf.id, |w| w.baseline_captured = true).unwrap().expect("found");
    assert_eq!((updated.name.as_str(), updated.baseline_captured), ("Boot v2", true));
    assert_eq!(store.load_all().unwrap(), vec![updated]);

    store.delete(&wf.id).unwrap();
    let before = std::fs::read(dir.join("workflows.json")).unwrap();
    assert_eq!(store.update_with(&wf.id, |w| w.name = "back".into()).unwrap(), None);
    assert_eq!(std::fs::read(dir.join("workflows.json")).unwrap(), before, "nothing written");

    // An unreadable store is an error, not "no such workflow".
    let broken = WorkflowStore::new(dir.clone());
    assert!(broken.update_with(&wf.id, |_| {}).is_err());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn an_edited_ctrl_step_does_not_keep_sending_without_a_line_ending() {
    // COR-CTRL-EDIT-EOL-1: `@ctrl c` replaced by a plain command must not inherit "no EOL".
    let old = parse_script("@ctrl c\nversion\n").unwrap();
    assert_eq!(old[0].line_ending.as_deref(), Some(""));
    let mut new = parse_script("@send \"\\u{3}\"\nversion\n").unwrap();
    carry_over_baselines(&old, &mut new);
    assert_eq!(new[0].line_ending, None, "shown as a plain command, so sent with the workflow's line ending");
    assert_eq!(new[0].has_baseline, old[0].has_baseline);
    let mut again = parse_script("@ctrl c\nversion\n").unwrap();
    carry_over_baselines(&old, &mut again);
    assert_eq!(again[0].line_ending.as_deref(), Some(""));

    // A plain command pinned to "no line ending" is not what its script line says.
    let mut pinned = parse_script("reboot\n").unwrap();
    assert!(script_matches_steps("reboot\n", &pinned));
    pinned[0].line_ending = Some(String::new());
    assert!(!script_matches_steps("reboot\n", &pinned));
    // Other per-step line endings are not part of the script and still match.
    pinned[0].line_ending = Some("\n".into());
    assert!(script_matches_steps("reboot\n", &pinned));
    assert!(script_matches_steps("@ctrl c\nversion\n", &old));
}
