//! Python `re` patterns on top of `fancy-regex`.
//!
//! Users write `regex "…"` / `value "…"` conditions in Python's dialect (the original
//! app was Python, and saved workflows contain such patterns). fancy-regex supports the
//! backtracking features Python has (look-around, back-references, atomic groups); this
//! module rewrites the few spots where the two dialects read the same text differently.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use fancy_regex::{Regex, RegexBuilder};

/// Backtracking budget of a search over up to `BASE_BACKTRACK_LIMIT / BACKTRACK_PER_BYTE` bytes.
pub const BASE_BACKTRACK_LIMIT: usize = 1_000_000;
/// Budget per byte of a longer haystack. A look-around or back-reference scan costs one to three
/// steps per byte (measured: `(?<=FAULT )\d` 1, `(?<!no )error` 2, `(\w+) \1` 2.6), so ordinary
/// patterns never run out; catastrophic backtracking (nested quantifiers) grows exponentially
/// and still does. Kept low because such a pattern spends the whole budget on every check
/// (about 26 ns per step in a release build: 26 ms at the base budget, 270 ms at 1 MB).
pub const BACKTRACK_PER_BYTE: usize = 10;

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

/// Backtracking budget for a search over `len` bytes: `max(BASE_BACKTRACK_LIMIT,
/// BACKTRACK_PER_BYTE * len)`, with `len` rounded up to a power of two so a pattern is compiled
/// at most once per doubling of the output. A pure function of the length: the same text always
/// gets the same budget, so the verdict does not depend on anything but the text.
pub fn backtrack_limit_for(len: usize) -> usize {
    BASE_BACKTRACK_LIMIT.max(len.max(1).checked_next_power_of_two().unwrap_or(usize::MAX).saturating_mul(BACKTRACK_PER_BYTE))
}

fn build(translated: &str, backtrack_limit: usize) -> Result<Regex, String> {
    RegexBuilder::new(translated)
        .multi_line(true)
        .backtrack_limit(backtrack_limit)
        .delegate_size_limit(2 * 1024 * 1024)
        .build()
        .map_err(|e| e.to_string())
}

/// Compile a Python pattern with `re.MULTILINE`, as conditions do, with the base backtracking
/// budget. Conditions use [`ScaledRegex`], whose budget grows with the output.
pub fn compile(pattern: &str) -> Result<Regex, String> {
    build(&translate(pattern)?, BASE_BACKTRACK_LIMIT)
}

/// A compiled pattern whose backtracking budget scales with the text it searches (see
/// [`backtrack_limit_for`]). The compiled variants are cached and shared between clones.
#[derive(Debug, Clone)]
pub struct ScaledRegex {
    translated: String,
    by_limit: Arc<Mutex<HashMap<usize, Arc<Regex>>>>,
}

impl ScaledRegex {
    /// Compile `pattern` (Python dialect); an invalid pattern is an error here, never later.
    pub fn new(pattern: &str) -> Result<Self, String> {
        let translated = translate(pattern)?;
        let base = build(&translated, BASE_BACKTRACK_LIMIT)?;
        Ok(Self { translated, by_limit: Arc::new(Mutex::new(HashMap::from([(BASE_BACKTRACK_LIMIT, Arc::new(base))]))) })
    }

    /// The pattern compiled with the budget for searching `haystack`.
    pub fn for_haystack(&self, haystack: &str) -> Arc<Regex> {
        let limit = backtrack_limit_for(haystack.len());
        let mut cache = self.by_limit.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(re) = cache.get(&limit) {
            return re.clone();
        }
        // The pattern already compiled once, so only the budget differs; fall back to the base
        // budget if a rebuild should still fail.
        let re = match build(&self.translated, limit) {
            Ok(re) => Arc::new(re),
            Err(_) => cache[&BASE_BACKTRACK_LIMIT].clone(),
        };
        cache.insert(limit, re.clone());
        re
    }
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

    /// Exponential backtracking in the fancy VM (the back-reference keeps it out of the
    /// linear engine): no budget is enough, so it always stops with an error.
    fn catastrophic() -> (Regex, String) {
        (compile(r"(\w+)+(?=\1)b").unwrap(), format!("{}c", "a".repeat(30)))
    }

    #[test]
    fn backtracking_is_bounded() {
        // Catastrophic patterns stop with an error instead of hanging. Callers must treat the
        // error as "could not evaluate", never as "no match".
        let (re, evil) = catastrophic();
        assert!(re.find(&evil).is_err());
        let scaled = ScaledRegex::new(r"(\w+)+(?=\1)b").unwrap();
        assert!(scaled.for_haystack(&evil).find(&evil).is_err());
        let long = format!("{}{evil}", "x ".repeat(20_000));
        assert!(scaled.for_haystack(&long).find(&long).is_err());
    }

    #[test]
    fn budget_scales_with_the_output_so_long_scans_succeed() {
        // A look-behind scan costs about one step per byte: 400 KB ran out of the old fixed
        // budget (200 000 steps), so the condition always failed on long boot logs.
        let big = format!("{}FAULT 7", "line ok\n".repeat(50_000));
        let re = ScaledRegex::new(r"(?<=FAULT )\d").unwrap();
        assert_eq!(re.for_haystack(&big).find(&big).unwrap().map(|m| m.as_str()), Some("7"));
        assert!(matches!(re.for_haystack("line ok").find("line ok"), Ok(None)));
    }

    #[test]
    fn budget_is_a_pure_function_of_the_length() {
        assert_eq!(backtrack_limit_for(0), BASE_BACKTRACK_LIMIT);
        assert_eq!(backtrack_limit_for(65_536), BASE_BACKTRACK_LIMIT);
        assert_eq!(backtrack_limit_for(65_537), 131_072 * BACKTRACK_PER_BYTE);
        assert_eq!(backtrack_limit_for(400_000), 524_288 * BACKTRACK_PER_BYTE);
        assert_eq!(backtrack_limit_for(300_000), backtrack_limit_for(524_288));
        assert_eq!(backtrack_limit_for(usize::MAX), usize::MAX);
        let re = ScaledRegex::new("a").unwrap();
        assert!(Arc::ptr_eq(&re.for_haystack(&"x".repeat(300_000)), &re.clone().for_haystack(&"y".repeat(400_000))));
    }
}
