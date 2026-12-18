//! Compiled text patterns: matching, scoring and highlight ranges.

use std::borrow::Cow;
use std::ops::Range;

use memchr::memmem;

use super::{MatchMode, TextField, TextPattern};
use crate::fuzzy::{self, FuzzyPattern};

/// Match-class scores. Higher classes always outrank lower ones before boosts.
pub const EXACT: i32 = 1000;
pub const STEM_EXACT: i32 = 950;
pub const PREFIX: i32 = 800;
pub const WORD_START: i32 = 600;
pub const PATTERN: i32 = 500;
pub const SUBSTRING: i32 = 400;
pub const FUZZY_MAX: i32 = 300;

enum Kind {
    Substring {
        needle: Vec<u8>,
        finder: memmem::Finder<'static>,
    },
    Exact(Vec<u8>),
    Fuzzy {
        needle: Vec<u8>,
        finder: memmem::Finder<'static>,
        pat: FuzzyPattern,
    },
    Regex(regex::bytes::Regex),
    Glob {
        re: regex::bytes::Regex,
        literals: Vec<String>,
    },
}

/// A compiled text pattern.
pub struct TextMatcher {
    pub field: TextField,
    kind: Kind,
    cs: bool,
    whole_word: bool,
}

fn lower_bytes(s: &str, cs: bool) -> Vec<u8> {
    if cs {
        s.as_bytes().to_vec()
    } else {
        s.to_lowercase().into_bytes()
    }
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b >= 0x80
}

/// Translates a shell glob to an anchored regex. In paths `*` stops at `/` and `**` crosses it.
pub(crate) fn glob_to_regex(glob: &str, path: bool) -> String {
    let mut re = String::from("^");
    if path && !glob.starts_with('/') && !glob.starts_with('*') {
        // Relative path globs match at any directory boundary.
        re.push_str("(?:.*/)?");
    }
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '*' => {
                if path && i + 1 < chars.len() && chars[i + 1] == '*' {
                    re.push_str(".*");
                    i += 1;
                } else if path {
                    re.push_str("[^/]*");
                } else {
                    re.push_str(".*");
                }
            }
            '?' => re.push_str(if path { "[^/]" } else { "." }),
            '[' => {
                if let Some(end) = chars[i + 1..]
                    .iter()
                    .position(|&c| c == ']')
                    .map(|p| p + i + 1)
                {
                    re.push('[');
                    let mut j = i + 1;
                    if chars[j] == '!' {
                        re.push('^');
                        j += 1;
                    }
                    for &cc in &chars[j..end] {
                        if cc == '\\' || cc == '[' {
                            re.push('\\');
                        }
                        re.push(cc);
                    }
                    re.push(']');
                    i = end;
                } else {
                    re.push_str("\\[");
                }
            }
            _ => re.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    re.push('$');
    re
}

impl TextMatcher {
    /// Compiles a pattern. Fails only for invalid regular expressions.
    pub fn new(field: TextField, p: &TextPattern) -> Result<TextMatcher, regex::Error> {
        let cs = p.case_sensitive;
        let kind = match p.mode {
            MatchMode::Substring => {
                let needle = lower_bytes(&p.text, cs);
                let finder = memmem::Finder::new(&needle).into_owned();
                Kind::Substring { needle, finder }
            }
            MatchMode::Exact => Kind::Exact(lower_bytes(&p.text, cs)),
            MatchMode::Fuzzy => {
                let needle = lower_bytes(&p.text, cs);
                let finder = memmem::Finder::new(&needle).into_owned();
                Kind::Fuzzy {
                    needle,
                    finder,
                    pat: FuzzyPattern::new(&p.text, cs),
                }
            }
            MatchMode::Regex => {
                let pat = if p.whole_word {
                    format!(r"\b(?:{})\b", p.text)
                } else {
                    p.text.clone()
                };
                Kind::Regex(
                    regex::bytes::RegexBuilder::new(&pat)
                        .case_insensitive(!cs)
                        .size_limit(8 << 20)
                        .build()?,
                )
            }
            MatchMode::Glob => {
                let path = field == TextField::Path;
                let re = regex::bytes::RegexBuilder::new(&glob_to_regex(&p.text, path))
                    .case_insensitive(!cs)
                    .build()?;
                let literals = p
                    .text
                    .split(['*', '?'])
                    .filter(|s| !s.is_empty() && !s.contains('['))
                    .map(|s| s.to_string())
                    .collect();
                Kind::Glob { re, literals }
            }
        };
        Ok(TextMatcher {
            field,
            kind,
            cs,
            whole_word: p.whole_word,
        })
    }

