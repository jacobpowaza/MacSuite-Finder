//! Fuzzy matching with fzf/VS Code style scoring and matched positions for highlighting.
//!
//! The score rewards matches at word boundaries (after `/`, `_`, `-`, `.`, spaces, camelCase
//! humps and digit runs), consecutive runs and an early first character, and penalises gaps with
//! an affine cost. An optimal alignment is found with a dynamic program restricted to the window
//! between the first and last possible match; very long texts fall back to a greedy alignment.

use std::cell::RefCell;
use std::ops::Range;

const SCORE_MATCH: i32 = 16;
const GAP_START: i32 = -3;
const GAP_EXT: i32 = -1;
const BONUS_BOUNDARY: i32 = SCORE_MATCH / 2;
const BONUS_BOUNDARY_WHITE: i32 = BONUS_BOUNDARY + 2;
const BONUS_BOUNDARY_DELIM: i32 = BONUS_BOUNDARY + 1;
const BONUS_NONWORD: i32 = SCORE_MATCH / 2;
const BONUS_CAMEL: i32 = BONUS_BOUNDARY - 1;
const BONUS_CONSECUTIVE: i32 = -(GAP_START + GAP_EXT);
const FIRST_CHAR_MULT: i32 = 2;
const NEG: i32 = i32::MIN / 4;

/// Longest texts aligned optimally; longer ones use the greedy aligner.
const MAX_DP_TEXT: usize = 512;
const MAX_DP_PATTERN: usize = 48;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    White,
    NonWord,
    Delim,
    Lower,
    Upper,
    Letter,
    Number,
}

fn class(c: char) -> Class {
    if c.is_ascii_lowercase() {
        Class::Lower
    } else if c.is_ascii_uppercase() {
        Class::Upper
    } else if c.is_ascii_digit() {
        Class::Number
    } else if c.is_whitespace() {
        Class::White
    } else if matches!(c, '/' | ',' | ':' | ';' | '|') {
        Class::Delim
    } else if c.is_ascii() {
        Class::NonWord
    } else if c.is_lowercase() {
        Class::Lower
    } else if c.is_uppercase() {
        Class::Upper
    } else if c.is_alphanumeric() {
        Class::Letter
    } else {
        Class::NonWord
    }
}

fn is_word(c: Class) -> bool {
    matches!(
        c,
        Class::Lower | Class::Upper | Class::Letter | Class::Number
    )
}

fn bonus(prev: Class, cur: Class) -> i32 {
    if is_word(cur) {
        match prev {
            Class::White => return BONUS_BOUNDARY_WHITE,
            Class::Delim => return BONUS_BOUNDARY_DELIM,
            Class::NonWord => return BONUS_BOUNDARY,
            _ => {}
        }
    }
    if (prev == Class::Lower && cur == Class::Upper)
        || (prev != Class::Number && cur == Class::Number)
    {
        return BONUS_CAMEL;
    }
    match cur {
        Class::NonWord | Class::Delim => BONUS_NONWORD,
        Class::White => BONUS_BOUNDARY_WHITE,
        _ => 0,
    }
}

#[inline]
fn fold(c: char, case_sensitive: bool) -> char {
    if case_sensitive {
        c
    } else if c.is_ascii() {
        c.to_ascii_lowercase()
    } else {
        c.to_lowercase().next().unwrap_or(c)
    }
}

/// A compiled fuzzy pattern.
#[derive(Clone, Debug)]
pub struct FuzzyPattern {
    chars: Vec<char>,
    /// Lowercased (unless case-sensitive) pattern bytes when ASCII, for the byte prefilter.
    ascii: Option<Vec<u8>>,
    case_sensitive: bool,
}

/// Result of a fuzzy match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FuzzyMatch {
    pub score: i32,
    /// Char indices of matched characters in the text, ascending.
    pub positions: Vec<usize>,
}

struct Scratch {
    text: Vec<char>,
    folded: Vec<char>,
    bonus: Vec<i32>,
    m: Vec<i32>,
    p: Vec<i32>,
    parg: Vec<u32>,
    chunk: Vec<i32>,
    from_consec: Vec<bool>,
}

