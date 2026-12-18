//! Query string parser.
//!
//! Grammar (whitespace separated, AND binds tighter than OR):
//!
//! ```text
//! query  := or
//! or     := and (("OR" | "|") and)*
//! and    := unary+
//! unary  := "-" unary | "(" or ")" | atom
//! atom   := "\"phrase\"" | /regex/flags | key:value | word
//! ```

use super::{
    EntryType, Expr, Location, MatchMode, Perm, Pred, Query, QueryOptions, TextField, TextPattern,
};
use crate::kind::Kind;
use crate::sys;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word { text: String, quoted: bool },
    Regex { pattern: String, flags: String },
    Neg,
    Or,
    LParen,
    RParen,
}

fn tokenize(s: &str) -> Vec<Tok> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let at_token_start = |out: &Vec<Tok>, i: usize, chars: &[char]| {
        i == 0
            || chars[i - 1].is_whitespace()
            || matches!(out.last(), Some(Tok::LParen) | Some(Tok::Neg))
    };
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '(' {
            out.push(Tok::LParen);
            i += 1;
            continue;
        }
        if c == ')' {
            out.push(Tok::RParen);
            i += 1;
            continue;
        }
        if c == '|' {
            out.push(Tok::Or);
            i += 1;
            continue;
        }
        if c == '-'
            && i + 1 < chars.len()
            && !chars[i + 1].is_whitespace()
            && at_token_start(&out, i, &chars)
        {
            out.push(Tok::Neg);
            i += 1;
            continue;
        }
        if c == '"' {
            let start = i + 1;
            let mut j = start;
            while j < chars.len() && chars[j] != '"' {
                j += 1;
            }
            out.push(Tok::Word {
                text: chars[start..j].iter().collect(),
                quoted: true,
            });
            i = (j + 1).min(chars.len());
            continue;
        }
        if c == '/' {
            // `/regex/flags`: closing slash not preceded by a backslash.
            let mut j = i + 1;
            let mut found = None;
            while j < chars.len() {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == '/' {
                    found = Some(j);
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                let mut k = end + 1;
                while k < chars.len() && "imsxu".contains(chars[k]) {
                    k += 1;
                }
                let terminated = k == chars.len() || chars[k].is_whitespace() || chars[k] == ')';
                if end > i + 1 && terminated {
                    out.push(Tok::Regex {
                        pattern: chars[i + 1..end].iter().collect(),
                        flags: chars[end + 1..k].iter().collect(),
                    });
                    i = k;
                    continue;
                }
            }
        }
        // Plain word, possibly `key:"quoted value"`.
        let start = i;
        let mut text = String::new();
        let mut quoted = false;
        while i < chars.len()
            && !chars[i].is_whitespace()
            && chars[i] != ')'
            && !(chars[i] == '(' && i > start)
        {
            if chars[i] == '"' && text.ends_with(':') {
                let mut j = i + 1;
                while j < chars.len() && chars[j] != '"' {
                    text.push(chars[j]);
                    j += 1;
                }
                i = (j + 1).min(chars.len());
                quoted = true;
                break;
            }
            text.push(chars[i]);
            i += 1;
        }
        if text == "OR" {
            out.push(Tok::Or);
        } else if text == "AND" {
            // Implicit anyway.
        } else if !text.is_empty() {
            out.push(Tok::Word { text, quoted });
        }
    }
    out
}

struct Parser<'a> {
    toks: Vec<Tok>,
    pos: usize,
    opts: &'a QueryOptions,
    now: i64,
    warnings: Vec<String>,
}

