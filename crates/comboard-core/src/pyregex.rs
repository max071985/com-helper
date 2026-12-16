//! Python `re` patterns on top of `fancy-regex`.
//!
//! Users write `regex "…"` / `value "…"` conditions in Python's dialect (the original
//! app was Python, and saved workflows contain such patterns). fancy-regex supports the
//! backtracking features Python has (look-around, back-references, atomic groups); this
//! module rewrites the few spots where the two dialects read the same text differently.

use fancy_regex::{Regex, RegexBuilder};

/// Rewrite a Python pattern into the equivalent fancy-regex pattern.
///
/// * A `{` that does not start a valid quantifier is a literal in Python.
/// * `{,n}` means `{0,n}` in Python.
/// * `\Z` (end of text) is `\z`.
/// * Inside `[...]`, `[`, `&&` and `~~` are literals in Python but set syntax here.
/// * `(?P=name)` (named back-reference) is `\k<name>`.
pub fn translate(pattern: &str) -> Result<String, String> {
    let c: Vec<char> = pattern.chars().collect();
    let n = c.len();
    let mut out = String::with_capacity(pattern.len() + 8);
    let mut i = 0;
    let mut in_class = false;
    while i < n {
        let ch = c[i];
        if ch == '\\' {
            if i + 1 < n {
                if !in_class && c[i + 1] == 'Z' {
                    out.push_str("\\z");
                } else {
                    out.push(ch);
                    out.push(c[i + 1]);
                }
                i += 2;
            } else {
                out.push(ch);
                i += 1;
            }
            continue;
        }
        if in_class {
            match ch {
                ']' => {
                    in_class = false;
                    out.push(ch);
                }
                '[' | '&' | '~' => {
                    out.push('\\');
                    out.push(ch);
                }
                _ => out.push(ch),
            }
            i += 1;
            continue;
        }
        match ch {
            '[' => {
                out.push('[');
                i += 1;
                if i < n && c[i] == '^' {
                    out.push('^');
                    i += 1;
                }
                if i < n && c[i] == ']' {
                    out.push_str("\\]");
                    i += 1;
                }
                in_class = true;
            }
            '(' if c[i..].starts_with(&['(', '?', 'P', '=']) => {
                if let Some(close) = c[i..].iter().position(|&x| x == ')') {
                    let name: String = c[i + 4..i + close].iter().collect();
                    out.push_str(&format!("\\k<{name}>"));
                    i += close + 1;
                } else {
                    out.push(ch);
                    i += 1;
                }
            }
            '{' => {
                // Python: '{' digits* (',' digits*)? '}' is a quantifier, '{}' and anything else a literal.
                let mut j = i + 1;
                let lo_start = j;
                while j < n && c[j].is_ascii_digit() {
                    j += 1;
                }
                let lo: String = c[lo_start..j].iter().collect();
                let mut hi: Option<String> = None;
                if j < n && c[j] == ',' {
                    j += 1;
                    let hi_start = j;
                    while j < n && c[j].is_ascii_digit() {
                        j += 1;
                    }
                    hi = Some(c[hi_start..j].iter().collect());
                }
                let valid = j < n && c[j] == '}' && !(i + 1 < n && c[i + 1] == '}');
                if valid {
                    if let (Ok(l), Some(Ok(h))) = (lo.parse::<u64>(), hi.as_ref().map(|h| h.parse::<u64>())) {
                        if h < l {
                            return Err(format!("min repeat greater than max repeat at position {}", i + 1));
                        }
                    }
                    let lo = if lo.is_empty() { "0".to_string() } else { lo };
                    match hi {
                        Some(h) => out.push_str(&format!("{{{lo},{h}}}")),
                        None => out.push_str(&format!("{{{lo}}}")),
                    }
                    i = j + 1;
                } else {
                    out.push_str("\\{");
                    i += 1;
                }
            }
            '}' => {
                out.push_str("\\}");
                i += 1;
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    Ok(out)
}

/// Compile a Python pattern with `re.MULTILINE`, as conditions do.
pub fn compile(pattern: &str) -> Result<Regex, String> {
    RegexBuilder::new(&translate(pattern)?)
        .multi_line(true)
        .backtrack_limit(200_000)
        .delegate_size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_patterns_use_the_linear_engine() {
        // No fancy features: delegated to the `regex` crate, which never backtracks.
        let re = compile("(a+)+b").unwrap();
        let evil = format!("{}c", "a".repeat(30));
        assert!(matches!(re.find(&evil), Ok(None)));
    }

    #[test]
    fn backtracking_is_bounded() {
        // Back-references and look-around run in the backtracking VM: catastrophic ones stop
        // with an error instead of hanging...
        let re = compile(r"(\w+)+(?=\1)b").unwrap();
        let evil = format!("{}c", "a".repeat(30));
        assert!(re.find(&evil).is_err());
        // ...and so does a long scan, since the budget covers the whole search. Callers
        // must treat the error as "could not evaluate", never as "no match".
        let re = compile(r"(?<=FAULT )\d").unwrap();
        let big = format!("{}FAULT 7", "line ok\n".repeat(50_000));
        assert!(re.find(&big).is_err());
        assert!(matches!(re.find("line ok\nFAULT 7"), Ok(Some(_))));
    }
}
