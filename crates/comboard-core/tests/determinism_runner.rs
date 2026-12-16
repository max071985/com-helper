//! The same board bytes must give the same step outcome, however the serial port
//! happened to chunk them and however long the output is.

mod common;

use comboard_core::diff::DiffOptions;
use comboard_core::workflow::{ActionKind, RunMode, RunnerAction, StepTestResult, Workflow, WorkflowRunner, WorkflowTestResult, parse_script};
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

/// About 400 KB of log.
fn big_log(tail: &str) -> String {
    format!("{}{tail}", "line ok\n".repeat(50_000))
}

/// Backtracks exponentially on `evil` output, whatever the budget.
const BAD: &str = r#"regex "(\w+)+(?=\1)b""#;

fn evil(tail: &str) -> String {
    format!("{}c\n{tail}", "a".repeat(30))
}

#[test]
fn regex_error_fails_a_negated_expect() {
    let r = run(&format!("cmd\n@until \"> \"\n@expect not {BAD}"), &[(0.1, &evil("FAULT 7\n> "))]);
    let err = step(&r).error.clone().unwrap_or_default();
    assert!(!r.passed);
    assert!(err.starts_with(r#"@expect not regex "(\w+)+(?=\1)b" failed: regex "(\w+)+(?=\1)b" is too complex"#), "{err}");
}

#[test]
fn regex_error_in_until_counts_as_no_match_until_the_timeout() {
    let r = run(&format!("cmd\n@until {BAD}\n@timeout 1s"), &[(0.1, &evil("login: "))]);
    let s = step(&r);
    let err = s.error.clone().unwrap_or_default();
    assert!(err.starts_with(r#"Timed out after 1000 ms waiting for regex "(\w+)+(?=\1)b" (regex"#), "{err}");
    assert_eq!(r.trace.iter().filter(|l| l.contains("⚠ step 1 @until") && l.contains("counts as no match")).count(), 1, "{:?}", r.trace);
}

#[test]
fn regex_error_on_a_partial_line_does_not_decide_the_wait() {
    // Catastrophic backtracking on text that does not match yet; once the line is complete the
    // same pattern matches at once. The verdict must not depend on where the reply was split.
    let script = format!("cmd\n@until {BAD}\n@timeout 5s");
    let a30 = "a".repeat(30);
    let whole = run(&script, &[(0.1, &format!("{a30}bb\n"))]);
    let split = run(&script, &[(0.1, &a30), (0.3, "bb\n")]);
    assert!(whole.passed, "{:?}", whole.trace);
    assert!(split.passed, "{:?}", split.trace);
    assert!(split.trace.iter().any(|l| l.contains("counts as no match")), "{:?}", split.trace);
}

#[test]
fn regex_error_rechecks_are_throttled_but_a_match_keeps_its_arrival_time() {
    // While the board streams, a condition that errors is re-checked at most once a second, so
    // the next check here only comes at the deadline; the match is still timed by its arrival.
    let script = format!("cmd\n@until {BAD} or \"DONE\"\n@timeout 1s");
    let mut chunks: Vec<(f64, String)> = vec![(0.1, evil("booting\n"))];
    chunks.extend((1..18).map(|i| (0.1 + i as f64 * 0.05, if i == 8 { "DONE\n".to_string() } else { format!("line {i}\n") })));
    let chunks: Vec<(f64, &str)> = chunks.iter().map(|(at, text)| (*at, text.as_str())).collect();
    let r = run(&script, &chunks);
    assert!(r.passed, "{:?}", r.trace);
    assert!(r.trace.iter().any(|l| l.contains("(settle cut short by timeout)")), "{:?}", r.trace);
    // DONE after the deadline is still a timeout.
    let late: Vec<(f64, &str)> = vec![(0.1, chunks[0].1), (1.05, "DONE\n")];
    assert!(!run(&script, &late).passed);
}

#[test]
fn regex_error_in_until_is_an_error_even_when_timeouts_may_continue() {
    // With `or`, another term could still decide, so the step waits for the timeout...
    let script = format!("cmd\n@until {BAD} or \"DONE\"\n@timeout 1s\n@on_timeout continue");
    let r = run(&script, &[(0.1, &evil("booting\n"))]);
    let err = step(&r).error.clone().unwrap_or_default();
    // ...and a timeout is allowed, but the condition that could not be evaluated is not.
    assert!(err.starts_with(r#"@until regex "(\w+)+(?=\1)b" or "DONE" could not be evaluated: regex"#), "{err}");
    assert!(!r.passed);
    assert!(r.trace.iter().any(|l| l.contains("⏱ step 1 timed out")), "{:?}", r.trace);
    // The other term deciding later still ends the wait as a match.
    let r = run(&script, &[(0.1, &evil("booting\n")), (0.5, "DONE\n")]);
    assert!(r.passed, "{:?}", r.trace);
}

#[test]
fn look_around_on_long_output_is_evaluated() {
    // The backtracking budget grows with the output: ordinary look-around does not give up.
    let r = run("cmd\n@until regex \"login:(?! )\"\n@timeout 1s", &[(0.1, &big_log("login:\n"))]);
    assert!(r.passed, "{:?}", r.trace);
    let r = run("cmd\n@until \"> \"\n@expect not regex \"(?<=FAULT )\\d\"", &[(0.1, &big_log("FAULT 7\n> "))]);
    assert_eq!(step(&r).error.as_deref(), Some("@expect not regex \"(?<=FAULT )\\d\" failed"));
}

#[test]
fn regex_error_in_if_takes_the_false_branch_with_a_reason() {
    let r = run(&format!("cmd\n@until \"> \"\n@if not {BAD}\n  @log clean\n@else\n  @log check\n@end"), &[(0.1, &evil("FAULT 7\n> "))]);
    assert!(r.trace.iter().any(|l| l.contains("@if not regex") && l.contains("→ false (regex")), "{:?}", r.trace);
    assert!(r.trace.iter().any(|l| l.contains("@log check")));
}

// ---------------------------------------------------------------- timing by arrival, not by poll

/// Start `script` (one command `cmd`) in Check mode at t = 0.
fn start(script: &str) -> WorkflowRunner {
    let mut runner = WorkflowRunner::new();
    let action = runner.start(Workflow::new("t", "timing", parse_script(script).unwrap()), RunMode::Check, DiffOptions::default(), 0.0).unwrap();
    assert_eq!(action.kind, ActionKind::Send);
    runner
}

fn finished(action: RunnerAction) -> StepTestResult {
    assert_eq!(action.kind, ActionKind::Complete, "{action:?}");
    action.result.unwrap().step_results.into_iter().find(|s| s.command == "cmd").unwrap()
}

#[test]
fn settle_cap_counts_from_when_the_match_arrived_not_from_a_late_poll() {
    let mut runner = start("cmd\n@until \"DONE\"\n@timeout 10s");
    runner.feed_output("DONE\n", 0.5);
    for i in 1..25 {
        runner.feed_output("more\n", 0.5 + i as f64 * 0.1);
    }
    // The first poll after a stall sees everything at once.
    let s = finished(runner.tick(3.0));
    assert!(s.passed && s.error.is_none(), "{s:?}");
}

#[test]
fn a_match_after_the_deadline_is_a_timeout_however_late_the_poll() {
    let mut runner = start("cmd\n@until \"DONE\"\n@timeout 1s");
    runner.feed_output("DONE\n", 1.1);
    let s = finished(runner.tick(1.4));
    assert_eq!(s.error.as_deref(), Some("Timed out after 1000 ms waiting for \"DONE\""));
    // Arrived in time, polled late: a match.
    let mut runner = start("cmd\n@until \"DONE\"\n@timeout 1s");
    runner.feed_output("DONE\n", 0.95);
    runner.feed_output("tail\n", 1.05);
    assert!(finished(runner.tick(1.4)).passed);
}

#[test]
fn the_wait_starts_when_the_command_was_actually_written() {
    let mut runner = start("cmd\n@wait 500");
    // The write blocked for 100 ms.
    runner.mark_sent(0.1);
    assert_eq!(runner.tick(0.55).kind, ActionKind::Wait);
    let s = finished(runner.tick(0.6));
    assert_eq!(s.duration_ms, 500);
    // Never earlier than the runner's own clock.
    let mut runner = start("cmd\n@idle 100");
    runner.mark_sent(-5.0);
    assert_eq!(runner.tick(0.05).kind, ActionKind::Wait);
}

#[test]
fn aborting_before_the_first_step_executes_nothing() {
    let wf = Workflow::new("t", "abort", parse_script("cmd\nother\n").unwrap());
    let mut runner = WorkflowRunner::new();
    let action = runner.start_aborted(wf, RunMode::Test, DiffOptions::default(), "Stopped by user", 0.0).unwrap();
    assert_eq!(action.kind, ActionKind::Complete);
    let r = action.result.unwrap();
    assert!(r.aborted && !r.passed);
    assert_eq!(r.abort_reason, "Stopped by user");
    assert!(r.step_results.iter().all(|s| s.skipped && s.error.is_none()), "{:?}", r.step_results);
    assert!(!r.trace.iter().any(|l| l.contains("send")), "{:?}", r.trace);
    assert!(!runner.is_running());
}

#[test]
fn an_until_that_errors_is_rechecked_at_most_once_a_second_while_output_streams() {
    let mut runner = start(&format!("cmd\n@until {BAD} or \"DONE\"\n@timeout 10s"));
    runner.feed_output(&evil("booting\n"), 0.1);
    assert_eq!(runner.tick(0.1).kind, ActionKind::Wait);
    runner.feed_output("DONE\n", 0.2);
    for i in 0..10 {
        let t = 0.25 + i as f64 * 0.05;
        runner.feed_output("more\n", t);
        let action = runner.tick(t);
        assert!(action.detail.starts_with("waiting for"), "re-checked at {t}: {action:?}");
    }
    // A second after the error: re-checked, and the match counts from when DONE arrived.
    runner.feed_output("more\n", 1.1);
    let action = runner.tick(1.1);
    assert!(action.detail.starts_with("matched, collecting"), "{action:?}");
    runner.feed_output("more\n", 2.15);
    let s = finished(runner.tick(2.2));
    assert!(s.passed, "{s:?}");
}

/// Feed `chunks` (seconds, text) and tick at `ticks` until the run completes; returns each
/// step's output, duration and verdict.
fn drive(script: &str, chunks: &[(f64, &str)], ticks: &[f64]) -> String {
    let mut runner = WorkflowRunner::new();
    let wf = Workflow::new("t", "timing", parse_script(script).unwrap());
    assert_eq!(runner.start(wf, RunMode::Check, DiffOptions::default(), 0.0).unwrap().kind, ActionKind::Send);
    let mut next = 0;
    for &t in ticks {
        while next < chunks.len() && chunks[next].0 <= t {
            runner.feed_output(chunks[next].1, chunks[next].0);
            next += 1;
        }
        let action = runner.tick(t);
        if action.kind == ActionKind::Complete {
            let record = action.record.unwrap();
            let verdicts: Vec<_> = action.result.unwrap().step_results.iter().map(|s| (s.passed, s.error.clone())).collect();
            return format!("{:?} {:?} {verdicts:?}", record.outputs, record.durations);
        }
    }
    panic!("run did not finish");
}

#[test]
fn a_tick_that_saw_an_erroring_partial_line_does_not_move_step_boundaries() {
    // The pattern backtracks out of budget on the bare a's and matches once "bb" arrives. A
    // tick that happened to see only the a's must not defer the next check past the quiet
    // window: step 1 ends at match + settle either way, and LATE belongs to step 2.
    let script = format!("cmd\n@until {BAD}\n@timeout 5s\nnext\n@until \"LATE\"\n@timeout 1s");
    let a30 = "a".repeat(30);
    let chunks = [(0.1, a30.as_str()), (0.15, "bb\n"), (0.6, "LATE\n")];
    let every: Vec<f64> = (1..200).map(|i| i as f64 * 0.05).collect();
    let skipping: Vec<f64> = every.iter().copied().filter(|&t| !(t > 0.06 && t < 0.19)).collect();
    let a = drive(&script, &chunks, &every);
    assert_eq!(a, drive(&script, &chunks, &skipping));
    assert!(a.contains("LATE") && !a.contains("bb\\nLATE"), "{a}");
}

#[test]
fn an_idle_that_went_quiet_after_the_deadline_is_a_timeout_however_late_the_poll() {
    // Output at 0.1, 0.4 and 0.7 s; quiet for 500 ms only at 1.2 s, after the 1 s deadline. A
    // tick at the deadline times out; a poll that only comes at 1.4 s must time out too.
    let script = "cmd\n@idle 500\n@timeout 1s";
    let chunks = [(0.1, "boot\n"), (0.4, "more\n"), (0.7, "last\n")];
    let every: Vec<f64> = (1..60).map(|i| i as f64 * 0.05).collect();
    let late: Vec<f64> = every.iter().copied().filter(|&t| !(t > 0.71 && t < 1.39)).collect();
    for ticks in [&every, &late] {
        let r = drive(script, &chunks, ticks);
        assert!(r.contains("(false, Some(\"Timed out after 1000 ms"), "{r}");
    }
    // Quiet in time (0.4 s + 500 ms = 0.9 s) passes, polled late or not.
    let chunks = [(0.1, "boot\n"), (0.4, "done\n")];
    let late: Vec<f64> = every.iter().copied().filter(|&t| !(t > 0.41 && t < 1.39)).collect();
    for ticks in [&every, &late] {
        let r = drive(script, &chunks, ticks);
        assert!(r.contains("(true, None)"), "{r}");
    }
}