    pub fn case_sensitive(&self) -> bool {
        self.cs
    }

    /// Whether an occurrence at `pos..pos+len` is a whole word in `hay`.
    #[inline]
    fn whole_word_at(hay: &[u8], pos: usize, len: usize) -> bool {
        (pos == 0 || !is_word_byte(hay[pos - 1]))
            && (pos + len >= hay.len() || !is_word_byte(hay[pos + len]))
    }

    /// Best substring class for `needle` in `hay`; `orig` is the original-case text used for
    /// camelCase boundaries (only when it has the same byte layout).
    fn substring_score(
        &self,
        finder: &memmem::Finder,
        needle: &[u8],
        hay: &[u8],
        orig: &[u8],
    ) -> Option<i32> {
        let n = needle.len();
        if n == 0 {
            return Some(0);
        }
        if hay.len() < n {
            return None;
        }
        let path = self.field == TextField::Path;
        if !path {
            if hay == needle {
                return Some(EXACT);
            }
            if hay.len() > n
                && hay.starts_with(needle)
                && hay[n] == b'.'
                && memchr::memchr(b'.', &hay[n + 1..]).is_none()
            {
                return Some(STEM_EXACT);
            }
        }
        let same_layout = orig.len() == hay.len();
        let mut best: Option<(i32, usize)> = None;
        for pos in finder.find_iter(hay) {
            if self.whole_word && !Self::whole_word_at(hay, pos, n) {
                continue;
            }
            let class = if path {
                if pos + n == hay.len() {
                    PREFIX
                } else {
                    SUBSTRING + 50
                }
            } else if pos == 0 {
                PREFIX
            } else if !is_word_byte(hay[pos - 1])
                || (same_layout
                    && orig[pos].is_ascii_uppercase()
                    && orig[pos - 1].is_ascii_lowercase())
                || (hay[pos].is_ascii_digit() && !hay[pos - 1].is_ascii_digit())
            {
                WORD_START
            } else {
                SUBSTRING
            };
            if best.map(|b| class > b.0).unwrap_or(true) {
                best = Some((class, pos));
            }
            if class >= PREFIX {
                break;
            }
        }
        let (class, pos) = best?;
        let coverage = (n * 60 / hay.len().max(1)) as i32;
        Some(class + coverage - (pos.min(60) / 4) as i32)
    }

    /// Scores a candidate. `orig` is the original text (name or path), `lower` its lowercase
    /// form. `None` when it does not match.
    pub fn score(&self, orig: &[u8], lower: &[u8]) -> Option<i32> {
        let hay = if self.cs { orig } else { lower };
        match &self.kind {
            Kind::Substring { needle, finder } => self.substring_score(finder, needle, hay, orig),
            Kind::Exact(needle) => (hay == needle.as_slice()).then_some(EXACT),
            Kind::Fuzzy {
                needle,
                finder,
                pat,
            } => {
                if let Some(s) = self.substring_score(finder, needle, hay, orig) {
                    return Some(s);
                }
                if self.whole_word || !pat.prefilter(hay) {
                    return None;
                }
                let text = String::from_utf8_lossy(orig);
                let raw = pat.score(&text)?;
                let max = fuzzy::max_score(pat.len()).max(1);
                Some((raw.max(0) as i64 * FUZZY_MAX as i64 / max as i64) as i32)
            }
            Kind::Regex(re) => {
                let m = re.find(orig)?;
                let coverage = ((m.end() - m.start()) * 60 / orig.len().max(1)) as i32;
                Some(PATTERN + if m.start() == 0 { 100 } else { 0 } + coverage)
            }
            Kind::Glob { re, .. } => {
                if !re.is_match(orig) {
                    return None;
                }
                Some(PATTERN + 60)
            }
        }
    }

