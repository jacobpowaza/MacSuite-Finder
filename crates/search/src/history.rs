//! Open history for frecency ranking: how often and how recently files were opened.
//!
//! Stored as a small text file, one entry per line: `count<TAB>last-open<TAB>path`, with `\`,
//! tab and newline in paths escaped as `\\`, `\t`, `\n`.

use std::collections::HashMap;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    count: u32,
    last: i64,
}

/// In-memory open history.
#[derive(Clone, Debug, Default)]
pub struct History {
    entries: HashMap<PathBuf, Entry>,
    capacity: usize,
}

fn escape(p: &Path) -> Vec<u8> {
    let mut out = Vec::new();
    for &b in p.as_os_str().as_bytes() {
        match b {
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\t' => out.extend_from_slice(b"\\t"),
            b'\n' => out.extend_from_slice(b"\\n"),
            _ => out.push(b),
        }
    }
    out
}

fn unescape(b: &[u8]) -> PathBuf {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            out.push(match b[i + 1] {
                b't' => b'\t',
                b'n' => b'\n',
                other => other,
            });
            i += 2;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    PathBuf::from(std::ffi::OsString::from_vec(out))
}

impl History {
    pub fn new(capacity: usize) -> History {
        History {
            entries: HashMap::new(),
            capacity: capacity.max(1),
        }
    }

    /// Loads `path`; missing or unreadable files give an empty history.
    pub fn load(path: &Path, capacity: usize) -> History {
        let mut h = History::new(capacity);
        let Ok(data) = std::fs::read(path) else {
            return h;
        };
        for line in data.split(|&b| b == b'\n') {
            let mut parts = line.splitn(3, |&b| b == b'\t');
            let (Some(c), Some(l), Some(p)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let (Some(count), Some(last)) = (
                std::str::from_utf8(c).ok().and_then(|s| s.parse().ok()),
                std::str::from_utf8(l).ok().and_then(|s| s.parse().ok()),
            ) else {
                continue;
            };
            if p.is_empty() {
                continue;
            }
            h.entries.insert(unescape(p), Entry { count, last });
        }
        h.trim();
        h
    }

    /// Saves atomically.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut v: Vec<(&PathBuf, &Entry)> = self.entries.iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1.last));
        let mut out = Vec::new();
        for (p, e) in v {
            out.extend_from_slice(format!("{}\t{}\t", e.count, e.last).as_bytes());
            out.extend_from_slice(&escape(p));
            out.push(b'\n');
        }
        crate::paths::write_atomic(path, &out)
    }

    pub fn record(&mut self, path: &Path, now: i64) {
        let e = self.entries.entry(path.to_path_buf()).or_insert(Entry {
            count: 0,
            last: now,
        });
        e.count = e.count.saturating_add(1);
        e.last = now;
        self.trim();
    }

    pub fn forget(&mut self, path: &Path) {
        self.entries.remove(path);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Keeps the `capacity` entries with the highest frecency.
    fn trim(&mut self) {
        if self.entries.len() <= self.capacity {
            return;
        }
        let now = self.entries.values().map(|e| e.last).max().unwrap_or(0);
        let mut v: Vec<(PathBuf, Entry)> = self.entries.drain().collect();
        v.sort_by(|a, b| frecency(&b.1, now).total_cmp(&frecency(&a.1, now)));
        v.truncate(self.capacity);
        self.entries = v.into_iter().collect();
    }

    /// Ranking boosts (0..=200) for every entry.
    pub fn boosts(&self, now: i64) -> Vec<(PathBuf, f32)> {
        self.entries
            .iter()
            .map(|(p, e)| (p.clone(), frecency(e, now)))
            .collect()
    }

    /// Most recently opened paths, newest first.
    pub fn recent(&self, limit: usize) -> Vec<PathBuf> {
        let mut v: Vec<(&PathBuf, &Entry)> = self.entries.iter().collect();
        v.sort_by_key(|e| std::cmp::Reverse(e.1.last));
        v.into_iter().take(limit).map(|(p, _)| p.clone()).collect()
    }
}

fn frecency(e: &Entry, now: i64) -> f32 {
    let age = (now - e.last).max(0) as f32 / 86400.0;
    let recency = if age < 1.0 {
        1.0
    } else if age < 7.0 {
        0.8
    } else if age < 30.0 {
        0.5
    } else if age < 365.0 {
        0.3
    } else {
        0.1
    };
    (40.0 * (1.0 + e.count as f32).ln() * recency).min(200.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_boosts() {
        let t = tempfile::tempdir().unwrap();
        let f = t.path().join("hist");
        let mut h = History::new(10);
        h.record(Path::new("/a/tab\there"), 1000);
        h.record(Path::new("/a/b"), 1000);
        h.record(Path::new("/a/b"), 2000);
        h.save(&f).unwrap();
        let back = History::load(&f, 10);
        assert_eq!(back.len(), 2);
        let boosts: HashMap<PathBuf, f32> = back.boosts(2000).into_iter().collect();
        assert!(boosts[Path::new("/a/b")] > boosts[Path::new("/a/tab\there")]);
        assert_eq!(back.recent(1), vec![PathBuf::from("/a/b")]);
    }

    #[test]
    fn capacity_keeps_best() {
        let mut h = History::new(2);
        h.record(Path::new("/x"), 10);
        h.record(Path::new("/x"), 10);
        h.record(Path::new("/y"), 10);
        h.record(Path::new("/z"), 10);
        assert_eq!(h.len(), 2);
        assert!(h.boosts(10).iter().any(|(p, _)| p == Path::new("/x")));
    }
}
