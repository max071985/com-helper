//! The same board bytes must give the same step outcome, however the serial port
//! happened to chunk them and however long the output is.

mod common;

use comboard_core::diff::DiffOptions;
use comboard_core::workflow::{RunMode, StepTestResult, Workflow, WorkflowTestResult, parse_script};
use common::Sim;
use serde_json::{Value, json};

/// Run `script` (one command, `cmd`) in Check mode; the board replies with `chunks`
/// (seconds after the send, text).
fn run(script: &str, chunks: &[(f64, &str)]) -> WorkflowTestResult {
    let wf = Workflow::new("d", "determinism", parse_script(script).unwrap());
    let chunks: Vec<Value> = chunks.iter().map(|(at, text)| json!([at, text])).collect();
    let mut sim = Sim::new(&json!([{"cmd": "cmd", "n": null, "chunks": chunks}]));
    sim.run(wf, RunMode::Check, None, DiffOptions::default()).result.expect("check result")
}

fn step(r: &WorkflowTestResult) -> &StepTestResult {
    r.step_results.iter().find(|s| s.command == "cmd").expect("cmd step")
}

fn outcome(r: &WorkflowTestResult) -> (bool, Option<String>, i64) {
    let s = step(r);
    (s.passed, s.error.clone(), s.duration_ms)
}

/// Split `reply` at every byte offset into two chunks on consecutive polls (well within
/// the settle time) and require the outcome of the reply delivered in one piece.
fn assert_split_invariant(script: &str, reply: &str, want_pass: bool) {
    let whole = run(script, &[(0.09, reply)]);
    let want = outcome(&whole);
    assert_eq!(want.0, want_pass, "{script:?} / {reply:?} in one chunk:\n{}", whole.trace.join("\n"));
    for k in 1..reply.len() {
        let (a, b) = reply.split_at(k);
        let got = run(script, &[(0.05, a), (0.09, b)]);
        assert_eq!(outcome(&got), want, "{script:?} split as {a:?} + {b:?}:\n{}", got.trace.join("\n"));
    }
}

const TIMEOUT: &str = "\n@timeout 1s";

#[test]
fn value_condition_does_not_latch_on_a_partial_number() {
    let script = format!("cmd\n@until value \"load=(\\d+)\" < 20{TIMEOUT}");
    assert_split_invariant(&script, "load=95\n> ", false);
    assert_split_invariant(&script, "load=15\n> ", true);
}

#[test]
fn negated_term_does_not_latch_before_the_forbidden_text_arrives() {
    let script = format!("cmd\n@until \"A\" and not \"B\"{TIMEOUT}");
    assert_split_invariant(&script, "A\nB\n> ", false);
    assert_split_invariant(&script, "A\nok\n> ", true);
}

#[test]
fn end_anchored_regex_does_not_latch_at_a_chunk_boundary() {
    let script = format!("cmd\n@until regex \"OK$\"{TIMEOUT}");
    assert_split_invariant(&script, "OK123\n> ", false);
    assert_split_invariant(&script, "123 OK\n", true);
}

#[test]
fn negated_until_waits_for_output() {
    let script = "cmd\n@until not \"ERROR\"\n@timeout 1s";
    let silent = run(script, &[]);
    let s = step(&silent);
    assert!(!s.passed);
    assert_eq!(s.error.as_deref(), Some("Timed out after 1000 ms waiting for not \"ERROR\""));
    assert!(run(script, &[(0.1, "fine\n")]).passed);
}

#[test]
fn match_just_before_the_deadline_is_not_a_timeout() {
    let script = "cmd\n@until \"DONE\"\n@timeout 1s";
    for at in [0.8, 0.9, 0.95, 0.99] {
        let r = run(script, &[(at, "DONE\n> ")]);
        assert!(r.passed, "DONE at {at}s:\n{}", r.trace.join("\n"));
        if at > 0.85 {
            assert!(r.trace.iter().any(|l| l.contains("(settle cut short by timeout)")), "{:?}", r.trace);
        }
    }
    // A board still streaming after the match is not a timeout either.
    let chunks: Vec<(f64, &str)> = (0..20).map(|i| (0.5 + i as f64 * 0.05, if i == 0 { "DONE\n" } else { "more\n" })).collect();
    assert!(run(script, &chunks).passed);
    // With an explicit @idle the quiet period is a stated requirement and still times out.
    let r = run("cmd\n@until \"DONE\"\n@idle 300\n@timeout 1s", &[(0.9, "DONE\n> ")]);
    assert_eq!(step(&r).error.as_deref(), Some("Timed out after 1000 ms waiting for the output to go quiet for 300 ms"));
}

/// About 400 KB of log: past the regex backtracking budget for look-around patterns.
fn big_log(tail: &str) -> String {
    format!("{}{tail}", "line ok\n".repeat(50_000))
}

#[test]
fn regex_error_fails_a_negated_expect() {
    let out = big_log("FAULT 7\n> ");
    let r = run("cmd\n@until \"> \"\n@expect not regex \"(?<=FAULT )\\d\"", &[(0.1, &out)]);
    let err = step(&r).error.clone().unwrap_or_default();
    assert!(!r.passed);
    assert!(err.starts_with("@expect not regex \"(?<=FAULT )\\d\" failed: regex \"(?<=FAULT )\\d\" is too complex"), "{err}");
}

#[test]
fn regex_error_in_until_is_reported_not_silent() {
    let out = big_log("login: ");
    let r = run("cmd\n@until regex \"login:(?! )\"\n@timeout 1s", &[(0.1, &out)]);
    let err = step(&r).error.clone().unwrap_or_default();
    assert!(err.starts_with("Timed out after 1000 ms waiting for regex \"login:(?! )\" (regex"), "{err}");
    assert_eq!(r.trace.iter().filter(|l| l.contains("⚠ step 1 @until")).count(), 1, "{:?}", r.trace);
}

#[test]
fn regex_error_in_if_takes_the_false_branch_with_a_reason() {
    let out = big_log("FAULT 7\n> ");
    let r = run("cmd\n@until \"> \"\n@if not regex \"(?<=FAULT )\\d\"\n  @log clean\n@else\n  @log check\n@end", &[(0.1, &out)]);
    assert!(r.trace.iter().any(|l| l.contains("@if not regex") && l.contains("→ false (regex")), "{:?}", r.trace);
    assert!(r.trace.iter().any(|l| l.contains("@log check")));
}