    /// Byte ranges to highlight in `text` (a display name or path).
    pub fn ranges(&self, text: &str) -> Vec<Range<usize>> {
        match &self.kind {
            Kind::Substring { needle, .. } => self.substring_ranges(text, needle),
            Kind::Exact(needle) => {
                let (hay, map) = fold_with_map(text, self.cs);
                if hay.as_bytes() == needle.as_slice() {
                    map_range(text, &map, 0..hay.len()).into_iter().collect()
                } else {
                    Vec::new()
                }
            }
            Kind::Fuzzy { needle, pat, .. } => {
                let r = self.substring_ranges(text, needle);
                if !r.is_empty() {
                    return r;
                }
                match pat.match_positions(text) {
                    Some(m) => fuzzy::char_positions_to_ranges(text, &m.positions),
                    None => Vec::new(),
                }
            }
            Kind::Regex(re) => re
                .find(text.as_bytes())
                .map(|m| vec![m.start()..m.end()])
                .unwrap_or_default(),
            Kind::Glob { re, literals } => {
                if !re.is_match(text.as_bytes()) {
                    return Vec::new();
                }
                let (hay, map) = fold_with_map(text, self.cs);
                let mut out = Vec::new();
                let mut from = 0;
                for lit in literals {
                    let l = if self.cs {
                        lit.clone()
                    } else {
                        lit.to_lowercase()
                    };
                    if let Some(p) = hay[from..].find(&l) {
                        let s = from + p;
                        if let Some(r) = map_range(text, &map, s..s + l.len()) {
                            out.push(r);
                        }
                        from = s + l.len();
                    }
                }
                out
            }
        }
    }

    fn substring_ranges(&self, text: &str, needle: &[u8]) -> Vec<Range<usize>> {
        if needle.is_empty() {
            return Vec::new();
        }
        let (hay, map) = fold_with_map(text, self.cs);
        let hb = hay.as_bytes();
        let Ok(needle_s) = std::str::from_utf8(needle) else {
            return Vec::new();
        };
        // Prefer the occurrence that scored: prefix, then word start, then first.
        let mut best: Option<(u8, usize)> = None;
        for (pos, _) in hay.match_indices(needle_s) {
            if self.whole_word && !Self::whole_word_at(hb, pos, needle.len()) {
                continue;
            }
            let rank = if pos == 0 {
                3
            } else if !is_word_byte(hb[pos - 1]) {
                2
            } else {
                1
            };
            if best.map(|b| rank > b.0).unwrap_or(true) {
                best = Some((rank, pos));
            }
        }
        match best {
            Some((_, pos)) => map_range(text, &map, pos..pos + needle.len())
                .into_iter()
                .collect(),
            None => Vec::new(),
        }
    }
}

/// Lowercases `s` char by char, recording for each output byte the byte offset of the source
/// char, so ranges found in the folded text map back to the original.
pub(crate) fn fold_with_map(s: &str, cs: bool) -> (Cow<'_, str>, Vec<usize>) {
    if cs || !s.chars().any(|c| c.is_uppercase()) {
        return (Cow::Borrowed(s), Vec::new());
    }
    let mut out = String::with_capacity(s.len());
    let mut map = Vec::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        let before = out.len();
        out.extend(c.to_lowercase());
        map.extend(std::iter::repeat_n(i, out.len() - before));
    }
    (Cow::Owned(out), map)
}