impl Parser<'_> {
    fn or(&mut self) -> Expr {
        let mut alts = vec![self.and()];
        while self.pos < self.toks.len() && self.toks[self.pos] == Tok::Or {
            self.pos += 1;
            alts.push(self.and());
        }
        simplify(Expr::Or(alts))
    }

    fn and(&mut self) -> Expr {
        let mut parts = Vec::new();
        while self.pos < self.toks.len() {
            match self.toks[self.pos] {
                Tok::Or | Tok::RParen => break,
                _ => parts.push(self.unary()),
            }
        }
        simplify(Expr::And(parts))
    }

    fn unary(&mut self) -> Expr {
        let t = self.toks[self.pos].clone();
        self.pos += 1;
        match t {
            Tok::Neg => {
                if self.pos >= self.toks.len() {
                    return Expr::All;
                }
                match self.unary() {
                    Expr::All => Expr::All,
                    e => Expr::Not(Box::new(e)),
                }
            }
            Tok::LParen => {
                let e = self.or();
                if self.pos < self.toks.len() && self.toks[self.pos] == Tok::RParen {
                    self.pos += 1;
                }
                e
            }
            Tok::RParen | Tok::Or => Expr::All,
            Tok::Regex { pattern, flags } => {
                let cs = if flags.contains('i') {
                    false
                } else {
                    self.opts.case.is_sensitive(&pattern)
                };
                match regex::bytes::RegexBuilder::new(&pattern)
                    .case_insensitive(!cs)
                    .build()
                {
                    Ok(_) => Expr::Pred(Pred::Text(
                        if pattern.contains('/') {
                            TextField::Path
                        } else {
                            TextField::Name
                        },
                        TextPattern {
                            text: pattern,
                            mode: MatchMode::Regex,
                            case_sensitive: cs,
                            whole_word: self.opts.whole_word,
                        },
                    )),
                    Err(e) => {
                        self.warnings
                            .push(format!("Invalid regular expression: {e}"));
                        Expr::All
                    }
                }
            }
            Tok::Word { text, quoted } => self.atom(&text, quoted),
        }
    }

    fn text(&mut self, text: &str, mode: MatchMode, field: TextField) -> Expr {
        if text.is_empty() {
            return Expr::All;
        }
        let cs = self.opts.case.is_sensitive(text);
        if mode == MatchMode::Regex {
            if let Err(e) = regex::bytes::RegexBuilder::new(text)
                .case_insensitive(!cs)
                .build()
            {
                self.warnings
                    .push(format!("Invalid regular expression: {e}"));
                return Expr::All;
            }
        }
        Expr::Pred(Pred::Text(
            field,
            TextPattern {
                text: text.to_string(),
                mode,
                case_sensitive: cs,
                whole_word: self.opts.whole_word,
            },
        ))
    }

    fn word(&mut self, text: &str) -> Expr {
        // `a|b` inside a word is an alternation.
        if text.contains('|') && self.opts.mode != MatchMode::Regex {
            let alts: Vec<Expr> = text
                .split('|')
                .filter(|s| !s.is_empty())
                .map(|s| self.word(s))
                .collect();
            return simplify(Expr::Or(alts));
        }
        let has_glob = text.contains('*') || text.contains('?');
        let mode = match self.opts.mode {
            MatchMode::Substring | MatchMode::Fuzzy if has_glob => MatchMode::Glob,
            m => m,
        };
        let field = if text.contains('/') && mode != MatchMode::Regex {
            TextField::Path
        } else {
            TextField::Name
        };
        let text = if field == TextField::Path && (text.starts_with("~/") || text == "~") {
            crate::paths::expand_tilde(text)
                .to_string_lossy()
                .into_owned()
        } else {
            text.to_string()
        };
        self.text(&text, mode, field)
    }

    fn atom(&mut self, text: &str, quoted: bool) -> Expr {
        if quoted && !text.contains(':') {
            // Phrase: literal substring regardless of the mode.
            return self.text(
                text,
                if self.opts.mode == MatchMode::Exact {
                    MatchMode::Exact
                } else {
                    MatchMode::Substring
                },
                TextField::Name,
            );
        }
        let Some(colon) = text.find(':') else {
            return self.word(text);
        };
        let key = text[..colon].to_ascii_lowercase();
        let value = &text[colon + 1..];
        let known = matches!(
            key.as_str(),
            "kind"
                | "k"
                | "ext"
                | "extension"
                | "size"
                | "modified"
                | "mod"
                | "mtime"
                | "date"
                | "created"
                | "ctime"
                | "btime"
                | "tag"
                | "tags"
                | "in"
                | "where"
                | "perm"
                | "type"
                | "is"
                | "hidden"
                | "name"
                | "path"
                | "regex"
                | "re"
                | "glob"
                | "exact"
        );
        if !known {
            return self.word(text);
        }
        if value.is_empty() {
            return Expr::All;
        }
        let list = || {
            value
                .split([',', '|'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
        };
        match key.as_str() {
            "kind" | "k" => {
                let mut kinds = Vec::new();
                for v in list() {
                    match Kind::parse_filter(v) {
                        Some(k) => kinds.extend(k),
                        None => self.warnings.push(format!("Unknown kind “{v}”")),
                    }
                }
                if kinds.is_empty() {
                    Expr::All
                } else {
                    Expr::Pred(Pred::Kind(kinds))
                }
            }
            "ext" | "extension" => {
                let exts: Vec<String> = list()
                    .into_iter()
                    .map(|e| {
                        e.trim_start_matches("*.")
                            .trim_start_matches('.')
                            .to_lowercase()
                    })
                    .collect();
                Expr::Pred(Pred::Ext(exts))
            }
            "size" => match parse_size_range(value) {
                Some((lo, hi)) => Expr::Pred(Pred::Size(lo, hi)),
                None => {
                    self.warnings.push(format!("Invalid size “{value}”"));
                    Expr::All
                }
            },
            "modified" | "mod" | "mtime" | "date" | "created" | "ctime" | "btime" => {
                match parse_date_range(value, self.now) {
                    Some((lo, hi)) => {
                        if matches!(key.as_str(), "created" | "ctime" | "btime") {
                            Expr::Pred(Pred::Created(lo, hi))
                        } else {
                            Expr::Pred(Pred::Modified(lo, hi))
                        }
                    }
                    None => {
                        self.warnings.push(format!("Invalid date “{value}”"));
                        Expr::All
                    }
                }
            }
            "tag" | "tags" => simplify(Expr::Or(
                list()
                    .into_iter()
                    .map(|t| Expr::Pred(Pred::Tag(t.to_lowercase())))
                    .collect(),
            )),
            "in" | "where" => {
                let alts = value
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|v| {
                        if v.starts_with('/') || v.starts_with('~') {
                            Expr::Pred(Pred::In(Location::Path(crate::paths::normalize(
                                &crate::paths::expand_tilde(v),
                            ))))
                        } else {
                            Expr::Pred(Pred::In(Location::FolderNamed(v.to_lowercase())))
                        }
                    })
                    .collect();
                simplify(Expr::Or(alts))
            }
            "perm" => {
                let v = value.to_ascii_lowercase();
                let p = Perm {
                    read: v.contains('r'),
                    write: v.contains('w'),
                    exec: v.contains('x'),
                };
                if p == Perm::default() {
                    self.warnings
                        .push(format!("Invalid permission “{value}” (use r, w, x)"));
                    Expr::All
                } else {
                    Expr::Pred(Pred::Perm(p))
                }
            }
            "type" | "is" => {
                let mut alts = Vec::new();
                for v in list() {
                    match v.to_ascii_lowercase().as_str() {
                        "file" | "f" => alts.push(Expr::Pred(Pred::Type(EntryType::File))),
                        "dir" | "d" | "folder" | "directory" => {
                            alts.push(Expr::Pred(Pred::Type(EntryType::Folder)))
                        }
                        "symlink" | "link" | "l" | "alias" => {
                            alts.push(Expr::Pred(Pred::Type(EntryType::Symlink)))
                        }
                        "hidden" => alts.push(Expr::Pred(Pred::Hidden(true))),
                        "executable" | "exec" | "x" => alts.push(Expr::Pred(Pred::Perm(Perm {
                            exec: true,
                            ..Default::default()
                        }))),
                        "writable" | "w" => alts.push(Expr::Pred(Pred::Perm(Perm {
                            write: true,
                            ..Default::default()
                        }))),
                        other => self.warnings.push(format!("Unknown type “{other}”")),
                    }
                }
                simplify(Expr::Or(alts))
            }
            "hidden" => match value.to_ascii_lowercase().as_str() {
                "yes" | "true" | "1" | "on" | "only" => Expr::Pred(Pred::Hidden(true)),
                "no" | "false" | "0" | "off" => Expr::Pred(Pred::Hidden(false)),
                _ => {
                    self.warnings.push(format!(
                        "Invalid value “{value}” for hidden: (use yes or no)"
                    ));
                    Expr::All
                }
            },
            "name" => {
                let m = if value.contains('*') || value.contains('?') {
                    MatchMode::Glob
                } else {
                    self.opts.mode
                };
                self.text(value, m, TextField::Name)
            }
            "exact" => self.text(value, MatchMode::Exact, TextField::Name),
            "path" => {
                let v = if value.starts_with('~') {
                    crate::paths::expand_tilde(value)
                        .to_string_lossy()
                        .into_owned()
                } else {
                    value.to_string()
                };
                let m = if v.contains('*') || v.contains('?') {
                    MatchMode::Glob
                } else {
                    MatchMode::Substring
                };
                self.text(&v, m, TextField::Path)
            }
            "regex" | "re" => self.text(
                value,
                MatchMode::Regex,
                if value.contains('/') {
                    TextField::Path
                } else {
                    TextField::Name
                },
            ),
            "glob" => self.text(
                value,
                MatchMode::Glob,
                if value.contains('/') {
                    TextField::Path
                } else {
                    TextField::Name
                },
            ),
            _ => self.word(text),
        }
    }
}

