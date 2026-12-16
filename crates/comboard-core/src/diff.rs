//! Log normalisation and the side-by-side diff between the Known-Good and Test board.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::pytext;
use crate::seqmatch::{SequenceMatcher, Tag, unified_diff};

static ANSI_ESCAPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").expect("ansi regex"));

static TIMESTAMP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?:",
        r"\[\s*\d+(?:\.\d+)?\s*\]",
        r"|\(\s*\d+(?:\.\d+)?\s*\)",
        r"|\b\d{4}-\d{2}-\d{2}[T\s]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?Z?",
        r"|\b\d{2}:\d{2}:\d{2}(?:[.,]\d+)?",
        r")"
    ))
    .expect("timestamp regex")
});

/// How logs are normalised and how the diff is presented.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DiffOptions {
    pub strip_ansi: bool,
    pub ignore_whitespace: bool,
    pub ignore_timestamps: bool,
    pub ignore_blank_lines: bool,
    pub ignore_case: bool,
    pub diffs_only: bool,
    pub context_lines: usize,
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            strip_ansi: true,
            ignore_whitespace: false,
            ignore_timestamps: false,
            ignore_blank_lines: false,
            ignore_case: false,
            diffs_only: false,
            context_lines: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RowKind {
    Equal,
    Replace,
    Delete,
    Insert,
    Separator,
}

impl RowKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RowKind::Equal => "equal",
            RowKind::Replace => "replace",
            RowKind::Delete => "delete",
            RowKind::Insert => "insert",
            RowKind::Separator => "separator",
        }
    }
}