thread_local! {
    static SCRATCH: RefCell<Scratch> = const { RefCell::new(Scratch {
        text: Vec::new(), folded: Vec::new(), bonus: Vec::new(), m: Vec::new(), p: Vec::new(),
        parg: Vec::new(), chunk: Vec::new(), from_consec: Vec::new(),
    }) };
}

impl FuzzyPattern {
    pub fn new(pattern: &str, case_sensitive: bool) -> FuzzyPattern {
        let chars: Vec<char> = pattern
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| fold(c, case_sensitive))
            .collect();
        let ascii = if chars.iter().all(|c| c.is_ascii()) {
            Some(chars.iter().map(|&c| c as u8).collect())
        } else {
            None
        };
        FuzzyPattern {
            chars,
            ascii,
            case_sensitive,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn len(&self) -> usize {
        self.chars.len()
    }

    /// Fast necessary condition on raw bytes: the pattern is a subsequence of `text` (which must be
    /// lowercase unless the pattern is case-sensitive). Exact for ASCII patterns; non-ASCII
    /// patterns always pass and are checked by [`FuzzyPattern::score`].
    #[inline]
    pub fn prefilter(&self, text: &[u8]) -> bool {
        let Some(p) = &self.ascii else { return true };
        let mut rest = text;
        for &b in p {
            match memchr::memchr(b, rest) {
                Some(i) => rest = &rest[i + 1..],
                None => return false,
            }
        }
        true
    }

    /// Scores `text`; `None` when the pattern is not a subsequence.
    pub fn score(&self, text: &str) -> Option<i32> {
        self.run(text, false).map(|m| m.score)
    }

    /// Scores `text` and returns matched char positions.
    pub fn match_positions(&self, text: &str) -> Option<FuzzyMatch> {
        self.run(text, true)
    }

    fn run(&self, text: &str, want_pos: bool) -> Option<FuzzyMatch> {
        if self.chars.is_empty() {
            return Some(FuzzyMatch {
                score: 0,
                positions: Vec::new(),
            });
        }
        SCRATCH.with(|s| {
            let s = &mut *s.borrow_mut();
            s.text.clear();
            s.text.extend(text.chars());
            s.folded.clear();
            let cs = self.case_sensitive;
            s.folded.extend(s.text.iter().map(|&c| fold(c, cs)));
            let n = s.text.len();
            let m = self.chars.len();
            if m > n {
                return None;
            }
            // Window: first possible start and last possible end.
            let mut pi = 0;
            let mut first = usize::MAX;
            for (j, &c) in s.folded.iter().enumerate() {
                if c == self.chars[pi] {
                    if pi == 0 {
                        first = j;
                    }
                    pi += 1;
                    if pi == m {
                        break;
                    }
                }
            }
            if pi < m {
                return None;
            }
            let mut last = 0;
            let mut pi = m;
            for j in (first..n).rev() {
                if s.folded[j] == self.chars[pi - 1] {
                    if pi == m {
                        last = j;
                    }
                    pi -= 1;
                    if pi == 0 {
                        break;
                    }
                }
            }
            s.bonus.clear();
            let mut prev = Class::White;
            for &c in &s.text {
                let cl = class(c);
                s.bonus.push(bonus(prev, cl));
                prev = cl;
            }
            if n > MAX_DP_TEXT || m > MAX_DP_PATTERN {
                return Some(self.greedy(s, first, want_pos));
            }
            Some(self.dp(s, first, last, want_pos))
        })
    }

    /// Optimal alignment over the window `[lo, hi]`.
    fn dp(&self, s: &mut Scratch, lo: usize, hi: usize, want_pos: bool) -> FuzzyMatch {
        let m = self.chars.len();
        let w = hi - lo + 1;
        let cells = m * w;
        for v in [&mut s.m, &mut s.p, &mut s.chunk] {
            v.clear();
            v.resize(cells, NEG);
        }
        s.parg.clear();
        s.parg.resize(cells, 0);
        s.from_consec.clear();
        s.from_consec.resize(cells, false);
        for (i, &pc) in self.chars.iter().enumerate() {
            let row = i * w;
            let prow = row.wrapping_sub(w);
            for jj in 0..w {
                let j = lo + jj;
                // Gapped predecessor for the *next* row: best M[i][k] + gap(k..jj), k < jj - 1.
                if jj >= 2 {
                    let a = s.p[row + jj - 1].saturating_add(GAP_EXT);
                    let b = s.m[row + jj - 2].saturating_add(GAP_START);
                    if b >= a {
                        s.p[row + jj] = b;
                        s.parg[row + jj] = (jj - 2) as u32;
                    } else {
                        s.p[row + jj] = a;
                        s.parg[row + jj] = s.parg[row + jj - 1];
                    }
                }
                if s.folded[j] != pc {
                    continue;
                }
                let b = s.bonus[j];
                if i == 0 {
                    s.m[row + jj] = SCORE_MATCH + b * FIRST_CHAR_MULT;
                    s.chunk[row + jj] = b;
                    continue;
                }
                if jj == 0 {
                    continue;
                }
                let mut best = NEG;
                let mut consec = false;
                let mut chunk = b;
                let pm = s.m[prow + jj - 1];
                if pm > NEG {
                    let cb = s.chunk[prow + jj - 1];
                    let bb = if b >= BONUS_BOUNDARY && b > cb {
                        b
                    } else {
                        b.max(BONUS_CONSECUTIVE).max(cb)
                    };
                    best = pm + SCORE_MATCH + bb;
                    consec = true;
                    chunk = if b >= BONUS_BOUNDARY && b > cb { b } else { cb };
                }
                let pg = s.p[prow + jj];
                if pg > NEG && pg + SCORE_MATCH + b > best {
                    best = pg + SCORE_MATCH + b;
                    consec = false;
                    chunk = b;
                }
                if best > NEG {
                    s.m[row + jj] = best;
                    s.from_consec[row + jj] = consec;
                    s.chunk[row + jj] = chunk;
                }
            }
        }
        // Best end in the last row (ties: earliest end).
        let row = (m - 1) * w;
        let mut best = NEG;
        let mut end = 0;
        for jj in 0..w {
            if s.m[row + jj] > best {
                best = s.m[row + jj];
                end = jj;
            }
        }
        let mut positions = Vec::new();
        if want_pos {
            positions.resize(m, 0);
            let mut jj = end;
            for i in (0..m).rev() {
                positions[i] = lo + jj;
                if i == 0 {
                    break;
                }
                if s.from_consec[i * w + jj] {
                    jj -= 1;
                } else {
                    jj = s.parg[(i - 1) * w + jj] as usize;
                }
            }
        }
        FuzzyMatch {
            score: best,
            positions,
        }
    }

    /// Greedy alignment: leftmost match tightened from the right, scored with the same model.
    fn greedy(&self, s: &Scratch, first: usize, want_pos: bool) -> FuzzyMatch {
        let m = self.chars.len();
        let mut pos = Vec::with_capacity(m);
        let mut pi = 0;
        let mut end = first;
        for (j, &c) in s.folded.iter().enumerate().skip(first) {
            if c == self.chars[pi] {
                pi += 1;
                if pi == m {
                    end = j;
                    break;
                }
            }
        }
        // Tighten: walk backwards from `end`.
        let mut pi = m;
        let mut j = end + 1;
        while pi > 0 {
            j -= 1;
            if s.folded[j] == self.chars[pi - 1] {
                pos.push(j);
                pi -= 1;
            }
        }
        pos.reverse();
        let mut score = 0;
        let mut chunk = 0;
        for (k, &j) in pos.iter().enumerate() {
            let b = s.bonus[j];
            if k == 0 {
                score += SCORE_MATCH + b * FIRST_CHAR_MULT;
                chunk = b;
            } else if pos[k - 1] + 1 == j {
                chunk = if b >= BONUS_BOUNDARY && b > chunk {
                    b
                } else {
                    chunk
                };
                score += SCORE_MATCH + b.max(BONUS_CONSECUTIVE).max(chunk);
            } else {
                let gap = (j - pos[k - 1] - 1) as i32;
                score += GAP_START + (gap - 1) * GAP_EXT + SCORE_MATCH + b;
                chunk = b;
            }
        }
        FuzzyMatch {
            score,
            positions: if want_pos { pos } else { Vec::new() },
        }
    }
}

/// Converts ascending char positions in `text` to merged byte ranges.
pub fn char_positions_to_ranges(text: &str, positions: &[usize]) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    if positions.is_empty() {
        return out;
    }
    let mut it = positions.iter().peekable();
    for (ci, (bi, ch)) in text.char_indices().enumerate() {
        let Some(&&p) = it.peek() else { break };
        if p == ci {
            it.next();
            let r = bi..bi + ch.len_utf8();
            match out.last_mut() {
                Some(last) if last.end == r.start => last.end = r.end,
                _ => out.push(r),
            }
        }
    }
    out
}