fn simplify(e: Expr) -> Expr {
    match e {
        Expr::And(v) => {
            let mut v: Vec<Expr> = v
                .into_iter()
                .map(simplify)
                .filter(|e| *e != Expr::All)
                .collect();
            match v.len() {
                0 => Expr::All,
                1 => v.pop().unwrap(),
                _ => Expr::And(v),
            }
        }
        Expr::Or(v) => {
            let v: Vec<Expr> = v.into_iter().map(simplify).collect();
            // An empty alternative (e.g. "foo OR" while typing) is ignored rather than matching all.
            let mut v: Vec<Expr> = v.into_iter().filter(|e| *e != Expr::All).collect();
            match v.len() {
                0 => Expr::All,
                1 => v.pop().unwrap(),
                _ => Expr::Or(v),
            }
        }
        Expr::Not(inner) => match simplify(*inner) {
            Expr::All => Expr::All,
            e => Expr::Not(Box::new(e)),
        },
        other => other,
    }
}

pub(super) fn parse(text: &str, options: QueryOptions, now: i64) -> Query {
    let toks = tokenize(text);
    let mut p = Parser {
        toks,
        pos: 0,
        opts: &options,
        now,
        warnings: Vec::new(),
    };
    let mut parts = Vec::new();
    while p.pos < p.toks.len() {
        parts.push(p.or());
        // Stray closing parenthesis.
        if p.pos < p.toks.len() && p.toks[p.pos] == Tok::RParen {
            p.pos += 1;
        }
    }
    let expr = simplify(Expr::And(parts));
    let warnings = p.warnings;
    Query {
        text: text.to_string(),
        expr,
        options,
        warnings,
    }
}

