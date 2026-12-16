//! The condition mini-language used by `@if`, `@elif`, `@until` and `@expect`.
//!
//! ```text
//! condition := term (("and" | "or") term)*        # mixing and/or is rejected
//! term      := "not"* atom
//! atom      := "text" | contains "text" | regex "pattern" | value "pattern" OP number
//!            | timeout | empty | bareword
//! OP        := < | <= | > | >= | == | != | =
//! ```
//!
//! Strings use "double" or 'single' quotes; only the quote character can be escaped.
//! Matching runs on the command output with ANSI codes removed and line endings
//! normalised to `\n`.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use crate::diff::{normalize_line_endings, strip_ansi};
use crate::{pyregex, pytext};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConditionError(pub String);

impl fmt::Display for ConditionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConditionError {}

static NUMBER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?").expect("number regex"));

/// Board output as conditions see it: ANSI codes stripped, line endings unified.
pub fn normalize_output(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    normalize_line_endings(&strip_ansi(text))
}

#[derive(Debug, Clone)]
struct Token {
    text: String,
    quoted: bool,
}

fn tokenize(source: &str) -> Result<Vec<Token>, ConditionError> {
    let c: Vec<char> = source.chars().collect();
    let n = c.len();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < n {
        let ch = c[i];
        if pytext::is_space(ch) {
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            let quote = ch;
            i += 1;
            let mut buf = String::new();
            let mut closed = false;
            while i < n {
                let x = c[i];
                if x == '\\' && i + 1 < n && c[i + 1] == quote {
                    buf.push(quote);
                    i += 2;
                    continue;
                }
                if x == quote {
                    closed = true;
                    i += 1;
                    break;
                }
                buf.push(x);
                i += 1;
            }
            if !closed {
                return Err(ConditionError(format!("Missing closing {quote} quote.")));
            }
            tokens.push(Token { text: buf, quoted: true });
            continue;
        }
        let start = i;
        while i < n && !pytext::is_space(c[i]) && c[i] != '\'' && c[i] != '"' {
            i += 1;
        }
        tokens.push(Token { text: c[start..i].iter().collect(), quoted: false });
    }
    Ok(tokens)
}

