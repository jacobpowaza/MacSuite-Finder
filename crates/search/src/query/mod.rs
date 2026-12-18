//! Query language: Finder-style plain text plus power syntax.
//!
//! ```text
//! report kind:pdf modified:thisweek          words are ANDed
//! invoice OR receipt                         also `|`
//! "annual report" -draft                     phrases, exclusion
//! (photo | image) size:>2mb in:~/Pictures    grouping, filters
//! *.rs  te?t                                 glob wildcards
//! /^img_\d+\.jpe?g$/i                        regular expression
//! src/main                                   terms with `/` match the full path
//! ```
//!
//! See the crate README for the full list of filters.

pub(crate) mod exec;
pub(crate) mod matcher;
mod parse;

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::kind::Kind;

pub use parse::{parse_date_range, parse_size_range};

/// How plain words match names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    /// Substring anywhere in the name (word starts and prefixes rank higher). Words containing
    /// `*` or `?` are globs.
    #[default]
    Substring,
    /// Characters in order (fzf / VS Code quick-open style); substring matches still rank first.
    Fuzzy,
    /// Shell wildcards over the whole name (`*`, `?`, `[abc]`).
    Glob,
    /// Each word is a regular expression.
    Regex,
    /// The whole name must equal the word.
    Exact,
}

/// Case sensitivity.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CaseMode {
    #[default]
    Insensitive,
    Sensitive,
    /// Sensitive only when the word contains an uppercase letter.
    Smart,
}

impl CaseMode {
    pub fn is_sensitive(self, text: &str) -> bool {
        match self {
            CaseMode::Insensitive => false,
            CaseMode::Sensitive => true,
            CaseMode::Smart => text.chars().any(|c| c.is_uppercase()),
        }
    }
}

/// Result order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    #[default]
    Relevance,
    Name,
    Modified,
    Created,
    Size,
    Kind,
}

/// Options that apply to a whole query.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct QueryOptions {
    pub mode: MatchMode,
    pub case: CaseMode,
    /// Words must match whole words of the name.
    pub whole_word: bool,
    /// Include hidden items. `None` uses the configuration (a `hidden:` filter also overrides).
    pub include_hidden: Option<bool>,
    /// Maximum results; 0 uses the configuration.
    pub limit: usize,
    pub sort: SortOrder,
    /// Reverse the natural order (relevance and dates: best/newest first; name: A–Z; size:
    /// largest first).
    pub reverse: bool,
}

impl Default for QueryOptions {
    fn default() -> Self {
        QueryOptions {
            mode: MatchMode::Substring,
            case: CaseMode::Insensitive,
            whole_word: false,
            include_hidden: None,
            limit: 0,
            sort: SortOrder::Relevance,
            reverse: false,
        }
    }
}

/// A text pattern.
#[derive(Clone, Debug, PartialEq)]
pub struct TextPattern {
    pub text: String,
    pub mode: MatchMode,
    pub case_sensitive: bool,
    pub whole_word: bool,
}

/// What a text pattern is matched against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextField {
    Name,
    /// The full absolute path.
    Path,
}

/// Entry type filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryType {
    File,
    Folder,
    Symlink,
}

/// `in:` location.
#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    /// Inside this folder (recursively).
    Path(PathBuf),
    /// Inside any folder with this name (case-insensitive).
    FolderNamed(String),
}

/// Permission filter (for the current user).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Perm {
    pub read: bool,
    pub write: bool,
    pub exec: bool,
}

/// A single condition.
#[derive(Clone, Debug, PartialEq)]
pub enum Pred {
    Text(TextField, TextPattern),
    Kind(Vec<Kind>),
    /// Lowercase extensions without the dot.
    Ext(Vec<String>),
    /// Inclusive byte range.
    Size(u64, u64),
    /// Half-open Unix-time range `[lo, hi)`.
    Modified(i64, i64),
    Created(i64, i64),
    Tag(String),
    In(Location),
    Perm(Perm),
    Type(EntryType),
    Hidden(bool),
}

/// Boolean structure of a query.
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    /// Matches everything.
    All,
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    Pred(Pred),
}

impl Expr {
    /// Visits predicates that are not under a negation.
    pub fn positive_preds<'a>(&'a self, out: &mut Vec<&'a Pred>) {
        match self {
            Expr::All | Expr::Not(_) => {}
            Expr::And(v) | Expr::Or(v) => v.iter().for_each(|e| e.positive_preds(out)),
            Expr::Pred(p) => out.push(p),
        }
    }

    /// Whether any predicate (positive or negated) satisfies `f`.
    pub fn any_pred(&self, f: &dyn Fn(&Pred) -> bool) -> bool {
        match self {
            Expr::All => false,
            Expr::Not(e) => e.any_pred(f),
            Expr::And(v) | Expr::Or(v) => v.iter().any(|e| e.any_pred(f)),
            Expr::Pred(p) => f(p),
        }
    }
}

/// A parsed query.
#[derive(Clone, Debug, PartialEq)]
pub struct Query {
    pub text: String,
    pub expr: Expr,
    pub options: QueryOptions,
    /// Problems found while parsing (invalid filter values, bad regexes); the offending parts
    /// are ignored so that queries typed incrementally keep working.
    pub warnings: Vec<String>,
}

impl Query {
    /// Parses `text` with `options`. Never fails: problems are reported in `warnings`.
    pub fn parse(text: &str, options: QueryOptions) -> Query {
        parse::parse(text, options, crate::sys::now())
    }

    /// Parses with an explicit "now" (for tests and saved searches evaluated later).
    pub fn parse_at(text: &str, options: QueryOptions, now: i64) -> Query {
        parse::parse(text, options, now)
    }

    /// A query that matches everything.
    pub fn all() -> Query {
        Query {
            text: String::new(),
            expr: Expr::All,
            options: QueryOptions::default(),
            warnings: Vec::new(),
        }
    }

    /// Whether the query has no conditions at all.
    pub fn is_empty(&self) -> bool {
        self.expr == Expr::All
    }

    /// Whether the query hides hidden files (given the configured default).
    pub(crate) fn include_hidden(&self, default: bool) -> bool {
        let mut explicit = None;
        let mut v = Vec::new();
        self.expr.positive_preds(&mut v);
        for p in v {
            if let Pred::Hidden(h) = p {
                explicit = Some(*h);
            }
        }
        explicit.or(self.options.include_hidden).unwrap_or(default)
    }
}

/// Where to search.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    /// Everything indexed ("This Mac").
    #[default]
    Everywhere,
    /// Inside these folders, recursively. Folders outside the index are searched live.
    Folders(Vec<PathBuf>),
}

impl Scope {
    pub fn folder(p: impl Into<PathBuf>) -> Scope {
        Scope::Folders(vec![p.into()])
    }
}