/// Parses a size filter value into an inclusive byte range.
///
/// `>10mb`, `>=1g`, `<500k`, `<=2kb`, `=0`, `10mb..1gb`, `1.5m` (at least), `empty`.
/// Units are decimal (k = 1000) like Finder; `kib`/`mib`/`gib` are binary.
pub fn parse_size_range(v: &str) -> Option<(u64, u64)> {
    let v = v.trim().to_ascii_lowercase();
    if v == "empty" || v == "zero" {
        return Some((0, 0));
    }
    if let Some((a, b)) = v.split_once("..") {
        let lo = if a.is_empty() { 0 } else { parse_size(a)? };
        let hi = if b.is_empty() {
            u64::MAX
        } else {
            parse_size(b)?
        };
        return Some((lo, hi));
    }
    for (op, f) in [(">=", 0u8), ("<=", 1), (">", 2), ("<", 3), ("=", 4)] {
        if let Some(rest) = v.strip_prefix(op) {
            let n = parse_size(rest)?;
            return Some(match f {
                0 => (n, u64::MAX),
                1 => (0, n),
                2 => (n.saturating_add(1), u64::MAX),
                3 => (0, n.saturating_sub(1)),
                _ => (n, n),
            });
        }
    }
    Some((parse_size(&v)?, u64::MAX))
}

fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match unit.trim() {
        "" | "b" => 1.0,
        "k" | "kb" => 1e3,
        "m" | "mb" => 1e6,
        "g" | "gb" => 1e9,
        "t" | "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1024.0 * 1024.0,
        "gib" => 1024.0 * 1024.0 * 1024.0,
        "tib" => 1024f64.powi(4),
        _ => return None,
    };
    if n < 0.0 || !n.is_finite() {
        return None;
    }
    Some((n * mult).round() as u64)
}

