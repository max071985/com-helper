//! Script parsing, formatting, compiling and the JSON model must match the Python goldens.

mod common;

use comboard_core::pyjson;
use comboard_core::workflow::*;
use common::{golden, s};
use serde_json::{Value, json};

fn steps_value(steps: &[WorkflowStep]) -> Value {
    Value::Array(steps.iter().map(WorkflowStep::to_value).collect())
}

fn steps_from(v: &Value) -> Vec<WorkflowStep> {
    v.as_array().unwrap().iter().map(WorkflowStep::from_value).collect()
}

fn error_value(e: &ScriptError, with_step: bool) -> Value {
    let mut v = json!({"message": e.message, "line": e.line});
    if with_step {
        v["step_index"] = json!(e.step_index);
    }
    v
}

#[test]
fn scripts_match_python() {
    let cases = golden("scripts");
    for case in cases.as_array().unwrap() {
        let script = s(&case["script"]);
        let ctx = format!("script={script:?}");
        match parse_script(script) {
            Err(e) => {
                let want = &case["error"];
                assert!(!want.is_null(), "{ctx}: unexpected error {e:?}");
                common::assert_error_eq(&error_value(&e, true), want, &ctx);
                match parse_script_text(script, DEFAULT_WAIT_MS, false) {
                    Ok(loose) => assert_eq!(steps_value(&loose), case["loose_steps"], "loose {ctx}"),
                    Err(le) => common::assert_error_eq(&error_value(&le, false), &case["loose_error"], &ctx),
                }
            }
            Ok(steps) => {
                assert!(case.get("error").is_none(), "{ctx}: expected error {}", case["error"]);
                assert_eq!(steps_value(&steps), case["steps"], "steps {ctx}");
                let formatted = format_script_text(&steps, DEFAULT_WAIT_MS);
                assert_eq!(formatted, s(&case["formatted"]), "formatted {ctx}");
                assert_eq!(format_script_text(&steps, 250), s(&case["formatted_wait_250"]), "formatted 250 {ctx}");
                assert_eq!(summarize_steps(&steps), s(&case["summary"]), "summary {ctx}");
                let views: Vec<Value> = steps
                    .iter()
                    .map(|st| {
                        json!({"display": step_display_text(st), "wait": describe_wait(st), "wait_long": describe_wait_long(st),
                               "smart": st.uses_smart_wait(), "effective_timeout_ms": st.effective_timeout_ms()})
                    })
                    .collect();
                assert_eq!(json!(views), case["views"], "views {ctx}");
                assert_eq!(json!(step_depths(&steps)), case["depths"], "depths {ctx}");
                assert_eq!(script_matches_steps(script, &steps), case["matches_self"].as_bool().unwrap(), "matches_self {ctx}");
                assert_eq!(script_matches_steps(&formatted, &steps), case["matches_formatted"].as_bool().unwrap(), "{ctx}");
                let d250 = parse_script_text(script, 250, true).unwrap();
                assert_eq!(steps_value(&d250), case["default_wait_250"], "default 250 {ctx}");
            }
        }
    }
}

fn table(map: &std::collections::BTreeMap<usize, usize>) -> Value {
    Value::Object(map.iter().map(|(k, v)| (k.to_string(), json!(v))).collect())
}

#[test]
fn compile_matches_python() {
    for case in golden("compile").as_array().unwrap() {
        // Python built these with the dataclass constructor, which keeps raw values.
        let mut steps = steps_from(&case["steps"]);
        for (st, raw) in steps.iter_mut().zip(case["steps"].as_array().unwrap()) {
            if let Some(Value::String(mode)) = raw.get("on_timeout") {
                st.on_timeout = mode.clone();
            }
        }
        let ctx = format!("steps={}", case["steps"]);
        match compile_program(&steps) {
            Ok(p) => {
                let ok = &case["ok"];
                assert!(!ok.is_null(), "{ctx}: expected error {}", case["error"]);
                assert_eq!(table(&p.next_branch), ok["next_branch"], "{ctx}");
                assert_eq!(table(&p.chain_end), ok["chain_end"], "{ctx}");
                assert_eq!(table(&p.loop_end), ok["loop_end"], "{ctx}");
                assert_eq!(table(&p.loop_start), ok["loop_start"], "{ctx}");
                assert_eq!(table(&p.break_target), ok["break_target"], "{ctx}");
                let numbers = Value::Object(p.numbers.iter().map(|(k, v)| (k.to_string(), json!(v))).collect());
                assert_eq!(numbers, ok["numbers"], "{ctx}");
            }
            Err(e) => common::assert_error_eq(&json!({"message": e.message, "step_index": e.step_index}), &case["error"], &ctx),
        }
    }
}

#[test]
fn json_model_matches_python() {
    let g = golden("json");
    for case in g["steps"].as_array().unwrap() {
        assert_eq!(WorkflowStep::from_value(&case["in"]).to_value(), case["out"], "step {}", case["in"]);
    }
    for case in g["workflows"].as_array().unwrap() {
        let mut out = Workflow::from_value(&case["in"]).to_value();
        let want = &case["out"];
        for key in ["id", "created_at", "updated_at"] {
            if case["in"].get(key).is_none_or(|v| !pyjson::truthy(v)) {
                out[key] = want[key].clone();
            }
        }
        assert_eq!(out, *want, "workflow {}", case["in"]);
    }
    let workflows: Vec<Value> =
        g["store_input"].as_array().unwrap().iter().map(|w| Workflow::from_value(w).to_value()).collect();
    let store = json!({"schema_version": WORKFLOW_SCHEMA_VERSION, "workflows": workflows});
    assert_eq!(file_text(&store), s(&g["store_text"]));
    let export_in: Value = serde_json::from_str(s(&g["export_text"])).unwrap();
    let wf = Workflow::from_value(&export_in["workflow"]);
    let export = json!({"schema_version": WORKFLOW_SCHEMA_VERSION, "workflow": wf.to_value()});
    assert_eq!(file_text(&export), s(&g["export_text"]));
    for case in g["has_baseline"].as_array().unwrap() {
        let wf = Workflow::from_value(&case[0]);
        assert_eq!(wf.has_baseline(), case[1].as_bool().unwrap(), "has_baseline {}", case[0]);
        let probes = [WorkflowStep::command("a"), WorkflowStep { has_baseline: Some(false), ..WorkflowStep::command("a") }];
        let per: Vec<bool> = probes.iter().map(|st| step_has_baseline(st, &wf)).collect();
        assert_eq!(json!(per), case[2], "step_has_baseline {}", case[0]);
    }
}

#[test]
fn carry_over_matches_python() {
    for case in golden("carry_over").as_array().unwrap() {
        let old = steps_from(&case["old"]);
        let mut new = parse_script(s(&case["new_script"])).unwrap();
        carry_over_baselines(&old, &mut new);
        assert_eq!(steps_value(&new), case["result"], "carry over {}", case["new_script"]);
    }
}
