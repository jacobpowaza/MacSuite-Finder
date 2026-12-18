//! Browser data model: folders, sorting, selection and navigation history. UI-independent.

use crate::sidebar::Place;
use std::cmp::Ordering;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ahash::{AHashMap, AHashSet};
use fsx::{DirEvent, DirHandle, Entry, FsError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum ViewMode {
    #[default]
    Icons,
    List,
    Columns,
    Gallery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    #[default]
    Name,
    Kind,
    DateModified,
    DateCreated,
    DateLastOpened,
    DateAdded,
    Size,
    Tags,
}

impl SortKey {
    pub fn title(self) -> &'static str {
        match self {
            SortKey::Name => "Name",
            SortKey::Kind => "Kind",
            SortKey::DateModified => "Date Modified",
            SortKey::DateCreated => "Date Created",
            SortKey::DateLastOpened => "Date Last Opened",
            SortKey::DateAdded => "Date Added",
            SortKey::Size => "Size",
            SortKey::Tags => "Tags",
        }
    }
    /// Natural default direction when a column header is first clicked (dates/sizes newest/
    /// largest first, like Finder).
    pub fn default_ascending(self) -> bool {
        matches!(self, SortKey::Name | SortKey::Kind | SortKey::Tags)
    }
}

/// Finder-style "localized standard" comparison: case-insensitive, numbers compared by value.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let mut ai = a.chars().peekable();
    let mut bi = b.chars().peekable();
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(&c) = ai.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(&c) = bi.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = fold(x).cmp(&fold(y));
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

fn fold(c: char) -> char {
    // Case-insensitive and ignore common diacritics for ordering.
    let c = c.to_lowercase().next().unwrap_or(c);
    match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ą' => 'a',
        'ç' | 'ć' | 'č' => 'c',
        'è' | 'é' | 'ê' | 'ë' | 'ę' | 'ě' => 'e',
        'ì' | 'í' | 'î' | 'ï' => 'i',
        'ł' => 'l',
        'ñ' | 'ń' | 'ň' => 'n',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
        'ś' | 'š' => 's',
        'ù' | 'ú' | 'û' | 'ü' | 'ů' => 'u',
        'ý' | 'ÿ' => 'y',
        'ź' | 'ż' | 'ž' => 'z',
        _ => c,
    }
}

/// Filter-as-you-type matching: is every character of `query` (whitespace ignored) found in
/// `text` in order, ignoring case and common diacritics? Returns the byte ranges of `text` that
/// matched: a contiguous run when the query occurs as a substring (that reads best), else the
/// earliest subsequence. `None` when it doesn't match.
pub fn fuzzy_match(text: &str, query: &str) -> Option<Vec<(usize, usize)>> {
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    if q.is_empty() {
        return Some(Vec::new());
    }
    let t: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let end_of = |k: usize| t.get(k + 1).map(|x| x.0).unwrap_or(text.len());
    // The whole query (spaces included) as a run of characters.
    let full: Vec<char> = query.chars().map(fold).collect();
    if full.len() <= t.len() {
        for s in 0..=(t.len() - full.len()) {
            if (0..full.len()).all(|k| t[s + k].1 == full[k]) {
                return Some(vec![(t[s].0, end_of(s + full.len() - 1))]);
            }
        }
    }
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut qi = 0;
    for (k, &(i, c)) in t.iter().enumerate() {
        if qi < q.len() && c == q[qi] {
            let e = end_of(k);
            match out.last_mut() {
                Some(last) if last.1 == i => last.1 = e,
                _ => out.push((i, e)),
            }
            qi += 1;
        }
    }
    (qi == q.len()).then_some(out)
}

/// Like [`fuzzy_match`] but returns whatever prefix of the query matched (for highlighting a
/// name whose display was truncated: the hidden part may hold the rest).
pub fn match_ranges(text: &str, query: &str) -> Vec<(usize, usize)> {
    if let Some(v) = fuzzy_match(text, query) {
        return v;
    }
    let q: Vec<char> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
    let t: Vec<(usize, char)> = text.char_indices().map(|(i, c)| (i, fold(c))).collect();
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut qi = 0;
    for (k, &(i, c)) in t.iter().enumerate() {
        if qi < q.len() && c == q[qi] {
            let e = t.get(k + 1).map(|x| x.0).unwrap_or(text.len());
            match out.last_mut() {
                Some(last) if last.1 == i => last.1 = e,
                _ => out.push((i, e)),
            }
            qi += 1;
        }
    }
    out
}