/// One aligned row. Spans are code-point ranges `(start, end)` within the text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffRow {
    pub kind: RowKind,
    pub good_lineno: Option<usize>,
    pub good_text: String,
    pub test_lineno: Option<usize>,
    pub test_text: String,
    pub good_spans: Vec<(usize, usize)>,
    pub test_spans: Vec<(usize, usize)>,
    pub is_separator: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct DiffStats {
    pub equal_lines: usize,
    pub changed_lines: usize,
    pub missing_lines: usize,
    pub extra_lines: usize,
    pub hunk_count: usize,
    pub is_identical: bool,
    pub has_both: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffResult {
    pub rows: Vec<DiffRow>,
    pub hunk_indices: Vec<usize>,
    pub stats: DiffStats,
}

/// CRLF and lone CR become LF.
pub fn normalize_line_endings(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// Remove ANSI CSI and OSC escape sequences.
pub fn strip_ansi(text: &str) -> String {
    ANSI_ESCAPE_RE.replace_all(text, "").into_owned()
}

/// Normalise line endings, optionally strip ANSI codes, and split into lines.
pub fn split_log_lines(text: &str, strip_ansi_codes: bool) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    let mut cleaned = normalize_line_endings(text);
    if strip_ansi_codes {
        cleaned = strip_ansi(&cleaned);
    }
    pytext::splitlines(&cleaned).into_iter().map(str::to_string).collect()
}

/// The comparison key for a line (display text is never changed).
pub fn normalize_for_compare(line: &str, options: &DiffOptions) -> String {
    let mut key = line.to_string();
    if options.ignore_timestamps {
        key = TIMESTAMP_RE.replace_all(&key, "<TS>").into_owned();
    }
    if options.ignore_whitespace {
        key = pytext::split_ws(&key).join(" ");
    }
    if options.ignore_case {
        key = key.to_lowercase();
    }
    key
}

/// Character-level highlight spans `(start, end)` for a changed pair of lines.
pub type InlineSpans = (Vec<(usize, usize)>, Vec<(usize, usize)>);

/// Character-level highlight spans for a changed pair of lines.
pub fn compute_inline_spans(a: &str, b: &str) -> InlineSpans {
    let ac: Vec<char> = a.chars().collect();
    let bc: Vec<char> = b.chars().collect();
    let sm = SequenceMatcher::new(&ac, &bc, false);
    let mut a_spans = Vec::new();
    let mut b_spans = Vec::new();
    for op in sm.opcodes() {
        if op.tag == Tag::Equal {
            continue;
        }
        if op.i2 > op.i1 {
            a_spans.push((op.i1, op.i2));
        }
        if op.j2 > op.j1 {
            b_spans.push((op.j1, op.j2));
        }
    }
    (a_spans, b_spans)
}

struct Prepared {
    lineno: usize,
    text: String,
    key: String,
}

fn prepare_lines(text: &str, options: &DiffOptions) -> Vec<Prepared> {
    split_log_lines(text, options.strip_ansi)
        .into_iter()
        .enumerate()
        .filter(|(_, line)| !(options.ignore_blank_lines && pytext::strip(line).is_empty()))
        .map(|(i, line)| Prepared { lineno: i + 1, key: normalize_for_compare(&line, options), text: line })
        .collect()
}

fn is_diff(kind: RowKind) -> bool {
    !matches!(kind, RowKind::Equal | RowKind::Separator)
}

fn find_hunk_indices(rows: &[DiffRow]) -> Vec<usize> {
    let mut indices = Vec::new();
    let mut in_hunk = false;
    for (idx, row) in rows.iter().enumerate() {
        let d = is_diff(row.kind);
        if d && !in_hunk {
            indices.push(idx);
            in_hunk = true;
        } else if !d {
            in_hunk = false;
        }
    }
    indices
}

fn separator() -> DiffRow {
    DiffRow {
        kind: RowKind::Separator,
        good_lineno: None,
        good_text: "···".into(),
        test_lineno: None,
        test_text: "···".into(),
        good_spans: vec![],
        test_spans: vec![],
        is_separator: true,
    }
}

fn filter_diffs_only(rows: Vec<DiffRow>, context_lines: usize) -> Vec<DiffRow> {
    if rows.is_empty() {
        return rows;
    }
    let mut keep = vec![false; rows.len()];
    for (idx, row) in rows.iter().enumerate() {
        if row.kind != RowKind::Equal {
            let start = idx.saturating_sub(context_lines);
            let end = idx.saturating_add(context_lines).saturating_add(1).min(rows.len());
            keep[start..end].iter_mut().for_each(|k| *k = true);
        }
    }
    let mut filtered = Vec::new();
    let mut in_gap = false;
    for (idx, row) in rows.into_iter().enumerate() {
        if keep[idx] {
            if in_gap && !filtered.is_empty() {
                filtered.push(separator());
            }
            filtered.push(row);
            in_gap = false;
        } else {
            in_gap = true;
        }
    }
    filtered
}

fn row(kind: RowKind, good: Option<&Prepared>, test: Option<&Prepared>) -> DiffRow {
    DiffRow {
        kind,
        good_lineno: good.map(|p| p.lineno),
        good_text: good.map(|p| p.text.clone()).unwrap_or_default(),
        test_lineno: test.map(|p| p.lineno),
        test_text: test.map(|p| p.text.clone()).unwrap_or_default(),
        good_spans: vec![],
        test_spans: vec![],
        is_separator: false,
    }
}

/// Aligned side-by-side diff between the Known-Good and Test logs.
pub fn compute_side_by_side_diff(good_text: &str, test_text: &str, opts: &DiffOptions) -> DiffResult {
    let good = prepare_lines(good_text, opts);
    let test = prepare_lines(test_text, opts);
    let has_both = !good.is_empty() && !test.is_empty();
    let good_keys: Vec<&str> = good.iter().map(|p| p.key.as_str()).collect();
    let test_keys: Vec<&str> = test.iter().map(|p| p.key.as_str()).collect();
    let sm = SequenceMatcher::new(&good_keys, &test_keys, false);

    let mut rows = Vec::new();
    let (mut equal, mut changed, mut missing, mut extra) = (0, 0, 0, 0);
    for op in sm.opcodes() {
        match op.tag {
            Tag::Equal => {
                for (g, t) in (op.i1..op.i2).zip(op.j1..op.j2) {
                    rows.push(row(RowKind::Equal, Some(&good[g]), Some(&test[t])));
                    equal += 1;
                }
            }
            Tag::Delete => {
                for g in &good[op.i1..op.i2] {
                    rows.push(row(RowKind::Delete, Some(g), None));
                    missing += 1;
                }
            }
            Tag::Insert => {
                for t in &test[op.j1..op.j2] {
                    rows.push(row(RowKind::Insert, None, Some(t)));
                    extra += 1;
                }
            }
            Tag::Replace => {
                let (len_g, len_t) = (op.i2 - op.i1, op.j2 - op.j1);
                let paired = len_g.min(len_t);
                for off in 0..paired {
                    let (g, t) = (&good[op.i1 + off], &test[op.j1 + off]);
                    let mut r = row(RowKind::Replace, Some(g), Some(t));
                    (r.good_spans, r.test_spans) = compute_inline_spans(&g.text, &t.text);
                    rows.push(r);
                    changed += 1;
                }
                for off in paired..len_g {
                    rows.push(row(RowKind::Delete, Some(&good[op.i1 + off]), None));
                    missing += 1;
                }
                for off in paired..len_t {
                    rows.push(row(RowKind::Insert, None, Some(&test[op.j1 + off])));
                    extra += 1;
                }
            }
        }
    }
    let hunk_count = find_hunk_indices(&rows).len();
    let is_identical = has_both && changed == 0 && missing == 0 && extra == 0;
    let stats = DiffStats {
        equal_lines: equal,
        changed_lines: changed,
        missing_lines: missing,
        extra_lines: extra,
        hunk_count,
        is_identical,
        has_both,
    };
    let visible = if opts.diffs_only && !is_identical && has_both { filter_diffs_only(rows, opts.context_lines) } else { rows };
    let hunk_indices = find_hunk_indices(&visible);
    DiffResult { rows: visible, hunk_indices, stats }
}

/// A human-readable unified diff report with summary statistics.
///
/// Python parity (pinned by `tests/golden/diff.json`): the summary honours every option,
/// but the body is `difflib.unified_diff` over the display text, so it still lists lines
/// that `ignore_whitespace` / `ignore_case` / `ignore_timestamps` treat as equal. Exports
/// should use `format_normalized_diff`, whose body agrees with the verdict.
pub fn format_unified_diff(good_text: &str, test_text: &str, opts: &DiffOptions, good_label: &str, test_label: &str) -> String {
    let result = compute_side_by_side_diff(good_text, test_text, opts);
    let good: Vec<String> = prepare_lines(good_text, opts).into_iter().map(|p| p.text).collect();
    let test: Vec<String> = prepare_lines(test_text, opts).into_iter().map(|p| p.text).collect();
    let diff_lines = unified_diff(&good, &test, good_label, test_label);
    report_text(&result.stats, diff_lines, good_label, test_label)
}

/// A unified diff report whose body matches the verdict and the side-by-side view: lines
/// are paired on the same normalised keys, with the same matcher settings (no autojunk),
/// so lines the options treat as equal never show up as changes. The original text is
/// printed. Same layout as `format_unified_diff` (3 lines of context).
pub fn format_normalized_diff(good_text: &str, test_text: &str, opts: &DiffOptions, good_label: &str, test_label: &str) -> String {
    let result = compute_side_by_side_diff(good_text, test_text, opts);
    let good = prepare_lines(good_text, opts);
    let test = prepare_lines(test_text, opts);
    let good_keys: Vec<&str> = good.iter().map(|p| p.key.as_str()).collect();
    let test_keys: Vec<&str> = test.iter().map(|p| p.key.as_str()).collect();
    let sm = SequenceMatcher::new(&good_keys, &test_keys, false);
    let mut diff_lines = Vec::new();
    for (gi, group) in sm.grouped_opcodes(3).into_iter().enumerate() {
        if gi == 0 {
            diff_lines.push(format!("--- {good_label}"));
            diff_lines.push(format!("+++ {test_label}"));
        }
        let (first, last) = (group[0], group[group.len() - 1]);
        diff_lines.push(format!("@@ -{} +{} @@", unified_range(first.i1, last.i2), unified_range(first.j1, last.j2)));
        for c in group {
            if c.tag == Tag::Equal {
                diff_lines.extend(good[c.i1..c.i2].iter().map(|p| format!(" {}", p.text)));
                continue;
            }
            if matches!(c.tag, Tag::Replace | Tag::Delete) {
                diff_lines.extend(good[c.i1..c.i2].iter().map(|p| format!("-{}", p.text)));
            }
            if matches!(c.tag, Tag::Replace | Tag::Insert) {
                diff_lines.extend(test[c.j1..c.j2].iter().map(|p| format!("+{}", p.text)));
            }
        }
    }
    report_text(&result.stats, diff_lines, good_label, test_label)
}

/// A hunk range as `difflib` writes it (`start,length`, 1-based).
fn unified_range(start: usize, stop: usize) -> String {
    let length = stop - start;
    match length {
        0 => format!("{start},0"),
        1 => (start + 1).to_string(),
        _ => format!("{},{length}", start + 1),
    }
}

fn report_text(s: &DiffStats, diff_lines: Vec<String>, good_label: &str, test_label: &str) -> String {
    let mut lines = vec![
        format!("# Comparison: {good_label} vs {test_label}"),
        format!(
            "# Summary: equal={}, changed={}, missing={}, extra={}, hunks={}",
            s.equal_lines, s.changed_lines, s.missing_lines, s.extra_lines, s.hunk_count
        ),
        String::new(),
    ];
    if diff_lines.is_empty() {
        lines.push("No differences found.".into());
    } else {
        lines.extend(diff_lines);
    }
    lines.join("\n") + "\n"
}

/// Default labels used by the app's "Export Diff".
pub const GOOD_LABEL: &str = "Known-Good Board";
pub const TEST_LABEL: &str = "Test Board";

/// A piece of a line for display: highlighted (changed characters) or not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Segment {
    pub text: String,
    pub hl: bool,
}

