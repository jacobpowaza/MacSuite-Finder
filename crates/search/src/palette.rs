//! Command palette ranking: a generic fuzzy ranker over caller-provided items, with the same
//! scoring and highlighting as file search.

use std::ops::Range;
use std::path::PathBuf;

use crate::query::matcher::{TextMatcher, merge_ranges};
use crate::query::{MatchMode, TextField, TextPattern};

/// What a palette entry represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaletteKind {
    /// An app command (caller supplied).
    Action,
    File,
    Folder,
    /// A recently opened item.
    Recent,
    /// A sidebar location, volume or other place (caller supplied).
    Location,
}

/// An entry offered to the palette.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteItem {
    pub id: String,
    pub title: String,
    /// Extra words that match but are not shown (e.g. "trash bin delete").
    pub keywords: Vec<String>,
    /// Secondary text (shortcut, path…).
    pub detail: Option<String>,
    pub kind: PaletteKind,
    /// Added to the score (e.g. for frequently used commands).
    pub boost: i32,
    pub path: Option<PathBuf>,
}

impl PaletteItem {
    pub fn action(
        id: impl Into<String>,
        title: impl Into<String>,
        keywords: &[&str],
    ) -> PaletteItem {
        PaletteItem {
            id: id.into(),
            title: title.into(),
            keywords: keywords.iter().map(|s| s.to_string()).collect(),
            detail: None,
            kind: PaletteKind::Action,
            boost: 0,
            path: None,
        }
    }
}

/// A ranked palette entry.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteHit {
    pub id: String,
    pub title: String,
    pub detail: Option<String>,
    pub kind: PaletteKind,
    pub path: Option<PathBuf>,
    pub score: i64,
    /// Byte ranges of `title` to highlight.
    pub title_ranges: Vec<Range<usize>>,
}

fn matchers(query: &str) -> Vec<TextMatcher> {
    query
        .split_whitespace()
        .filter_map(|w| {
            TextMatcher::new(
                TextField::Name,
                &TextPattern {
                    text: w.to_string(),
                    mode: MatchMode::Fuzzy,
                    case_sensitive: false,
                    whole_word: false,
                },
            )
            .ok()
        })
        .collect()
}

/// Scores one item against compiled words; every word must match the title or a keyword.
fn score_item(ms: &[TextMatcher], item: &PaletteItem) -> Option<(i64, Vec<Range<usize>>)> {
    let title_lower = item.title.to_lowercase();
    let mut total = 0i64;
    let mut ranges = Vec::new();
    for m in ms {
        let t = m.score(item.title.as_bytes(), title_lower.as_bytes());
        let k = item
            .keywords
            .iter()
            .filter_map(|kw| {
                let l = kw.to_lowercase();
                m.score(kw.as_bytes(), l.as_bytes())
            })
            .max()
            .map(|s| s * 4 / 5);
        match (t, k) {
            (Some(ts), ks) if ts >= ks.unwrap_or(i32::MIN) => {
                total += ts as i64;
                ranges.extend(m.ranges(&item.title));
            }
            (_, Some(ks)) => total += ks as i64,
            _ => return None,
        }
    }
    Some((total + item.boost as i64, merge_ranges(ranges)))
}

/// Ranks `items` for `query` (best first, at most `limit`). An empty query keeps the caller's
/// order, sorted by boost.
pub fn rank(query: &str, items: &[PaletteItem], limit: usize) -> Vec<PaletteHit> {
    let ms = matchers(query);
    let mut hits: Vec<(usize, PaletteHit)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, it)| {
            let (score, title_ranges) = if ms.is_empty() {
                (it.boost as i64, Vec::new())
            } else {
                score_item(&ms, it)?
            };
            Some((
                i,
                PaletteHit {
                    id: it.id.clone(),
                    title: it.title.clone(),
                    detail: it.detail.clone(),
                    kind: it.kind,
                    path: it.path.clone(),
                    score,
                    title_ranges,
                },
            ))
        })
        .collect();
    hits.sort_by(|a, b| {
        b.1.score
            .cmp(&a.1.score)
            .then(a.1.title.len().cmp(&b.1.title.len()))
            .then(a.0.cmp(&b.0))
    });
    hits.truncate(limit);
    hits.into_iter().map(|(_, h)| h).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<PaletteItem> {
        vec![
            PaletteItem::action("new-folder", "New Folder", &["create", "mkdir"]),
            PaletteItem::action("new-window", "New Window", &[]),
            PaletteItem::action("empty-trash", "Empty Trash", &["delete", "bin"]),
            PaletteItem::action("go-home", "Go to Home", &["house"]),
            PaletteItem::action("toggle-hidden", "Show Hidden Files", &["dotfiles"]),
        ]
    }

    #[test]
    fn ranks_and_highlights() {
        let r = rank("nf", &items(), 10);
        assert_eq!(r[0].id, "new-folder");
        assert_eq!(r[0].title_ranges, vec![0..1, 4..5]);
        let r = rank("new win", &items(), 10);
        assert_eq!(r[0].id, "new-window");
        let r = rank("bin", &items(), 10);
        assert_eq!(r[0].id, "empty-trash");
        assert!(r[0].title_ranges.is_empty());
        let r = rank("hidden", &items(), 10);
        assert_eq!(r[0].id, "toggle-hidden");
        assert!(rank("zzz", &items(), 10).is_empty());
        assert_eq!(rank("", &items(), 2).len(), 2);
    }

    #[test]
    fn boost_breaks_ties() {
        let mut v = vec![
            PaletteItem::action("a", "Open", &[]),
            PaletteItem::action("b", "Open", &[]),
        ];
        v[1].boost = 5;
        assert_eq!(rank("open", &v, 10)[0].id, "b");
    }
}