/// A loaded (or loading) folder.
pub struct Folder {
    pub locked: AHashSet<Arc<str>>,
    pub git: crate::git::Annotations,
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    index: AHashMap<Arc<str>, usize>,
    /// Visible entries in display order (indices into `entries`).
    pub order: Vec<u32>,
    pub loading: bool,
    pub error: Option<FsError>,
    pub gone: bool,
    pub handle: Option<DirHandle>,
    pub generation: u64,
    /// Bumped whenever `order` changes (views cache layouts against it).
    pub revision: u64,
    dirty: bool,
    /// Virtual folders (search results) key entries by path and show these labels instead.
    pub labels: AHashMap<Arc<str>, Arc<str>>,
    /// Keep the order entries were added in (search results sorted by relevance).
    pub keep_order: bool,
    /// Group By (View ▸ Use Groups): `order` is arranged group by group, `groups` names them.
    pub group_by: Option<SortKey>,
    pub groups: Vec<Group>,
    /// Filter as you type (View ▸ Filter Items): only names matching this query (fuzzy
    /// subsequence, see [`fuzzy_match`]) are in `order`. Empty = no filter.
    filter: String,
    /// Keep sorted source indices only while filtering, avoiding a full sort per keystroke.
    filter_source: Option<Vec<u32>>,
    filter_changed: bool,
    /// Number of visible items before the filter (the "340" of "12 of 340 items").
    pub unfiltered: usize,
    /// Calculated folder sizes (View Options ▸ "Calculate all sizes"), by entry name.
    pub dir_sizes: AHashMap<Arc<str>, DirSize>,
    /// A folder size arrived since the last sort (sorting by size re-sorts).
    pub sizes_changed: bool,
}

/// A calculated folder size in list view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DirSize {
    /// Measured; `at` is when it arrived (the list cross-fades it in), None from the cache.
    Bytes { bytes: u64, at: Option<std::time::Instant> },
    /// Not measured (network or MTP volume, unreadable): shown as "--".
    None,
}

/// A run of `order` shown under one heading.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub title: String,
    /// First display position and count.
    pub start: usize,
    pub len: usize,
}

/// The group an entry falls in for `key`: (rank, title). Groups are shown by rank, then title.
pub fn group_of(key: SortKey, e: &Entry, label: &str) -> (i64, String) {
    match key {
        SortKey::Name => {
            let c = label.chars().next().map(|c| c.to_uppercase().next().unwrap_or(c)).unwrap_or('#');
            if c.is_alphabetic() {
                (0, c.to_string())
            } else if c.is_ascii_digit() {
                (-1, "0–9".into())
            } else {
                (1, "#".into())
            }
        }
        SortKey::Kind => (if e.is_dir() { -1 } else { 0 }, e.kind_name()),
        SortKey::DateModified => crate::fmt::date_group(e.modified),
        SortKey::DateCreated => e.created.map(crate::fmt::date_group).unwrap_or((i64::MAX, "Unknown".into())),
        SortKey::DateLastOpened => crate::fmt::date_group(e.accessed),
        SortKey::DateAdded => crate::fmt::date_group(e.changed),
        SortKey::Size => {
            let (r, t) = crate::fmt::size_group(e);
            (r, t.to_string())
        }
        SortKey::Tags => match (0..7).find(|i| e.tag_colors & (1 << i) != 0) {
            Some(i) => (i as i64, fsx::TagColor::ALL[i].name().to_string()),
            None => (100, "No Tags".into()),
        },
    }
}

impl Folder {
    pub fn new(path: PathBuf, generation: u64) -> Folder {
        Folder {
            locked: Default::default(),
            git: Default::default(),
            path,
            entries: Vec::new(),
            index: AHashMap::new(),
            order: Vec::new(),
            loading: true,
            error: None,
            gone: false,
            handle: None,
            generation,
            revision: 0,
            dirty: false,
            labels: AHashMap::new(),
            keep_order: false,
            group_by: None,
            groups: Vec::new(),
            filter: String::new(),
            filter_source: None,
            filter_changed: false,
            unfiltered: 0,
            dir_sizes: AHashMap::new(),
            sizes_changed: false,
        }
    }