/// Split a line into display segments from code-point spans (JS strings are UTF-16,
/// so the UI never receives raw indices).
pub fn segments(text: &str, spans: &[(usize, usize)]) -> Vec<Segment> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut pos = 0;
    for &(start, end) in spans {
        let (start, end) = (start.min(chars.len()), end.min(chars.len()));
        if start > pos {
            out.push(Segment { text: chars[pos..start].iter().collect(), hl: false });
        }
        if end > start {
            out.push(Segment { text: chars[start..end].iter().collect(), hl: true });
        }
        pos = pos.max(end);
    }
    if pos < chars.len() || out.is_empty() {
        out.push(Segment { text: chars[pos.min(chars.len())..].iter().collect(), hl: false });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_lines_saturates_without_overflow() {
        let opts = DiffOptions { diffs_only: true, context_lines: usize::MAX, ..DiffOptions::default() };
        let res = compute_side_by_side_diff("a\nb\nc", "a\nx\nc", &opts);
        assert_eq!(res.stats.changed_lines, 1);
    }

    #[test]
    fn normalized_report_body_agrees_with_the_verdict() {
        let opts = DiffOptions { ignore_whitespace: true, ignore_case: true, ..DiffOptions::default() };
        let report = format_normalized_diff("  lead\ntrail  \n", "LEAD\ntrail\n", &opts, "A", "B");
        assert_eq!(report, "# Comparison: A vs B\n# Summary: equal=2, changed=0, missing=0, extra=0, hunks=0\n\nNo differences found.\n");

        // Lines equal after normalisation are context; real changes print the original text.
        let good = "boot 12:00:01\nver 1.0\nok\n";
        let test = "boot 13:14:15\nver 1.1\nok\n";
        let opts = DiffOptions { ignore_timestamps: true, ..DiffOptions::default() };
        let report = format_normalized_diff(good, test, &opts, "A", "B");
        assert!(report.contains("@@ -1,3 +1,3 @@\n boot 12:00:01\n-ver 1.0\n+ver 1.1\n ok\n"), "{report}");
        assert!(report.contains("changed=1"), "{report}");
    }

    #[test]
    fn normalized_report_matches_the_python_layout_without_options() {
        let cases = [("", ""), ("a\n", ""), ("", "b\n"), ("a\nb\nc\n", "a\nx\nc\n"), ("1\n2\n3\n4\n5\n6\n7\n8\n9\n", "1\n2\n3\nX\n5\n6\n7\n8\n9\nY\n")];
        for (good, test) in cases {
            let opts = DiffOptions::default();
            assert_eq!(format_normalized_diff(good, test, &opts, "A", "B"), format_unified_diff(good, test, &opts, "A", "B"), "{good:?} {test:?}");
        }
    }

    #[test]
    fn normalized_report_shows_ansi_only_changes_when_strip_ansi_is_off() {
        // A step that fails only on colour codes when strip_ansi is off must show the change.
        let opts = DiffOptions { strip_ansi: false, ..DiffOptions::default() };
        let report = format_normalized_diff("ok\n", "\x1b[32mok\x1b[0m\n", &opts, "A", "B");
        assert!(report.contains("-ok\n+\x1b[32mok\x1b[0m\n"), "{report}");
    }
}