/// Parses a date filter value into a half-open Unix-time range `[lo, hi)` in local time.
///
/// `today`, `yesterday`, `thisweek`, `lastweek`, `thismonth`, `lastmonth`, `thisyear`,
/// `lastyear`, relative `30m`/`12h`/`7d`/`2w`/`3mo`/`1y` (within the last …; `<7d` is the
/// same, `>30d` means older than 30 days), dates
/// `2024-05-01`, `2024-05`, `2024`, comparisons `<2024-05-01`, `>=2024-05-01`, and ranges
/// `2024-01-01..2024-03-31`.
pub fn parse_date_range(v: &str, now: i64) -> Option<(i64, i64)> {
    let v = v.trim().to_ascii_lowercase();
    if let Some((a, b)) = v.split_once("..") {
        let lo = if a.is_empty() {
            i64::MIN
        } else {
            parse_date_range(a, now)?.0
        };
        let hi = if b.is_empty() {
            i64::MAX
        } else {
            parse_date_range(b, now)?.1
        };
        return Some((lo, hi));
    }
    for (op, f) in [(">=", 0u8), ("<=", 1), (">", 2), ("<", 3)] {
        if let Some(rest) = v.strip_prefix(op) {
            let (lo, hi) = parse_date_range(rest, now)?;
            // For relative values ("<7d" = older than 7 days), ">" and "<" mean older/newer.
            let relative = rest
                .trim()
                .chars()
                .last()
                .map(|c| c.is_ascii_alphabetic())
                .unwrap_or(false)
                && rest
                    .trim()
                    .chars()
                    .next()
                    .map(|c| c.is_ascii_digit())
                    .unwrap_or(false);
            if relative {
                return Some(match f {
                    0 | 2 => (i64::MIN, lo),
                    _ => (lo, i64::MAX),
                });
            }
            return Some(match f {
                0 => (lo, i64::MAX),
                1 => (i64::MIN, hi),
                2 => (hi, i64::MAX),
                _ => (i64::MIN, lo),
            });
        }
    }
    let today = sys::local_day_start(now);
    let day = |t: i64| sys::local_day_start(t);
    let (y, m) = sys::local_year_month(now);
    let r = match v.as_str() {
        "today" => (today, i64::MAX),
        "yesterday" => (day(today - 43200), today),
        "thisweek" | "week" => (week_start(now), i64::MAX),
        "lastweek" => {
            let ws = week_start(now);
            (week_start(ws - 43200), ws)
        }
        "thismonth" | "month" => (sys::local_date(y, m, 1), i64::MAX),
        "lastmonth" => (sys::local_date(y, m - 1, 1), sys::local_date(y, m, 1)),
        "thisyear" | "year" => (sys::local_date(y, 1, 1), i64::MAX),
        "lastyear" => (sys::local_date(y - 1, 1, 1), sys::local_date(y, 1, 1)),
        _ => {
            if let Some(secs) = parse_relative(&v) {
                return Some((now - secs, i64::MAX));
            }
            return parse_date(&v);
        }
    };
    Some(r)
}

fn week_start(t: i64) -> i64 {
    let d = sys::local_day_start(t);
    let wd = sys::local_weekday(d + 3600);
    // Step back day by day to be correct across DST changes.
    let mut s = d;
    for _ in 0..wd {
        s = sys::local_day_start(s - 43200);
    }
    s
}

fn parse_relative(v: &str) -> Option<i64> {
    let split = v.find(|c: char| !c.is_ascii_digit())?;
    if split == 0 {
        return None;
    }
    let n: i64 = v[..split].parse().ok()?;
    let unit = match &v[split..] {
        "s" | "sec" | "secs" => 1,
        "m" | "min" | "mins" => 60,
        "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
        "d" | "day" | "days" => 86400,
        "w" | "wk" | "week" | "weeks" => 7 * 86400,
        "mo" | "month" | "months" => 30 * 86400,
        "y" | "yr" | "year" | "years" => 365 * 86400,
        _ => return None,
    };
    n.checked_mul(unit)
}