    /// Record a folder's calculated size.
    pub fn set_dir_size(&mut self, name: Arc<str>, size: DirSize) {
        if self.dir_sizes.get(&name) != Some(&size) {
            self.dir_sizes.insert(name, size);
            self.sizes_changed = true;
        }
    }


    /// Set the filter query (empty clears it); `order` is recomputed on the next refresh.
    pub fn set_filter(&mut self, query: &str) {
        if self.filter != query {
            self.filter = query.to_string();
            self.filter_changed = true;
        }
    }

    /// The active filter query, if any.
    pub fn filter(&self) -> Option<&str> {
        if self.filter.trim().is_empty() { None } else { Some(&self.filter) }
    }

    /// Name shown for an entry (its file name, or the label of a virtual entry).
    pub fn label<'a>(&'a self, e: &'a Entry) -> &'a str {
        let l = self.labels.get(&e.name).map(|l| &**l).unwrap_or(&e.name);
        // Settings ▸ Advanced ▸ "Show all filename extensions" off: known document types
        // drop their extension (folders, unknown types and dot-files keep the full name).
        if !SHOW_EXTENSIONS.load(std::sync::atomic::Ordering::Relaxed) && !e.is_dir() && e.mime_certain && &*e.mime != fsx::mime::OCTET {
            let n = stem_len(l);
            if n > 0 && n < l.len() {
                return &l[..n];
            }
        }
        l
    }

    /// Replace or extend the contents of a virtual folder. Entries are keyed by full path so
    /// items with the same name in different folders stay distinct.
    pub fn set_virtual(&mut self, entries: Vec<Entry>, replace: bool) {
        if replace {
            self.entries.clear();
            self.index.clear();
            self.labels.clear();
        }
        for mut e in entries {
            let key: Arc<str> = Arc::from(e.path.to_string_lossy().as_ref());
            if self.index.contains_key(&key) {
                continue;
            }
            self.labels.insert(key.clone(), e.name.clone());
            e.name = key;
            self.upsert(e);
        }
        self.dirty = true;
    }

    pub fn entry(&self, i: u32) -> &Entry {
        &self.entries[i as usize]
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.index.get(name).copied()
    }

    fn upsert(&mut self, e: Entry) {
        match self.index.get(&e.name) {
            Some(&i) => self.entries[i] = e,
            None => {
                self.index.insert(e.name.clone(), self.entries.len());
                self.entries.push(e);
            }
        }
    }

    fn remove(&mut self, names: &[Arc<str>]) {
        for n in names {
            self.dir_sizes.remove(n);
        }
        let set: AHashSet<&str> = names.iter().map(|n| &**n).collect();
        self.entries.retain(|e| !set.contains(&*e.name));
        self.index = self.entries.iter().enumerate().map(|(i, e)| (e.name.clone(), i)).collect();
    }

    /// Apply a backend event. Returns true if it belonged to this folder.
    pub fn apply(&mut self, ev: DirEvent) -> bool {
        if matches!(&ev, DirEvent::Upsert { generation, .. } | DirEvent::Remove { generation, .. } if *generation == self.generation) {
            self.git.invalidate();
        }
        match ev {
            DirEvent::Batch { generation, entries } if generation == self.generation => {
                self.entries.reserve(entries.len());
                for e in entries {
                    self.upsert(e);
                }
            }
            DirEvent::Done { generation, error } if generation == self.generation => {
                self.loading = false;
                self.error = error;
            }
            DirEvent::Upsert { generation, entries } | DirEvent::Sniffed { generation, entries } if generation == self.generation => {
                for e in entries {
                    self.upsert(e);
                }
            }
            DirEvent::Remove { generation, names } if generation == self.generation => self.remove(&names),
            DirEvent::Gone { generation } if generation == self.generation => self.gone = true,
            _ => return false,
        }
        self.dirty = true;
        true
    }

