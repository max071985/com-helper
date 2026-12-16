//! Keep the scripting docs truthful.
//!
//! Every worked example in docs/scripting-guide.html is replayed through the real
//! runner with the board replies printed on the page, and must send exactly the
//! commands and reach exactly the verdict the page claims. Condition-table rows are
//! evaluated, and every script on the page and in the agent skill must parse.

mod common;

use comboard_core::conditions::parse_condition;
use comboard_core::diff::DiffOptions;
use comboard_core::pytext;
use comboard_core::workflow::{RunMode, Workflow, parse_script};
use common::{Sim, repo_root};
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};

fn guide_html() -> String {
    std::fs::read_to_string(repo_root().join("docs").join("scripting-guide.html")).expect("guide")
}

fn sel(css: &str) -> Selector {
    Selector::parse(css).expect("selector")
}

fn text(el: ElementRef) -> String {
    el.text().collect()
}

#[test]
fn guide_has_examples_for_every_feature() {
    let html = guide_html();
    let doc = Html::parse_document(&html);
    let runs = doc.select(&sel("div.ex div.run")).count();
    assert!(runs >= 20, "only {runs} example runs");
    for directive in [
        "@wait", "@until", "@idle", "@timeout", "@on_timeout", "@default", "@expect", "@nocompare", "@if", "@elif", "@else",
        "@end", "@repeat", "@break", "@sleep", "@log", "@fail", "@stop", "@send", "@ctrl",
    ] {
        let re = Regex::new(&format!(r#"<pre class="script">[^<]*{}\b"#, regex::escape(directive))).unwrap();
        assert!(re.is_match(&html), "{directive} has no example");
    }
}

#[test]
fn guide_examples_behave_as_described() {
    let doc = Html::parse_document(&guide_html());
    let mut checked = 0;
    for (i, ex) in doc.select(&sel("div.ex")).enumerate() {
        let scripts: Vec<_> = ex.select(&sel("pre.script")).collect();
        assert_eq!(scripts.len(), 1, "example {} needs exactly one script", i + 1);
        let script = text(scripts[0]);
        for (j, run) in ex.select(&sel("div.run")).enumerate() {
            let name = format!("example{}-run{}", i + 1, j + 1);
            let mut entries = Vec::new();
            for pre in run.select(&sel("pre.reply")) {
                let attrs = pre.value();
                let body = text(pre);
                let ats: Vec<f64> =
                    attrs.attr("data-at").unwrap_or("50").split(',').map(|a| a.trim().parse::<f64>().unwrap() / 1000.0).collect();
                let chunks: Vec<Value> = if ats.len() == 1 {
                    vec![json!([ats[0], body])]
                } else {
                    let lines = pytext::splitlines_keepends(&body);
                    assert_eq!(lines.len(), ats.len(), "{name}: data-at needs one time per line");
                    ats.iter().zip(lines).map(|(a, l)| json!([a, l])).collect()
                };
                let n = attrs.attr("data-n").map(|v| v.parse::<i64>().unwrap());
                entries.push(json!({"cmd": attrs.attr("data-cmd").unwrap(), "n": n, "chunks": chunks}));
            }
            let wf = Workflow::new("g", &name, parse_script(&script).unwrap_or_else(|e| panic!("{name}: {e}")));
            let mut sim = Sim::new(&json!(entries));
            let done = sim.run(wf, RunMode::Check, None, DiffOptions::default());
            let result = done.result.expect("check run result");
            let trace = result.trace.join("\n");
            let want_sent: Value = serde_json::from_str(run.value().attr("data-sent").unwrap()).unwrap();
            let sent: Vec<&Value> = sim.sent.iter().map(|pair| &pair[0]).collect();
            assert_eq!(json!(sent), want_sent, "{name}: sent commands differ\n{trace}");
            let want_pass = run.value().attr("data-verdict") == Some("pass");
            assert_eq!(result.passed, want_pass, "{name}: verdict differs\n{trace}");
            checked += 1;
        }
    }
    assert!(checked >= 20);
}

#[test]
fn guide_condition_table_is_correct() {
    let doc = Html::parse_document(&guide_html());
    let rows: Vec<_> = doc.select(&sel("tr[data-cond]")).collect();
    assert!(rows.len() >= 8);
    for tr in rows {
        let a = tr.value();
        let cond = parse_condition(a.attr("data-cond").unwrap()).unwrap();
        let got = cond.evaluate(a.attr("data-out").unwrap_or(""), false, false);
        assert_eq!(got, a.attr("data-want") == Some("true"), "{}", a.attr("data-cond").unwrap());
    }
}

#[test]
fn every_guide_script_parses() {
    let doc = Html::parse_document(&guide_html());
    let scripts: Vec<_> = doc.select(&sel("pre.script")).collect();
    assert!(scripts.len() >= 25);
    for pre in scripts {
        let script = text(pre);
        parse_script(&script).unwrap_or_else(|e| panic!("{script:?}: {e}"));
    }
}

#[test]
fn guide_section_links_resolve() {
    let html = guide_html();
    let ids: std::collections::HashSet<_> =
        Regex::new(r#"\bid="([^"]+)""#).unwrap().captures_iter(&html).map(|c| c[1].to_string()).collect();
    for c in Regex::new(r##"href="#([^"]+)""##).unwrap().captures_iter(&html) {
        assert!(ids.contains(&c[1]), "broken link #{}", &c[1]);
    }
}

#[test]
fn agent_skill_is_valid_and_its_examples_parse() {
    let text = std::fs::read_to_string(repo_root().join(".claude/skills/board-scripting/SKILL.md")).unwrap().replace("\r\n", "\n");
    let front = Regex::new(r"(?s)^---\n(.*?)\n---\n").unwrap().captures(&text).expect("SKILL.md needs YAML frontmatter")[1].to_string();
    let field = |k: &str| {
        front.lines().find_map(|l| l.split_once(':').filter(|(key, _)| key.trim() == k).map(|(_, v)| v.trim().to_string())).unwrap()
    };
    assert_eq!(field("name"), "board-scripting");
    let desc = field("description");
    assert!(desc.len() > 50 && desc.len() <= 1024);
    let blocks: Vec<String> = Regex::new(r"(?s)```script\n(.*?)```").unwrap().captures_iter(&text).map(|c| c[1].to_string()).collect();
    assert!(!blocks.is_empty());
    for b in blocks {
        parse_script(&b).unwrap_or_else(|e| panic!("{b:?}: {e}"));
    }
    assert!(text.len() < 12000, "keep the agent reference compact");
}

/// Exact messages the guide quotes from the engine; users search their screen for these.
const ENGINE_MESSAGES: &[&str] = &[
    "must come right after a command",
    "@wait cannot be combined with @until/@idle",
    "Mixing 'and' with 'or' in one condition is not supported",
    "is never closed — add an @end line after its block.",
    "finished: {how}",
    "matched {} after",
    "TRUE, running this branch",
    "Timed out after {} ms",
    "settle cut short by timeout",
    "is too complex for {kb} KB of output",
    "Gave up after {} ms",
];

#[test]
fn guide_quotes_real_engine_messages() {
    let src = repo_root().join("crates/comboard-core/src");
    let mut all = String::new();
    for entry in walk(&src) {
        all.push_str(&std::fs::read_to_string(entry).unwrap());
    }
    for m in ENGINE_MESSAGES {
        assert!(all.contains(m), "engine no longer says {m:?}");
    }
}

pub fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p);
        }
    }
    out
}

