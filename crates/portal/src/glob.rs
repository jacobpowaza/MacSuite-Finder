//! Case-insensitive shell-style glob matching, as GTK applies to file chooser filters.
//!
//! GTK turns every letter of a filter glob into a `[xX]` bracket expression and then runs
//! `fnmatch` on the file's display name, so `*.png` also matches `PHOTO.PNG`. This module
//! implements the same semantics directly:
//!
//! * `*` matches any run of characters (including none), `/` included, because only a base
//!   name is ever matched;
//! * `?` matches exactly one character;
//! * `[abc]`, `[a-z]`, `[!x]` and `[^x]` are bracket expressions (a `]` right after the
//!   opening bracket or negation is literal);
//! * `\x` matches `x` literally;
//! * letters compare case-insensitively (Unicode simple case folding through
//!   lower-casing), including inside ranges.
//!
//! A leading `.` is *not* special, matching GTK (which calls its fnmatch with
//! `no_leading_period = FALSE`).

/// Returns whether `name` matches the glob `pattern`, ignoring case.
pub fn glob_match_ci(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    match_from(&pattern, &name)
}

/// Iterative wildcard matcher with single-star backtracking: linear in the common case and
/// `O(pattern * name)` in the worst case, with no recursion.
fn match_from(pattern: &[char], name: &[char]) -> bool {
    let mut p = 0usize;
    let mut n = 0usize;
    // Position after the most recent `*` in the pattern and the name position it was tried at.
    let mut backtrack: Option<(usize, usize)> = None;

    while n < name.len() {
        if p < pattern.len() {
            match pattern[p] {
                '*' => {
                    // Collapse consecutive stars.
                    while p < pattern.len() && pattern[p] == '*' {
                        p += 1;
                    }
                    if p == pattern.len() {
                        return true;
                    }
                    backtrack = Some((p, n));
                    continue;
                }
                '?' => {
                    p += 1;
                    n += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next_p)) = match_bracket(pattern, p, name[n]) {
                        if matched {
                            p = next_p;
                            n += 1;
                            continue;
                        }
                    } else if chars_eq_ci('[', name[n]) {
                        // Unterminated bracket: treat `[` literally, like fnmatch.
                        p += 1;
                        n += 1;
                        continue;
                    }
                }
                '\\' if p + 1 < pattern.len() => {
                    if chars_eq_ci(pattern[p + 1], name[n]) {
                        p += 2;
                        n += 1;
                        continue;
                    }
                }
                c => {
                    if chars_eq_ci(c, name[n]) {
                        p += 1;
                        n += 1;
                        continue;
                    }
                }
            }
        }
        // Mismatch: let the last star swallow one more character, or fail.
        match backtrack {
            Some((star_p, star_n)) => {
                p = star_p;
                n = star_n + 1;
                backtrack = Some((star_p, star_n + 1));
            }
            None => return false,
        }
    }
    // Name exhausted: the rest of the pattern must be stars only.
    pattern[p..].iter().all(|&c| c == '*')
}

/// Matches `c` against the bracket expression starting at `pattern[start] == '['`.
///
/// Returns `Some((matched, index_after_closing_bracket))`, or `None` when the bracket is not
/// terminated (in which case the caller treats `[` as a literal).
fn match_bracket(pattern: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(pattern.get(i), Some('!') | Some('^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let ch = *pattern.get(i)?;
        if ch == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        let (lo, after_lo) = if ch == '\\' {
            (*pattern.get(i + 1)?, i + 2)
        } else {
            (ch, i + 1)
        };
        // A range `lo-hi`, unless the `-` is the last character before `]`.
        if pattern.get(after_lo) == Some(&'-')
            && pattern.get(after_lo + 1).is_some_and(|&h| h != ']')
        {
            let hi_raw = *pattern.get(after_lo + 1)?;
            let (hi, after_hi) = if hi_raw == '\\' {
                (*pattern.get(after_lo + 2)?, after_lo + 3)
            } else {
                (hi_raw, after_lo + 2)
            };
            if in_range_ci(lo, hi, c) {
                matched = true;
            }
            i = after_hi;
        } else {
            if chars_eq_ci(lo, c) {
                matched = true;
            }
            i = after_lo;
        }
    }
}

fn fold(c: char) -> char {
    // `to_lowercase` may expand to several characters (e.g. 'İ'); comparing the first one is
    // the "simple" folding glob matching needs, and is what a per-character `[xX]` does too.
    c.to_lowercase().next().unwrap_or(c)
}

fn chars_eq_ci(a: char, b: char) -> bool {
    a == b || fold(a) == fold(b)
}

fn in_range_ci(lo: char, hi: char, c: char) -> bool {
    let within = |x: char| lo <= x && x <= hi;
    if within(c) {
        return true;
    }
    let lower = fold(c);
    let upper = c.to_uppercase().next().unwrap_or(c);
    within(lower) || within(upper)
}

#[cfg(test)]
mod tests {
    use super::glob_match_ci as m;

    #[test]
    fn literals_and_case() {
        assert!(m("readme", "README"));
        assert!(m("*.png", "photo.PNG"));
        assert!(m("*.PNG", "photo.png"));
        assert!(!m("*.png", "photo.png.txt"));
        assert!(m("Ärger.txt", "ärger.TXT"));
    }

    #[test]
    fn stars_and_questions() {
        assert!(m("*", ""));
        assert!(m("*", ".hidden"));
        assert!(m("a*b*c", "aXXbYYc"));
        assert!(!m("a*b*c", "aXXbYY"));
        assert!(m("??.txt", "ab.txt"));
        assert!(!m("??.txt", "abc.txt"));
        assert!(m("**x", "abcx"));
        assert!(m("*.tar.gz", "backup.TAR.GZ"));
        assert!(!m("", "a"));
        assert!(m("", ""));
    }

    #[test]
    fn brackets() {
        assert!(m("[abc].txt", "B.txt"));
        assert!(!m("[abc].txt", "d.txt"));
        assert!(m("[a-c]x", "Cx"));
        assert!(m("[A-C]x", "bx"));
        assert!(m("[!a-c]x", "dx"));
        assert!(!m("[^a-c]x", "Bx"));
        assert!(m("[]]", "]"));
        assert!(m("[a-]", "-"));
        assert!(m("*.[jJ][pP]g", "x.JPG"));
        // Unterminated bracket is literal.
        assert!(m("[ab", "[AB"));
    }

    #[test]
    fn escapes() {
        assert!(m("\\*", "*"));
        assert!(!m("\\*", "a"));
        assert!(m("a\\?", "A?"));
    }

    #[test]
    fn pathological_backtracking_is_fast() {
        let name = "a".repeat(200);
        let pattern = format!("{}b", "a*".repeat(50));
        assert!(!m(&pattern, &name));
    }
}
