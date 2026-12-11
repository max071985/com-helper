//! Python text semantics, the diff engine and conditions must match the Python goldens.

mod common;

use comboard_core::conditions::{explain_condition, parse_condition};
use comboard_core::diff::{
    DiffOptions, compute_inline_spans, compute_side_by_side_diff, format_unified_diff, normalize_for_compare, strip_ansi,
};
use comboard_core::pytext;
use common::{golden, s};
use serde_json::{Value, json};

#[test]
fn python_text_helpers() {
    let g = golden("pytext");
    for case in g["splitlines"].as_array().unwrap() {
        let got: Vec<&str> = pytext::splitlines(s(&case[0]));
        assert_eq!(json!(got), case[1], "splitlines {:?}", case[0]);
    }
    for case in g["strip"].as_array().unwrap() {
        assert_eq!(pytext::strip(s(&case[0])), s(&case[1]), "strip {:?}", case[0]);
    }
    for case in g["split_ws"].as_array().unwrap() {
        assert_eq!(json!(pytext::split_ws(s(&case[0]))), case[1], "split {:?}", case[0]);
    }
    for case in g["format_g"].as_array().unwrap() {
        let x = match &case[0] {
            Value::String(sp) => match sp.as_str() { "inf" => f64::INFINITY, "-inf" => f64::NEG_INFINITY, _ => f64::NAN },
            v => v.as_f64().unwrap(),
        };
        assert_eq!(pytext::format_g(x), s(&case[1]), "format_g {x}");
    }
    for case in g["round"].as_array().unwrap() {
        assert_eq!(pytext::round_half_even(case[0].as_f64().unwrap()), case[1].as_i64().unwrap(), "round {}", case[0]);
    }
    for case in g["repr"].as_array().unwrap() {
        assert_eq!(pytext::repr(s(&case[0])), s(&case[1]), "repr {:?}", case[0]);
    }
    for case in g["float"].as_array().unwrap() {
        let got = pytext::parse_float(s(&case[0]));
        match (&case[1]["ok"], &case[1]["special"]) {
            (Value::Number(n), _) => assert_eq!(got, n.as_f64(), "float {:?}", case[0]),
            (_, Value::String(sp)) => {
                let g = got.unwrap_or_else(|| panic!("float {:?} should parse", case[0]));
                assert_eq!(pytext::float_repr(g), *sp, "float {:?}", case[0]);
            }
            _ => assert_eq!(got, None, "float {:?} should fail", case[0]),
        }
    }
    for case in g["int"].as_array().unwrap() {
        assert_eq!(pytext::parse_int(s(&case[0])), case[1]["ok"].as_i64(), "int {:?}", case[0]);
    }
    for case in g["fixed"].as_array().unwrap() {
        let x = case[0].as_f64().unwrap();
        assert_eq!(format!("{x:8.3}"), s(&case[1]), "8.3f {x}");
        assert_eq!(format!("{x:.0}"), s(&case[2]), ".0f {x}");
        assert_eq!(format!("{x:.1}"), s(&case[3]), ".1f {x}");
    }
}

fn opts(v: &Value) -> DiffOptions {
    let mut o: Value = serde_json::to_value(DiffOptions::default()).unwrap();
    for (k, val) in v.as_object().unwrap() {
        o[k] = val.clone();
    }
    serde_json::from_value(o).unwrap()
}

#[test]
fn diff_engine_matches_python() {
    let g = golden("diff");
    for case in g["pairs"].as_array().unwrap() {
        let o = opts(&case["options"]);
        let (good, test) = (s(&case["good"]), s(&case["test"]));
        let res = compute_side_by_side_diff(good, test, &o);
        let rows: Vec<Value> = res
            .rows
            .iter()
            .map(|r| {
                json!([r.kind.as_str(), r.good_lineno, r.good_text, r.test_lineno, r.test_text,
                       r.good_spans.iter().map(|&(a, b)| json!([a, b])).collect::<Vec<_>>(),
                       r.test_spans.iter().map(|&(a, b)| json!([a, b])).collect::<Vec<_>>(), r.is_separator])
            })
            .collect();
        let ctx = format!("good={good:?} test={test:?} opts={}", case["options"]);
        assert_eq!(json!(rows), case["rows"], "rows {ctx}");
        assert_eq!(json!(res.hunk_indices), case["hunks"], "hunks {ctx}");
        assert_eq!(serde_json::to_value(res.stats).unwrap(), case["stats"], "stats {ctx}");
        assert_eq!(format_unified_diff(good, test, &o, "Known-Good Board", "Test Board"), s(&case["unified"]), "unified {ctx}");
        assert_eq!(format_unified_diff(good, test, &o, "A", "B"), s(&case["unified_labels"]), "labels {ctx}");
    }
    for case in g["normalize"].as_array().unwrap() {
        assert_eq!(normalize_for_compare(s(&case[0]), &opts(&case[1])), s(&case[2]), "normalize {:?} {}", case[0], case[1]);
    }
    for case in g["ansi"].as_array().unwrap() {
        assert_eq!(strip_ansi(s(&case[0])), s(&case[1]));
    }
    for case in g["inline"].as_array().unwrap() {
        let (a, b) = compute_inline_spans(s(&case[0]), s(&case[1]));
        assert_eq!(json!(a.iter().map(|&(x, y)| json!([x, y])).collect::<Vec<_>>()), case[2]);
        assert_eq!(json!(b.iter().map(|&(x, y)| json!([x, y])).collect::<Vec<_>>()), case[3]);
    }
}

#[test]
fn conditions_match_python() {
    let cases = golden("conditions");
    let mut checked = 0;
    for case in cases.as_array().unwrap() {
        let (cond, output, timed_out) = (s(&case["cond"]), s(&case["output"]), case["timed_out"].as_bool().unwrap());
        let ctx = format!("cond={cond:?} output={output:?} timed_out={timed_out}");
        if let Some(err) = case.get("error") {
            let got = parse_condition(cond).err().unwrap_or_else(|| panic!("expected error {err} for {ctx}")).0;
            let want = s(err);
            if want.starts_with("Invalid regex") {
                let prefix = &want[..want.find("\": ").map_or(want.len(), |i| i + 1)];
                assert!(got.starts_with(prefix), "{ctx}: got {got:?}, want prefix {prefix:?}");
            } else {
                assert_eq!(got, want, "{ctx}");
            }
            continue;
        }
        let parsed = parse_condition(cond).unwrap_or_else(|e| panic!("{ctx}: unexpected error {e}"));
        let (ok, lines) = explain_condition(cond, output, timed_out).unwrap();
        assert_eq!(ok, case["result"].as_bool().unwrap(), "result {ctx}");
        assert_eq!(json!(lines), case["lines"], "lines {ctx}");
        assert_eq!(parsed.describe(), s(&case["describe"]), "describe {ctx}");
        assert_eq!(parsed.source, s(&case["source"]), "source {ctx}");
        assert_eq!(parsed.uses_status_terms(), case["uses_status_terms"].as_bool().unwrap());
        assert_eq!(parsed.joiner, s(&case["joiner"]));
        checked += 1;
    }
    assert!(checked > 1000, "only {checked} condition cases checked");
}