/// Language claims made in SKILL.md and the guide's reference: (script, parses?).
const SEMANTICS: &[(&str, bool)] = &[
    ("cmd\n@on_timeout abort\n@until \"x\"", true),
    ("cmd\n@until value \"V=([0-9.]+)\" >3.3", true),
    ("cmd\n@until value \"V=([0-9.]+)\" = 3.3", true),
    ("cmd\n@compare", true),
    ("cmd\n@nocompare", true),
    ("cmd\n@until \"> \"\n@idle 300", true),
    ("cmd\n@until \"a\"\n@until \"b\"", false),
    ("cmd\n@expect \"a\"\n@expect \"b\"", true),
    ("cmd\n@wait 100\n@timeout 5s", false),
    ("cmd\n@wait 100\n@until \"x\"", false),
    ("@if \"a\"\n@else\n@else\n@end", false),
    ("@if \"a\"\n@else\n@elif \"b\"\n@end", false),
    ("@break", false),
    ("cmd\n@until timeout", false),
    ("cmd\n@until empty", false),
    ("@if timeout\n@end\n@if empty\n@end", true),
    ("@repeat 2\n  cmd\n@endrepeat\n@if \"x\"\n@endif", true),
    ("@repeat 100001\n@end", false),
    ("@default until off\n@default idle off\n@default nocompare\ncmd", true),
    ("@end", false),
    ("@if \"a\" and \"b\" or \"c\"\n@end", false),
    ("cmd\n@timeout 25h\n@until \"x\"", false),
    ("cmd\n@timeout 1.5s\n@until \"x\"", true),
    ("@until \"x\"", false),
    ("@ctrl c\n@send \"\"\n@sleep 1s\n@log hi\n@stop\n@fail bye", true),
];

#[test]
fn documented_language_rules() {
    for (script, ok) in SEMANTICS {
        assert_eq!(parse_script(script).is_ok(), *ok, "{script:?}");
    }
}

#[test]
fn wait_before_first_command_sets_default() {
    let steps = parse_script("@wait 900\na\nb").unwrap();
    let waits: Vec<i64> = steps.iter().filter(|s| s.is_command()).map(|s| s.wait_ms).collect();
    assert_eq!(waits, [900, 900]);
}

#[test]
fn value_uses_last_match_and_group() {
    let cond = parse_condition(r#"value "T=([0-9.]+)" > 50"#).unwrap();
    assert!(!cond.evaluate("T=60\nT=40", false, false));
    assert!(cond.evaluate("T=40\nT=60", false, false));
    assert!(!cond.evaluate("no temp", false, false));
}

/// UI labels and messages the guide quotes; they must appear verbatim in the Svelte UI.
const UI_TEXTS: &[&str] = &[
    "? Scripting Guide",
    "Script Editor…",
    "✓ Check Script",
    "▶ Dry Run…",
    "Apply Script",
    "▶ Run on Good",
    "▶ Run Test (DUT)",
    "Run Trace…",
    "● Record",
    "■ Stop",
    "Save Recorded…",
    "Snippets",
    "Insert at Cursor",
    "Pattern Tester",
    "Ignore timestamps",
    "Board Says Nothing",
    "✓ Script OK — ",
    "✓ TRUE — this condition matches the sample",
    "It waits: ",
    "Type what the board would print:",
];

#[test]
fn guide_quotes_real_ui_texts() {
    let ui = repo_root().join("ui").join("src");
    let mut all = String::new();
    for p in walk(&ui) {
        if p.extension().is_some_and(|e| e == "svelte" || e == "ts") {
            all.push_str(&std::fs::read_to_string(p).unwrap());
        }
    }
    let missing: Vec<_> = UI_TEXTS.iter().filter(|t| !all.contains(**t)).collect();
    assert!(missing.is_empty(), "the UI no longer shows these texts the guide quotes: {missing:?}");
}