    /// Recompute `order` if entries or the sort/filter settings changed.
    pub fn refresh_order(&mut self, sort: SortKey, ascending: bool, show_hidden: bool, folders_first: bool, force: bool) {
        if !self.dirty && !force {
            if !self.filter_changed { return; }
            let order = self.filter_source.take().unwrap_or_else(|| std::mem::take(&mut self.order));
            self.apply_filter(order);
            return;
        }
        self.dirty = false;
        let mut order: Vec<u32> = (0..self.entries.len() as u32).filter(|&i| show_hidden || !self.entries[i as usize].hidden).collect();
        if self.keep_order && sort == SortKey::Name && ascending && !folders_first {
            self.apply_filter(order);
            return;
        }
        let labels = &self.labels;
        let lab = |e: &Entry| -> Arc<str> { labels.get(&e.name).cloned().unwrap_or_else(|| e.name.clone()) };
        let es = &self.entries;
        let sizes = &self.dir_sizes;
        // Folders sort by their calculated size when known, else at the small end.
        let size_of = |e: &Entry| -> i64 {
            if !e.is_dir() {
                return e.size as i64;
            }
            match sizes.get(&e.name) {
                Some(DirSize::Bytes { bytes, .. }) => *bytes as i64,
                _ => -1,
            }
        };
        order.sort_by(|&a, &b| {
            let (x, y) = (&es[a as usize], &es[b as usize]);
            if folders_first && x.is_dir() != y.is_dir() {
                return if x.is_dir() { Ordering::Less } else { Ordering::Greater };
            }
            let o = match sort {
                SortKey::Name | SortKey::Tags => Ordering::Equal,
                SortKey::Kind => x.kind_name().cmp(&y.kind_name()),
                SortKey::DateModified => x.modified.cmp(&y.modified),
                SortKey::DateCreated => x.created.cmp(&y.created),
                SortKey::DateLastOpened => x.accessed.cmp(&y.accessed),
                SortKey::DateAdded => x.changed.cmp(&y.changed),
                SortKey::Size => size_of(x).cmp(&size_of(y)),
            };
            let o = o.then_with(|| natural_cmp(&lab(x), &lab(y)));
            if ascending { o } else { o.reverse() }
        });
        self.apply_filter(order);
    }

    fn apply_filter(&mut self, order: Vec<u32>) {
        self.filter_changed = false;
        self.unfiltered = order.len();
        if let Some(query) = self.filter() {
            let needle: Vec<_> = query.chars().filter(|c| !c.is_whitespace()).map(fold).collect();
            self.order = order.iter().copied().filter(|&i| {
                let mut chars = self.label(self.entry(i)).chars().map(fold);
                needle.iter().all(|c| chars.any(|x| x == *c))
            }).collect();
            self.filter_source = Some(order);
        } else {
            self.order = order;
            self.filter_source = None;
        }
        self.apply_groups();
        self.revision += 1;
    }

    /// Arrange `order` by group (keeping the sort inside each group) and fill `groups`.
    fn apply_groups(&mut self) {
        self.groups.clear();
        let Some(key) = self.group_by else { return };
        let es = &self.entries;
        let labels = &self.labels;
        let keys: Vec<(i64, String)> = self.order.iter().map(|&i| {
            let e = &es[i as usize];
            let l = labels.get(&e.name).cloned().unwrap_or_else(|| e.name.clone());
            group_of(key, e, &l)
        }).collect();
        let mut idx: Vec<usize> = (0..self.order.len()).collect();
        idx.sort_by(|&a, &b| keys[a].0.cmp(&keys[b].0).then_with(|| natural_cmp(&keys[a].1, &keys[b].1)));
        self.order = idx.iter().map(|&i| self.order[i]).collect();
        for (pos, &i) in idx.iter().enumerate() {
            match self.groups.last_mut() {
                Some(g) if g.title == keys[i].1 => g.len += 1,
                _ => self.groups.push(Group { title: keys[i].1.clone(), start: pos, len: 1 }),
            }
        }
    }

    /// Display position of an entry name.
    pub fn position(&self, name: &str) -> Option<usize> {
        let i = self.find(name)? as u32;
        self.order.iter().position(|&x| x == i)
    }
}

/// Navigation history of a tab.
#[derive(Clone, Debug, Default)]
pub struct History {
    back: Vec<Place>,
    forward: Vec<Place>,
}