/// Maximum score a pattern of `len` characters can reach, for normalising scores to 0..=1.
pub fn max_score(len: usize) -> i32 {
    if len == 0 {
        return 1;
    }
    let first = SCORE_MATCH + BONUS_BOUNDARY_WHITE * FIRST_CHAR_MULT;
    first + (len as i32 - 1) * (SCORE_MATCH + BONUS_BOUNDARY_WHITE)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pos(p: &str, t: &str) -> Option<Vec<usize>> {
        FuzzyPattern::new(p, false)
            .match_positions(t)
            .map(|m| m.positions)
    }

    #[test]
    fn subsequence_required() {
        assert!(FuzzyPattern::new("abc", false).score("a_b_c").is_some());
        assert!(FuzzyPattern::new("abc", false).score("acb").is_none());
        assert!(FuzzyPattern::new("ABC", true).score("abc").is_none());
        assert!(FuzzyPattern::new("abc", false).score("ABC").is_some());
    }

    #[test]
    fn prefers_word_boundaries() {
        // "fb" should land on the F of Foo and the B of Bar, not inside words.
        assert_eq!(pos("fb", "xfooBar"), Some(vec![1, 4]));
        assert_eq!(pos("mr", "main_rs_reader"), Some(vec![0, 5]));
        assert_eq!(pos("sc", "src/scanner.rs"), Some(vec![4, 5]));
    }

    #[test]
    fn prefers_consecutive_runs() {
        assert_eq!(pos("abc", "a_b_c_abc"), Some(vec![6, 7, 8]));
    }

    #[test]
    fn ranks_sensibly() {
        let p = FuzzyPattern::new("cfg", false);
        let a = p.score("config.rs").unwrap();
        let b = p.score("crawl_fast_go.rs").unwrap();
        let c = p.score("xxcxxfxxgxx").unwrap();
        assert!(b > c, "boundaries beat scattered");
        assert!(a > c);
        let q = FuzzyPattern::new("main", false);
        assert!(q.score("main.rs").unwrap() > q.score("domain.rs").unwrap());
    }

    #[test]
    fn unicode_positions_and_ranges() {
        let t = "Über_Größe.txt";
        let m = FuzzyPattern::new("übg", false).match_positions(t).unwrap();
        assert_eq!(m.positions, vec![0, 1, 5]);
        let r = char_positions_to_ranges(t, &m.positions);
        assert_eq!(&t[r[0].clone()], "Üb");
        assert_eq!(&t[r[1].clone()], "G");
    }

    #[test]
    fn greedy_for_long_text() {
        let long = format!("{}needle", "x".repeat(800));
        let m = FuzzyPattern::new("ndl", false)
            .match_positions(&long)
            .unwrap();
        assert_eq!(m.positions.len(), 3);
        assert!(m.positions.iter().all(|&p| p >= 800));
    }

    #[test]
    fn prefilter_matches_score() {
        let p = FuzzyPattern::new("abc", false);
        assert!(p.prefilter(b"xaxbxc"));
        assert!(!p.prefilter(b"xaxcxb"));
    }
}
