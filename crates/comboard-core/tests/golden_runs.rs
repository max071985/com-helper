//! The runner, dry run, recorder and result evaluation must match the Python goldens
//! byte for byte (same simulated clock, same traces).

mod common;

use comboard_core::diff::{DiffOptions, DiffStats};
use comboard_core::pyjson;
use comboard_core::workflow::*;
use common::{Sim, golden, s};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn squash(items: &[String]) -> Value {
    if items.len() <= 400 {
        return json!(items);
    }
    let mut h = Sha256::new();
    for it in items {
        h.update(pyjson::dumps(&json!(it), None, false).as_bytes());
        h.update(b"\n");
    }
    json!({"len": items.len(), "head": &items[..50], "tail": &items[items.len() - 50..], "sha256": hex(&h.finalize())})
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn stats(s: &DiffStats) -> Value {
    serde_json::to_value(s).unwrap()
}

fn result_value(r: &WorkflowTestResult) -> Value {
    let report = format_test_report(r);
    json!({
        "workflow_name": r.workflow_name, "passed": r.passed, "aborted": r.aborted, "abort_reason": r.abort_reason,
        "passed_steps": r.passed_steps, "failed_steps": r.failed_steps, "total_steps": r.total_steps,
        "skipped_steps": r.skipped_steps, "full_expected_log": r.full_expected_log, "full_actual_log": r.full_actual_log,
        "full_diff_stats": stats(&r.full_diff.stats),
        "steps": r.step_results.iter().map(|st| json!({
            "step_index": st.step_index, "command": st.command, "expected_output": st.expected_output,
            "actual_output": st.actual_output, "passed": st.passed, "duration_ms": st.duration_ms, "error": st.error,
            "skipped": st.skipped, "kind": st.kind, "compared": st.compared, "counted": st.counted(),
            "diff_stats": stats(&st.diff_result.stats),
        })).collect::<Vec<_>>(),
        "report": if r.trace.len() <= 400 { json!(report) } else { json!({"sha256": hex(&Sha256::digest(report.as_bytes()))}) },
    })
}

fn record_value(rec: &RunRecord) -> Value {
    json!({
        "outputs": rec.outputs, "errors": rec.errors, "durations": rec.durations, "executed": rec.executed,
        "full_log": rec.full_log, "aborted": rec.aborted, "abort_reason": rec.abort_reason,
        "check_failures": rec.check_failures(), "trace": squash(&rec.trace),
    })
}

fn action_value(sim: &Sim, action: &RunnerAction) -> Value {
    json!({
        "sent": sim.sent, "messages": squash(&sim.messages), "details": squash(&sim.details), "wakes": sim.wakes,
        "end_time": sim.now,
        "record": action.record.as_ref().map(record_value),
        "result": action.result.as_ref().map(result_value),
        "captured_steps": action.captured_steps.as_ref().map(|v| v.iter().map(WorkflowStep::to_value).collect::<Vec<_>>()),
        "captured_full_log": action.captured_full_log,
    })
}

/// Compare section by section so a failure names the part that differs.
fn assert_same(got: &Value, want: &Value, ctx: &str) {
    if let (Some(g), Some(w)) = (got.as_object(), want.as_object()) {
        for (k, wv) in w {
            assert_same(g.get(k).unwrap_or(&Value::Null), wv, &format!("{ctx}.{k}"));
        }
        assert_eq!(g.len(), w.len(), "{ctx}: keys {:?} vs {:?}", g.keys().collect::<Vec<_>>(), w.keys().collect::<Vec<_>>());
        return;
    }
    if let (Some(g), Some(w)) = (got.as_array(), want.as_array()) {
        for (i, (gv, wv)) in g.iter().zip(w).enumerate() {
            assert_same(gv, wv, &format!("{ctx}[{i}]"));
        }
        assert_eq!(g.len(), w.len(), "{ctx}: length");
        return;
    }
    assert_eq!(got, want, "{ctx}");
}

fn workflow(id: &str, name: &str, steps: Vec<WorkflowStep>) -> Workflow {
    Workflow::new(id, name, steps)
}

fn mode(v: &Value) -> RunMode {
    serde_json::from_value(if v.is_null() { json!("check") } else { v.clone() }).unwrap()
}

#[test]
fn runs_match_python() {
    for case in golden("runs").as_array().unwrap() {
        let name = s(&case["name"]);
        let steps = parse_script(s(&case["script"])).unwrap();
        if case.get("outcome").is_some() {
            let mut wf = workflow("g", name, steps);
            if let Some(le) = case.get("workflow").and_then(|w| w.get("line_ending")) {
                wf.line_ending = s(le).into();
            }
            let mut sim = Sim::new(&case["replies"]);
            let action = sim.run(wf, mode(case.get("mode").unwrap_or(&Value::Null)), case["abort_at"].as_f64(), DiffOptions::default());
            assert_same(&action_value(&sim, &action), &case["outcome"], name);
            continue;
        }
        // Baseline -> (second baseline) -> test flow.
        let wf = workflow("f", name, steps.clone());
        let mut sim = Sim::new(&case["baseline_replies"]);
        let base = sim.run(wf, RunMode::Baseline, case["baseline_abort_at"].as_f64(), DiffOptions::default());
        assert_same(&action_value(&sim, &base), &case["baseline"], &format!("{name}.baseline"));
        let captured_ok = base.captured_steps.is_some();
        let mut wf2 = workflow("f", name, base.captured_steps.clone().unwrap_or(steps));
        if captured_ok {
            wf2.known_good_log = base.captured_full_log.clone();
            wf2.baseline_captured = true;
        }
        if let Some(replies) = case.get("second_baseline_replies") {
            let mut sim = Sim::new(replies);
            let base2 = sim.run(wf2.clone(), RunMode::Baseline, None, DiffOptions::default());
            assert_same(&action_value(&sim, &base2), &case["baseline2"], &format!("{name}.baseline2"));
            wf2 = workflow("f", name, base2.captured_steps.clone().unwrap());
            wf2.known_good_log = base2.captured_full_log.clone();
            wf2.baseline_captured = true;
        }
        let mut sim = Sim::new(&case["test_replies"]);
        let test = sim.run(wf2.clone(), RunMode::Test, None, DiffOptions::default());
        assert_same(&action_value(&sim, &test), &case["test"], &format!("{name}.test"));
        if let Some(o) = case.get("reeval_options") {
            let mut opts = serde_json::to_value(DiffOptions::default()).unwrap();
            for (k, v) in o.as_object().unwrap() {
                opts[k] = v.clone();
            }
            let opts: DiffOptions = serde_json::from_value(opts).unwrap();
            let r = evaluate_run(&wf2, test.record.as_ref().unwrap(), &opts, true);
            assert_same(&result_value(&r), &case["reeval"], &format!("{name}.reeval"));
        }
        let mut tw = wf2.to_value();
        for key in ["created_at", "updated_at"] {
            tw[key] = case["test_workflow"][key].clone();
        }
        assert_same(&tw, &case["test_workflow"], &format!("{name}.test_workflow"));
    }
}

#[test]
fn dry_runs_match_python() {
    for case in golden("dryrun").as_array().unwrap() {
        let script = s(&case["script"]);
        let wf = workflow("d", "dry", parse_script(script).unwrap());
        let mut ds = DryRunSession::new(wf);
        let mut prompts = Vec::new();
        let mut p = ds.start().unwrap();
        prompts.push(p.clone());
        let stop_after = case["stop_after"].as_u64().map(|v| v as usize);
        for (i, reply) in case["replies"].as_array().unwrap().iter().enumerate() {
            if p.is_none() {
                break;
            }
            if stop_after == Some(i) {
                ds.stop();
                p = None;
                break;
            }
            p = ds.reply(s(reply));
            prompts.push(p.clone());
        }
        if stop_after.is_some() && p.is_some() {
            ds.stop();
        }
        let got = json!({
            "prompts": prompts, "messages": ds.messages, "finished": ds.finished(), "trace": ds.trace(),
            "result": ds.result.as_ref().map(result_value),
        });
        for key in ["prompts", "messages", "finished", "trace", "result"] {
            assert_same(&got[key], &case[key], &format!("{script:?}.{key}"));
        }
    }
}

#[test]
fn recorder_matches_python() {
    for case in golden("recorder").as_array().unwrap() {
        let mut rec = SessionRecorder::new("\n");
        rec.record_command("ignored", None, 0.0);
        rec.start(Some("\r\n"));
        for item in case["seq"].as_array().unwrap() {
            let now = item[1].as_f64().unwrap();
            if item[0] == "cmd" {
                rec.record_command(s(&item[2]), item[3].as_str(), now);
            } else {
                rec.record_output(s(&item[2]), now);
            }
        }
        let session = rec.stop();
        let ctx = case["seq"].to_string();
        assert_eq!(json!(session.steps.iter().map(WorkflowStep::to_value).collect::<Vec<_>>()), case["steps"], "{ctx}");
        assert_eq!(session.preamble_output, s(&case["preamble"]));
        assert_eq!(session.full_output, s(&case["full"]));
        assert_eq!(session.line_ending, s(&case["line_ending"]));
        let mut wf = session.to_workflow("  Rec  ", "").to_value();
        for key in ["id", "created_at", "updated_at"] {
            wf.as_object_mut().unwrap().shift_remove(key);
        }
        assert_eq!(wf, case["workflow"], "{ctx}");
    }
}

#[test]
fn legacy_evaluation_matches_python() {
    let steps = ["a", "b", "c"]
        .iter()
        .map(|c| WorkflowStep { expected_output: format!("{}\n", c.to_uppercase()), ..WorkflowStep::command(*c) })
        .collect();
    let mut wf = workflow("l", "legacy", steps);
    wf.known_good_log = "A\nB\nC\n".into();
    for case in golden("legacy_eval").as_array().unwrap() {
        let outs: Vec<Option<String>> = serde_json::from_value(case["outputs"].clone()).unwrap();
        let errs: Vec<Option<String>> = serde_json::from_value(case["errors"].clone()).unwrap_or_default();
        let aborted = case["aborted"].as_bool().unwrap();
        let r = evaluate_workflow_results(&wf, &outs, &DiffOptions::default(), &[1, 2, 3], &errs, aborted, if aborted { "Stopped" } else { "" });
        assert_same(&result_value(&r), &case["result"], &case["outputs"].to_string());
    }
}