impl History {
    pub fn push(&mut self, from: Place) {
        if self.back.last() != Some(&from) {
            self.back.push(from);
        }
        self.forward.clear();
        if self.back.len() > 256 {
            self.back.remove(0);
        }
    }
    pub fn can_back(&self) -> bool {
        !self.back.is_empty()
    }
    pub fn can_forward(&self) -> bool {
        !self.forward.is_empty()
    }
    pub fn back(&mut self, current: Place) -> Option<Place> {
        let p = self.back.pop()?;
        self.forward.push(current);
        Some(p)
    }
    pub fn forward(&mut self, current: Place) -> Option<Place> {
        let p = self.forward.pop()?;
        self.back.push(current);
        Some(p)
    }
}

/// Selection keyed by entry name (stable across re-sorting and live updates).
#[derive(Clone, Debug, Default)]
pub struct Selection {
    pub items: AHashSet<Arc<str>>,
    /// Anchor for shift-extension and the "current" item for keyboard navigation.
    pub anchor: Option<Arc<str>>,
    pub cursor: Option<Arc<str>>,
}

impl Selection {
    pub fn clear(&mut self) {
        self.items.clear();
        self.anchor = None;
        self.cursor = None;
    }
    pub fn contains(&self, name: &str) -> bool {
        self.items.contains(name)
    }
    pub fn set_single(&mut self, name: Arc<str>) {
        self.items.clear();
        self.items.insert(name.clone());
        self.anchor = Some(name.clone());
        self.cursor = Some(name);
    }
    pub fn toggle(&mut self, name: Arc<str>) {
        if !self.items.remove(&name) {
            self.items.insert(name.clone());
        }
        self.anchor = Some(name.clone());
        self.cursor = Some(name);
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// Drop names that no longer exist in the folder.
    pub fn retain_existing(&mut self, f: &Folder) {
        self.items.retain(|n| f.find(n).is_some());
        if self.anchor.as_ref().is_some_and(|a| f.find(a).is_none()) {
            self.anchor = None;
        }
        if self.cursor.as_ref().is_some_and(|a| f.find(a).is_none()) {
            self.cursor = None;
        }
    }
    /// Select the display range between the anchor and `to`.
    pub fn extend_to(&mut self, f: &Folder, to: Arc<str>, additive: bool) {
        let Some(anchor) = self.anchor.clone() else {
            self.set_single(to);
            return;
        };
        let (Some(a), Some(b)) = (f.position(&anchor), f.position(&to)) else {
            self.set_single(to);
            return;
        };
        if !additive {
            self.items.clear();
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        for &i in &f.order[lo..=hi] {
            self.items.insert(f.entry(i).name.clone());
        }
        self.cursor = Some(to);
    }
}

/// Human readable file size, macOS style (decimal units: "1.2 MB", "834 bytes").
pub fn format_size(n: u64) -> String {
    // Matches NSByteCountFormatter (file style): whole KB, one decimal from MB up, ".0" dropped.
    if n < 1000 {
        return if n == 1 { "1 byte".into() } else { format!("{n} bytes") };
    }
    let kb = n as f64 / 1000.0;
    if kb.round() < 1000.0 {
        return format!("{} KB", kb.round() as u64);
    }
    let units = ["MB", "GB", "TB", "PB", "EB"];
    let mut v = kb / 1000.0;
    let mut u = 0;
    while (v * 10.0).round() / 10.0 >= 1000.0 && u < units.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    let s = format!("{:.1}", v);
    let s = s.strip_suffix(".0").unwrap_or(&s);
    format!("{s} {}", units[u])
}

/// Display name of a path ("Macintosh HD" style names for roots are handled by the caller).
pub fn display_name(p: &Path) -> String {
    if let Some(home) = home_dir()
        && p == home
    {
        return p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Home".into());
    }
    if p == Path::new("/") {
        return root_volume_name();
    }
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// Name shown for the root filesystem (the machine's hostname-independent volume name).
pub fn root_volume_name() -> String {
    std::env::var("MACSUITE_ROOT_NAME").unwrap_or_else(|_| "System".into())
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Byte length of the part of a file name before its extension ("report.tar.gz" → "report.tar",
/// ".bashrc" has no extension). Finder selects this part when renaming.
static SHOW_EXTENSIONS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Settings ▸ Advanced ▸ "Show all filename extensions".
pub fn set_show_extensions(on: bool) {
    SHOW_EXTENSIONS.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn stem_len(name: &str) -> usize {
    match name.rfind('.') {
        Some(0) | None => name.len(),
        Some(i) if i + 1 == name.len() => name.len(),
        Some(i) => i,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sorting() {
        let mut v = vec!["file10", "File2", "file1", "apple", "Äpfel", "file02"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["Äpfel", "apple", "file1", "File2", "file02", "file10"]);
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 bytes");
        assert_eq!(format_size(1), "1 byte");
        assert_eq!(format_size(999), "999 bytes");
        assert_eq!(format_size(1234), "1 KB");
        assert_eq!(format_size(12_345), "12 KB");
        assert_eq!(format_size(999_600), "1 MB");
        assert_eq!(format_size(12_345_678), "12.3 MB");
        assert_eq!(format_size(5_000_000), "5 MB");
        assert_eq!(format_size(1_500_000_000), "1.5 GB");
    }

    #[test]
    fn fuzzy_filter() {
        // Substring: one contiguous run, case- and accent-insensitive.
        assert_eq!(fuzzy_match("Report.pdf", "port"), Some(vec![(2, 6)]));
        assert_eq!(fuzzy_match("Résumé", "resume"), Some(vec![(0, 8)]));
        // Subsequence: earliest characters, adjacent ones merged.
        assert_eq!(fuzzy_match("my_document.txt", "mdt"), Some(vec![(0, 1), (3, 4), (10, 11)]));
        assert_eq!(fuzzy_match("abc", "abd"), None);
        // Spaces in the query are ignored when matching a subsequence.
        assert!(fuzzy_match("MyDocuments", "my doc").is_some());
        assert_eq!(fuzzy_match("anything", "  "), Some(vec![]));
        // Highlighting a truncated label keeps the part that matched.
        assert_eq!(match_ranges("Desk…ler", "desktop"), vec![(0, 4)]);
    }

    #[test]
    fn folder_filter_narrows_order() {
        let dir = std::env::temp_dir().join(format!("finder-filter-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names = ["alpha.txt", "beta.txt", "gamma.png", "delta.txt"];
        for n in names {
            std::fs::write(dir.join(n), b"x").unwrap();
        }
        let entries: Vec<Entry> = names.iter().map(|n| Entry::from_path(&dir.join(n)).unwrap()).collect();
        std::fs::remove_dir_all(&dir).ok();
        let mut f = Folder::new(dir.clone(), 1);
        f.apply(DirEvent::Batch { generation: 1, entries });
        f.refresh_order(SortKey::Name, true, true, false, false);
        assert_eq!(f.order.len(), 4);
        f.set_filter("ta");
        f.refresh_order(SortKey::Name, true, true, false, false);
        let shown: Vec<&str> = f.order.iter().map(|&i| &*f.entry(i).name).collect();
        assert_eq!(shown, vec!["beta.txt", "delta.txt"]);
        assert_eq!(f.unfiltered, 4);
        f.set_filter("");
        f.refresh_order(SortKey::Name, true, true, false, false);
        assert_eq!(f.order.len(), 4);
    }

    #[test]
    fn size_sort_uses_calculated_folder_sizes() {
        let dir = std::env::temp_dir().join(format!("finder-dirsize-test-{}", std::process::id()));
        for d in ["big", "small", "unknown"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        std::fs::write(dir.join("file.bin"), vec![0u8; 500]).unwrap();
        let entries: Vec<Entry> = ["big", "small", "unknown", "file.bin"].iter().map(|n| Entry::from_path(&dir.join(n)).unwrap()).collect();
        std::fs::remove_dir_all(&dir).ok();
        let mut f = Folder::new(dir.clone(), 1);
        f.apply(DirEvent::Batch { generation: 1, entries });
        f.set_dir_size("big".into(), DirSize::Bytes { bytes: 10_000, at: None });
        f.set_dir_size("small".into(), DirSize::Bytes { bytes: 100, at: None });
        assert!(f.sizes_changed);
        f.refresh_order(SortKey::Size, false, true, false, true);
        let shown: Vec<&str> = f.order.iter().map(|&i| &*f.entry(i).name).collect();
        // Largest first; a folder without a size stays at the small end.
        assert_eq!(shown, vec!["big", "file.bin", "small", "unknown"]);
        // A removed folder forgets its size.
        f.remove(&["big".into()]);
        assert!(!f.dir_sizes.contains_key("big"));
    }
}