fn parse_date(v: &str) -> Option<(i64, i64)> {
    let parts: Vec<&str> = v.split(['-', '/', '.']).collect();
    let num = |s: &str| s.parse::<i32>().ok();
    match parts.as_slice() {
        [y] if y.len() == 4 => {
            let y = num(y)?;
            Some((sys::local_date(y, 1, 1), sys::local_date(y + 1, 1, 1)))
        }
        [y, m] if y.len() == 4 => {
            let (y, m) = (num(y)?, num(m)?);
            if !(1..=12).contains(&m) {
                return None;
            }
            Some((sys::local_date(y, m, 1), sys::local_date(y, m + 1, 1)))
        }
        [y, m, d] if y.len() == 4 => {
            let (y, m, d) = (num(y)?, num(m)?, num(d)?);
            if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
                return None;
            }
            let lo = sys::local_date(y, m, d);
            Some((lo, sys::local_date(y, m, d + 1)))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::query::CaseMode;

    fn q(s: &str) -> Expr {
        parse(s, QueryOptions::default(), 1_714_600_000).expr
    }

    fn name(t: &str) -> Expr {
        Expr::Pred(Pred::Text(
            TextField::Name,
            TextPattern {
                text: t.into(),
                mode: MatchMode::Substring,
                case_sensitive: false,
                whole_word: false,
            },
        ))
    }

    #[test]
    fn words_and_or_not() {
        assert_eq!(q(""), Expr::All);
        assert_eq!(q("foo"), name("foo"));
        assert_eq!(q("foo bar"), Expr::And(vec![name("foo"), name("bar")]));
        assert_eq!(q("foo OR bar"), Expr::Or(vec![name("foo"), name("bar")]));
        assert_eq!(
            q("foo | bar baz"),
            Expr::Or(vec![name("foo"), Expr::And(vec![name("bar"), name("baz")])])
        );
        assert_eq!(
            q("foo -bar"),
            Expr::And(vec![name("foo"), Expr::Not(Box::new(name("bar")))])
        );
        assert_eq!(
            q("(a | b) c"),
            Expr::And(vec![Expr::Or(vec![name("a"), name("b")]), name("c")])
        );
        assert_eq!(q("a|b"), Expr::Or(vec![name("a"), name("b")]));
        assert_eq!(q("\"annual report\""), name("annual report"));
        assert_eq!(q("foo-bar"), name("foo-bar"));
        // Incomplete input while typing.
        assert_eq!(q("foo OR"), name("foo"));
        assert_eq!(q("kind:"), Expr::All);
        assert_eq!(q("foo -"), Expr::And(vec![name("foo"), name("-")]));
        assert_eq!(q("(foo"), name("foo"));
        assert_eq!(q("foo)"), name("foo"));
    }

    #[test]
    fn filters() {
        assert_eq!(q("kind:pdf"), Expr::Pred(Pred::Kind(vec![Kind::Pdf])));
        assert_eq!(
            q("kind:pdf|image"),
            Expr::Pred(Pred::Kind(vec![Kind::Pdf, Kind::Image]))
        );
        assert_eq!(
            q("ext:rs,.TOML"),
            Expr::Pred(Pred::Ext(vec!["rs".into(), "toml".into()]))
        );
        assert_eq!(
            q("size:>10mb"),
            Expr::Pred(Pred::Size(10_000_001, u64::MAX))
        );
        assert_eq!(q("type:dir"), Expr::Pred(Pred::Type(EntryType::Folder)));
        assert_eq!(
            q("perm:x"),
            Expr::Pred(Pred::Perm(Perm {
                exec: true,
                ..Default::default()
            }))
        );
        assert_eq!(q("tag:Red"), Expr::Pred(Pred::Tag("red".into())));
        assert_eq!(
            q("in:/srv/data"),
            Expr::Pred(Pred::In(Location::Path("/srv/data".into())))
        );
        assert_eq!(
            q("in:Projects"),
            Expr::Pred(Pred::In(Location::FolderNamed("projects".into())))
        );
        assert_eq!(
            q("in:\"/srv/my data\""),
            Expr::Pred(Pred::In(Location::Path("/srv/my data".into())))
        );
        assert_eq!(q("hidden:yes"), Expr::Pred(Pred::Hidden(true)));
        assert!(matches!(
            q("modified:today"),
            Expr::Pred(Pred::Modified(_, i64::MAX))
        ));
        assert!(matches!(q("created:2024"), Expr::Pred(Pred::Created(_, _))));
        // Unknown keys are text.
        assert_eq!(q("foo:bar"), name("foo:bar"));
        let p = parse("size:abc kind:nope", QueryOptions::default(), 0);
        assert_eq!(p.expr, Expr::All);
        assert_eq!(p.warnings.len(), 2);
    }

    #[test]
    fn modes() {
        let glob = q("*.rs");
        assert!(matches!(
            glob,
            Expr::Pred(Pred::Text(
                TextField::Name,
                TextPattern {
                    mode: MatchMode::Glob,
                    ..
                }
            ))
        ));
        let re = q("/^a.c$/i");
        assert!(matches!(
            re,
            Expr::Pred(Pred::Text(
                TextField::Name,
                TextPattern {
                    mode: MatchMode::Regex,
                    case_sensitive: false,
                    ..
                }
            ))
        ));
        assert!(parse("/(/", QueryOptions::default(), 0).warnings.len() == 1);
        let path = q("src/main");
        assert!(matches!(path, Expr::Pred(Pred::Text(TextField::Path, _))));
        assert!(matches!(
            q("/usr/bin"),
            Expr::Pred(Pred::Text(TextField::Path, _))
        ));
        let smart = parse(
            "Foo bar",
            QueryOptions {
                case: CaseMode::Smart,
                ..Default::default()
            },
            0,
        )
        .expr;
        match smart {
            Expr::And(v) => {
                assert!(matches!(
                    &v[0],
                    Expr::Pred(Pred::Text(
                        _,
                        TextPattern {
                            case_sensitive: true,
                            ..
                        }
                    ))
                ));
                assert!(matches!(
                    &v[1],
                    Expr::Pred(Pred::Text(
                        _,
                        TextPattern {
                            case_sensitive: false,
                            ..
                        }
                    ))
                ));
            }
            _ => panic!(),
        }
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size_range("<1k"), Some((0, 999)));
        assert_eq!(parse_size_range(">=1.5mb"), Some((1_500_000, u64::MAX)));
        assert_eq!(parse_size_range("1kib..2kib"), Some((1024, 2048)));
        assert_eq!(parse_size_range("=0"), Some((0, 0)));
        assert_eq!(parse_size_range("10mb"), Some((10_000_000, u64::MAX)));
        assert_eq!(parse_size_range("10zb"), None);
    }

    #[test]
    fn dates() {
        let now = sys::local_date(2024, 5, 15) + 12 * 3600; // Wednesday noon
        let d = |y, m, dd| sys::local_date(y, m, dd);
        assert_eq!(
            parse_date_range("today", now),
            Some((d(2024, 5, 15), i64::MAX))
        );
        assert_eq!(
            parse_date_range("yesterday", now),
            Some((d(2024, 5, 14), d(2024, 5, 15)))
        );
        assert_eq!(
            parse_date_range("thisweek", now),
            Some((d(2024, 5, 13), i64::MAX))
        );
        assert_eq!(
            parse_date_range("lastweek", now),
            Some((d(2024, 5, 6), d(2024, 5, 13)))
        );
        assert_eq!(
            parse_date_range("thismonth", now),
            Some((d(2024, 5, 1), i64::MAX))
        );
        assert_eq!(
            parse_date_range("lastmonth", now),
            Some((d(2024, 4, 1), d(2024, 5, 1)))
        );
        assert_eq!(
            parse_date_range("7d", now),
            Some((now - 7 * 86400, i64::MAX))
        );
        assert_eq!(
            parse_date_range("<7d", now),
            Some((now - 7 * 86400, i64::MAX))
        );
        assert_eq!(
            parse_date_range(">30d", now),
            Some((i64::MIN, now - 30 * 86400))
        );
        assert_eq!(
            parse_date_range("<2024-05-01", now),
            Some((i64::MIN, d(2024, 5, 1)))
        );
        assert_eq!(
            parse_date_range(">2024-05-01", now),
            Some((d(2024, 5, 2), i64::MAX))
        );
        assert_eq!(
            parse_date_range(">=2024-05-01", now),
            Some((d(2024, 5, 1), i64::MAX))
        );
        assert_eq!(
            parse_date_range("2024-05", now),
            Some((d(2024, 5, 1), d(2024, 6, 1)))
        );
        assert_eq!(
            parse_date_range("2023", now),
            Some((d(2023, 1, 1), d(2024, 1, 1)))
        );
        assert_eq!(
            parse_date_range("2024-01-01..2024-01-31", now),
            Some((d(2024, 1, 1), d(2024, 2, 1)))
        );
        assert_eq!(parse_date_range("2024-13-01", now), None);
        assert_eq!(parse_date_range("soon", now), None);
    }
}