fn quote(text: &str) -> String {
    format!("\"{}\"", text.replace('"', "\\\""))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermKind {
    Contains,
    Regex,
    Value,
    Timeout,
    Empty,
}

#[derive(Debug, Clone)]
pub struct ConditionTerm {
    pub kind: TermKind,
    pub text: String,
    pub op: String,
    pub number: f64,
    pub negate: bool,
    pattern: Option<pyregex::ScaledRegex>,
}

impl ConditionTerm {
    fn simple(kind: TermKind, text: String, negate: bool) -> Self {
        Self { kind, text, op: String::new(), number: 0.0, negate, pattern: None }
    }

    pub fn describe(&self) -> String {
        let body = match self.kind {
            TermKind::Contains => quote(&self.text),
            TermKind::Regex => format!("regex {}", quote(&self.text)),
            TermKind::Value => format!("value {} {} {}", quote(&self.text), self.op, pytext::format_g(self.number)),
            TermKind::Timeout => "timeout".into(),
            TermKind::Empty => "empty".into(),
        };
        if self.negate { format!("not {body}") } else { body }
    }

    /// Why a regex search gave up (backtracking limit on very large output, ...).
    fn regex_error(&self, output: &str, err: &fancy_regex::Error) -> String {
        let kb = output.len().div_ceil(1024);
        format!("regex {} is too complex for {kb} KB of output ({err})", quote(&self.text))
    }

    /// `Ok((matched, why))` before `not` is applied, or `Err(reason)` when the term
    /// could not be evaluated.
    fn raw_eval(&self, output: &str, timed_out: bool) -> Result<(bool, String), String> {
        Ok(match self.kind {
            TermKind::Contains => {
                let found = output.contains(self.text.as_str());
                (found, if found { "found" } else { "not found" }.into())
            }
            TermKind::Regex => {
                let re = self.pattern.as_ref().expect("compiled pattern").for_haystack(output);
                match re.find(output).map_err(|e| self.regex_error(output, &e))? {
                    None => (false, "no match".into()),
                    Some(m) => {
                        let mut snippet = m.as_str().to_string();
                        if pytext::char_len(&snippet) > 40 {
                            snippet = format!("{}...", pytext::take_chars(&snippet, 37));
                        }
                        (true, format!("matched {}", quote(&snippet)))
                    }
                }
            }
            TermKind::Value => {
                let re = self.pattern.as_ref().expect("compiled pattern").for_haystack(output);
                // The last match counts, so an error part-way must not leave an earlier one.
                let mut last = None;
                for caps in re.captures_iter(output) {
                    last = Some(caps.map_err(|e| self.regex_error(output, &e))?);
                }
                let Some(caps) = last else {
                    return Ok((false, "pattern not found".into()));
                };
                let captured = caps.get(1).or_else(|| caps.get(0)).map_or("", |m| m.as_str());
                let Some(num) = NUMBER_RE.find(captured) else {
                    return Ok((false, format!("no number in {}", quote(captured))));
                };
                let value = pytext::parse_float(num.as_str()).unwrap_or(f64::NAN);
                let ok = match self.op.as_str() {
                    "<" => value < self.number,
                    "<=" => value <= self.number,
                    ">" => value > self.number,
                    ">=" => value >= self.number,
                    "==" | "=" => value == self.number,
                    "!=" => value != self.number,
                    _ => false,
                };
                (ok, format!("value is {}", pytext::format_g(value)))
            }
            TermKind::Timeout => (timed_out, if timed_out { "timed out" } else { "did not time out" }.into()),
            TermKind::Empty => {
                let empty = pytext::strip(output).is_empty();
                (empty, if empty { "no output" } else { "has output" }.into())
            }
        })
    }

    /// The term's verdict, or `Err(reason)` if it could not be evaluated. An error is
    /// never inverted by `not`.
    pub fn check(&self, output: &str, timed_out: bool) -> Result<bool, String> {
        self.raw_eval(output, timed_out).map(|(ok, _)| ok != self.negate)
    }

    /// The term's verdict; a term that could not be evaluated is false (fails closed).
    pub fn evaluate(&self, output: &str, timed_out: bool) -> bool {
        self.check(output, timed_out).unwrap_or(false)
    }

    pub fn explain(&self, output: &str, timed_out: bool) -> String {
        match self.raw_eval(output, timed_out) {
            Ok((ok, why)) => {
                let fin = ok != self.negate;
                format!("{} → {} ({why})", self.describe(), if fin { "TRUE" } else { "false" })
            }
            Err(e) => format!("{} → false (error: {e})", self.describe()),
        }
    }
}

/// A parsed condition.
#[derive(Debug, Clone)]
pub struct Condition {
    pub source: String,
    pub terms: Vec<ConditionTerm>,
    pub joiner: String,
}

impl Condition {
    /// True if the condition refers to timeout/empty (meaningless while waiting in `@until`).
    pub fn uses_status_terms(&self) -> bool {
        self.terms.iter().any(|t| matches!(t.kind, TermKind::Timeout | TermKind::Empty))
    }

    pub fn describe(&self) -> String {
        self.terms.iter().map(ConditionTerm::describe).collect::<Vec<_>>().join(&format!(" {} ", self.joiner))
    }

    /// Evaluate against raw output (normalised here) or already-normalised output.
    ///
    /// `Err(reason)` means the verdict depends on a term that could not be evaluated
    /// (e.g. a regex that hit its backtracking limit). A term that errors counts as
    /// neither true nor false: the result is `Ok` only if the other terms decide it.
    pub fn check(&self, output: &str, timed_out: bool, normalized: bool) -> Result<bool, String> {
        let owned;
        let text = if normalized {
            output
        } else {
            owned = normalize_output(output);
            &owned
        };
        // `decisive` ends the evaluation: true for "or", false for "and".
        let decisive = self.joiner == "or";
        let mut error = None;
        for term in &self.terms {
            match term.check(text, timed_out) {
                Ok(v) if v == decisive => return Ok(decisive),
                Ok(_) => {}
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        match error {
            Some(e) => Err(e),
            None => Ok(!decisive),
        }
    }

    /// Like [`Condition::check`], but a condition that could not be evaluated is false
    /// (fails closed, whatever `not` says).
    pub fn evaluate(&self, output: &str, timed_out: bool, normalized: bool) -> bool {
        self.check(output, timed_out, normalized).unwrap_or(false)
    }

    /// One human-readable line per term.
    pub fn explain(&self, output: &str, timed_out: bool) -> Vec<String> {
        let text = normalize_output(output);
        self.terms.iter().map(|t| t.explain(&text, timed_out)).collect()
    }
}

fn compile_regex(text: &str) -> Result<pyregex::ScaledRegex, ConditionError> {
    pyregex::ScaledRegex::new(text).map_err(|e| ConditionError(format!("Invalid regex {}: {e}.", quote(text))))
}

fn parse_number(text: &str) -> Result<f64, ConditionError> {
    pytext::parse_float(text).ok_or_else(|| ConditionError(format!("Expected a number but got '{text}'.")))
}

/// Parse a condition string.
pub fn parse_condition(source: &str) -> Result<Condition, ConditionError> {
    let src = pytext::strip(source);
    if src.is_empty() {
        return Err(ConditionError(r#"Missing condition. Example: "OK"  or  contains "ERROR"  or  timeout"#.into()));
    }
    let tokens = tokenize(src)?;
    let mut pos = 0;

    let is_kw = |tok: Option<&Token>, words: &[&str]| {
        tok.is_some_and(|t| !t.quoted && words.contains(&t.text.to_lowercase().as_str()))
    };

    let take = |pos: &mut usize, what: &str| -> Result<Token, ConditionError> {
        let tok = tokens.get(*pos).cloned().ok_or_else(|| ConditionError(format!("Expected {what} at the end of the condition.")))?;
        *pos += 1;
        Ok(tok)
    };

    let parse_term = |pos: &mut usize| -> Result<ConditionTerm, ConditionError> {
        let mut negate = false;
        while is_kw(tokens.get(*pos), &["not"]) {
            *pos += 1;
            negate = !negate;
        }
        let tok = take(pos, "a condition")?;
        if tok.quoted {
            return Ok(ConditionTerm::simple(TermKind::Contains, tok.text, negate));
        }
        let word = tok.text.to_lowercase();
        match word.as_str() {
            "contains" => {
                let arg = take(pos, r#"the text to look for, e.g. contains "OK""#)?;
                Ok(ConditionTerm::simple(TermKind::Contains, arg.text, negate))
            }
            "regex" | "matches" => {
                let arg = take(pos, r#"a regex pattern, e.g. regex "v\d+\.\d+""#)?;
                let pattern = compile_regex(&arg.text)?;
                Ok(ConditionTerm { pattern: Some(pattern), ..ConditionTerm::simple(TermKind::Regex, arg.text, negate) })
            }
            "value" | "number" => {
                let arg = take(pos, r#"a regex pattern, e.g. value "V=([0-9.]+)" > 3.2"#)?;
                let pattern = compile_regex(&arg.text)?;
                let op_tok = take(pos, "a comparison (<, <=, >, >=, ==, !=)")?;
                if op_tok.quoted {
                    return Err(ConditionError(format!(
                        "Expected a comparison (<, <=, >, >=, ==, !=) but got {}.",
                        quote(&op_tok.text)
                    )));
                }
                let op = ["<=", ">=", "==", "!=", "<", ">", "="]
                    .into_iter()
                    .find(|o| op_tok.text.starts_with(o))
                    .ok_or_else(|| {
                        ConditionError(format!("Expected a comparison (<, <=, >, >=, ==, !=) but got '{}'.", op_tok.text))
                    })?;
                let num_text = &op_tok.text[op.len()..];
                let number = if num_text.is_empty() { parse_number(&take(pos, "a number")?.text)? } else { parse_number(num_text)? };
                Ok(ConditionTerm {
                    kind: TermKind::Value,
                    text: arg.text,
                    op: op.to_string(),
                    number,
                    negate,
                    pattern: Some(pattern),
                })
            }
            "timeout" | "timedout" | "timed_out" => Ok(ConditionTerm::simple(TermKind::Timeout, String::new(), negate)),
            "empty" => Ok(ConditionTerm::simple(TermKind::Empty, String::new(), negate)),
            "and" | "or" | "not" => Err(ConditionError(format!("'{}' needs something to check on both sides.", tok.text))),
            _ => Ok(ConditionTerm::simple(TermKind::Contains, tok.text, negate)),
        }
    };

    let mut terms = vec![parse_term(&mut pos)?];
    let mut joiner: Option<String> = None;
    while pos < tokens.len() {
        let tok = take(&mut pos, "and/or")?;
        if !is_kw(Some(&tok), &["and", "or"]) {
            return Err(ConditionError(format!(
                "Unexpected '{}'. Put text in quotes, e.g. \"{}\", or join checks with 'and' / 'or'.",
                tok.text, tok.text
            )));
        }
        let word = tok.text.to_lowercase();
        if joiner.as_ref().is_some_and(|j| *j != word) {
            return Err(ConditionError(
                "Mixing 'and' with 'or' in one condition is not supported. Use a nested @if block instead.".into(),
            ));
        }
        joiner = Some(word);
        terms.push(parse_term(&mut pos)?);
    }
    Ok(Condition { source: src.to_string(), terms, joiner: joiner.unwrap_or_else(|| "and".into()) })
}

/// Parse and evaluate a condition, returning the result and one explanation line per term.
pub fn explain_condition(source: &str, output: &str, timed_out: bool) -> Result<(bool, Vec<String>), ConditionError> {
    let cond = parse_condition(source)?;
    let result = cond.evaluate(output, timed_out, false);
    let mut lines = cond.explain(output, timed_out);
    if cond.terms.len() > 1 {
        lines.push(format!("Combined with '{}' → {}", cond.joiner, if result { "TRUE" } else { "false" }));
    }
    Ok((result, lines))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Output on which `BAD` backtracks exponentially, whatever the budget.
    fn evil(tail: &str) -> String {
        format!("{}c\n{tail}", "a".repeat(30))
    }

    const BAD: &str = r#"regex "(\w+)+(?=\1)b""#;

    #[test]
    fn regex_errors_fail_closed_even_when_negated() {
        let out = evil("FAULT 7\n");
        for src in [format!("not {BAD}"), BAD.to_string()] {
            let cond = parse_condition(&src).unwrap();
            let err = cond.check(&out, false, true).unwrap_err();
            assert!(err.contains("too complex for 1 KB of output"), "{err}");
            assert!(!cond.evaluate(&out, false, true), "{src}");
            let (ok, lines) = explain_condition(&src, &out, false).unwrap();
            assert!(!ok);
            assert!(lines[0].contains("→ false (error: regex"), "{lines:?}");
        }
        // Without the explosive run it evaluates normally.
        let cond = parse_condition(&format!("not {BAD}")).unwrap();
        assert_eq!(cond.check("ab ab", false, true), Ok(true));
        assert_eq!(cond.check("xbb", false, true), Ok(false));
    }

    #[test]
    fn look_around_on_long_output_evaluates() {
        // About 400 KB: the backtracking budget grows with the output, so an ordinary
        // look-behind scan does not run out of it.
        let out = format!("{}FAULT 7\n", "line ok\n".repeat(50_000));
        assert_eq!(parse_condition(r#"not regex "(?<=FAULT )\d""#).unwrap().check(&out, false, true), Ok(false));
        assert_eq!(parse_condition(r#"value "(?<!no )FAULT (\d+)" == 7"#).unwrap().check(&out, false, true), Ok(true));
    }

    #[test]
    fn value_stops_at_the_first_regex_error() {
        // An error part-way through must not leave the stale first reading (20) as "last".
        let out = format!("temp=20\n{}", evil("temp=90\n"));
        let cond = parse_condition(r#"value "temp=(\d+)|(\w+)+(?=\2)b" < 50"#).unwrap();
        assert!(cond.check(&out, false, true).is_err());
        assert_eq!(cond.check("temp=20\n", false, true), Ok(true));
        let cond = parse_condition(r#"not value "temp=(\d+)|(\w+)+(?=\2)b" < 50"#).unwrap();
        assert!(cond.check(&out, false, true).is_err());
        assert!(!cond.evaluate(&out, false, true));
    }

    #[test]
    fn other_terms_can_still_decide_the_result() {
        let out = evil("READY\n");
        let check = |src: String| parse_condition(&src).unwrap().check(&out, false, true);
        assert_eq!(check(format!(r#""READY" or {BAD}"#)), Ok(true));
        assert_eq!(check(format!(r#"{BAD} or "READY""#)), Ok(true));
        assert_eq!(check(format!(r#"{BAD} and "MISSING""#)), Ok(false));
        assert!(check(format!(r#"{BAD} or "MISSING""#)).is_err());
        assert!(check(format!(r#""READY" and not {BAD}"#)).is_err());
    }
}