/// Maps a byte range of the folded text back to the original (empty map = identity).
pub(crate) fn map_range(orig: &str, map: &[usize], r: Range<usize>) -> Option<Range<usize>> {
    if r.is_empty() {
        return None;
    }
    if map.is_empty() {
        return Some(r);
    }
    let start = *map.get(r.start)?;
    let last = *map.get(r.end - 1)?;
    let end = last
        + orig[last..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(0);
    Some(start..end)
}

/// Merges overlapping/adjacent ranges.
pub(crate) fn merge_ranges(mut v: Vec<Range<usize>>) -> Vec<Range<usize>> {
    v.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(v.len());
    for r in v {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(text: &str, mode: MatchMode) -> TextMatcher {
        TextMatcher::new(
            TextField::Name,
            &TextPattern {
                text: text.into(),
                mode,
                case_sensitive: false,
                whole_word: false,
            },
        )
        .unwrap()
    }

    fn s(t: &TextMatcher, name: &str) -> Option<i32> {
        t.score(name.as_bytes(), name.to_lowercase().as_bytes())
    }

    #[test]
    fn substring_classes() {
        let t = m("report", MatchMode::Substring);
        assert!(s(&t, "report").unwrap() >= EXACT);
        let stem = s(&t, "Report.pdf").unwrap();
        assert!((STEM_EXACT..EXACT).contains(&stem));
        let prefix = s(&t, "reports-2024.pdf").unwrap();
        let word = s(&t, "annual_report.pdf").unwrap();
        let camel = s(&t, "AnnualReport.pdf").unwrap();
        let mid = s(&t, "xreportx.pdf").unwrap();
        assert!(
            stem > prefix && prefix > word && word > mid,
            "{stem} {prefix} {word} {mid}"
        );
        assert!(camel > mid && camel < prefix);
        assert_eq!(s(&t, "rep.pdf"), None);
    }

    #[test]
    fn whole_word_and_case() {
        let t = TextMatcher::new(
            TextField::Name,
            &TextPattern {
                text: "log".into(),
                mode: MatchMode::Substring,
                case_sensitive: false,
                whole_word: true,
            },
        )
        .unwrap();
        assert!(s(&t, "app.log").is_some());
        assert!(s(&t, "catalog.txt").is_none());
        assert!(s(&t, "my log file").is_some());
        let cs = TextMatcher::new(
            TextField::Name,
            &TextPattern {
                text: "Readme".into(),
                mode: MatchMode::Substring,
                case_sensitive: true,
                whole_word: false,
            },
        )
        .unwrap();
        assert!(s(&cs, "Readme.md").is_some());
        assert!(s(&cs, "README.md").is_none());
    }

    #[test]
    fn glob_and_regex() {
        let g = m("*.rs", MatchMode::Glob);
        assert!(s(&g, "main.rs").is_some());
        assert!(s(&g, "main.rs.bak").is_none());
        assert_eq!(g.ranges("main.RS"), vec![4..7]);
        let q = m("te?t", MatchMode::Glob);
        assert!(s(&q, "test").is_some() && s(&q, "text").is_some() && s(&q, "tests").is_none());
        let c = m("img[0-9].png", MatchMode::Glob);
        assert!(s(&c, "img5.png").is_some() && s(&c, "imgx.png").is_none());
        let r = m(r"^img_\d+", MatchMode::Regex);
        assert!(s(&r, "IMG_1234.jpg").is_some());
        assert!(s(&r, "my_img_1.jpg").is_none());
        assert_eq!(r.ranges("IMG_1234.jpg"), vec![0..8]);
        let w = TextMatcher::new(
            TextField::Name,
            &TextPattern {
                text: "cat".into(),
                mode: MatchMode::Regex,
                case_sensitive: false,
                whole_word: true,
            },
        )
        .unwrap();
        assert!(s(&w, "cat.txt").is_some() && s(&w, "concat.txt").is_none());
    }

    #[test]
    fn fuzzy_mode_and_highlight() {
        let f = m("mnrs", MatchMode::Fuzzy);
        assert!(s(&f, "main.rs").is_some());
        assert!(s(&f, "xyz").is_none());
        assert_eq!(f.ranges("main.rs"), vec![0..1, 3..4, 5..7]);
        // Substring hits outrank fuzzy ones.
        let g = m("main", MatchMode::Fuzzy);
        assert!(s(&g, "domain.rs").unwrap() > s(&g, "m_a_i_n.rs").unwrap());
    }

    #[test]
    fn unicode_highlight() {
        let t = m("über", MatchMode::Substring);
        assert!(s(&t, "Das ÜBER Buch").is_some());
        assert_eq!(t.ranges("Das ÜBER Buch"), vec![4..9]);
        assert_eq!(&"Das ÜBER Buch"[4..9], "ÜBER");
    }

    #[test]
    fn path_globs() {
        assert_eq!(glob_to_regex("src/*.rs", true), "^(?:.*/)?src/[^/]*\\.rs$");
        assert_eq!(glob_to_regex("/src/*.rs", true), "^/src/[^/]*\\.rs$");
        assert_eq!(glob_to_regex("**/x", true), "^.*/x$");
        assert_eq!(merge_ranges(vec![3..5, 0..2, 1..3]), vec![0..5]);
    }
}
