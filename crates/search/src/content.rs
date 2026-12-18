//! Trigram content index for instant full-text search on indexed roots.
//!
//! Every eligible file (text, code and — optionally — extracted document text) contributes the
//! set of case-folded byte trigrams it contains. Posting lists are delta + varint encoded and
//! append-only (document ids only grow), so incremental updates are cheap: a changed file gets a
//! new document id and its old one becomes a tombstone; the index is rebuilt when tombstones
//! dominate. A query intersects the posting lists of its literal's trigrams to get a small
//! candidate set, which the grep engine then verifies with the real matcher, so results are always
//! exact. Files the index does not cover (too large, changed since the last sync, over budget)
//! are simply scanned directly.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::RwLock;

use crate::config::{Config, ContentIndexConfig};
use crate::extract::{self, DocFormat, TextCache};
use crate::index::engine::{IndexState, Shared};
use crate::index::{Node, flags};
use crate::kind::Kind;

/// Progress of the content index.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ContentStatus {
    pub enabled: bool,
    /// At least one full sync finished; queries can use the index.
    pub ready: bool,
    pub building: bool,
    /// Files covered.
    pub files: usize,
    /// Bytes of text read into the index.
    pub bytes_indexed: u64,
    pub memory_bytes: usize,
    /// A size budget was reached; some files are not covered (they are scanned directly).
    pub budget_reached: bool,
}

#[derive(Clone, Copy, Debug)]
struct Doc {
    node: u32,
    name_off: u32,
    mtime: i64,
    size: u64,
    alive: bool,
}

#[derive(Clone, Debug, Default)]
struct Posting {
    last: u32,
    data: Vec<u8>,
}

/// The trigram index proper.
#[derive(Default)]
pub struct TrigramIndex {
    epoch: u32,
    docs: Vec<Doc>,
    by_node: HashMap<u32, u32>,
    postings: HashMap<u32, Posting>,
    dead: usize,
    bytes_indexed: u64,
    posting_bytes: usize,
    budget_reached: bool,
}

#[inline]
fn fold(b: u8) -> u8 {
    b.to_ascii_lowercase()
}

#[inline]
fn tri(a: u8, b: u8, c: u8) -> u32 {
    ((fold(a) as u32) << 16) | ((fold(b) as u32) << 8) | fold(c) as u32
}

fn push_varint(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn decode_postings(data: &[u8], out: &mut Vec<u32>) {
    let mut cur: u32 = 0;
    let mut first = true;
    let mut v: u32 = 0;
    let mut shift = 0;
    for &b in data {
        v |= ((b & 0x7f) as u32) << shift;
        if b & 0x80 != 0 {
            shift += 7;
            continue;
        }
        cur = if first { v } else { cur + v + 1 };
        first = false;
        out.push(cur);
        v = 0;
        shift = 0;
    }
}

/// Sorted, deduplicated trigrams of `text`, into `out`.
pub(crate) fn trigrams_of(text: &[u8], out: &mut Vec<u32>) {
    out.clear();
    if text.len() < 3 {
        return;
    }
    out.reserve(text.len().min(1 << 20));
    for w in text.windows(3) {
        out.push(tri(w[0], w[1], w[2]));
    }
    out.sort_unstable();
    out.dedup();
}

impl TrigramIndex {
    pub fn new(epoch: u32) -> TrigramIndex {
        TrigramIndex {
            epoch,
            ..Default::default()
        }
    }

    pub fn files(&self) -> usize {
        self.docs.len() - self.dead
    }

    pub fn memory_bytes(&self) -> usize {
        self.posting_bytes
            + self.postings.len() * 48
            + self.docs.capacity() * std::mem::size_of::<Doc>()
            + self.by_node.len() * 16
    }

    fn add(&mut self, d: Doc, trigrams: &[u32], text_len: usize) {
        let id = self.docs.len() as u32;
        if let Some(old) = self.by_node.insert(d.node, id) {
            if self.docs[old as usize].alive {
                self.docs[old as usize].alive = false;
                self.dead += 1;
            }
        }
        self.docs.push(d);
        for &t in trigrams {
            let p = self.postings.entry(t).or_default();
            let before = p.data.len();
            if p.data.is_empty() {
                push_varint(&mut p.data, id);
            } else {
                push_varint(&mut p.data, id - p.last - 1);
            }
            p.last = id;
            self.posting_bytes += p.data.len() - before;
        }
        self.bytes_indexed += text_len as u64;
    }

    fn kill_node(&mut self, node: u32) {
        if let Some(id) = self.by_node.remove(&node) {
            let d = &mut self.docs[id as usize];
            if d.alive {
                d.alive = false;
                self.dead += 1;
            }
        }
    }

    /// Whether the index holds the current version of a file.
    pub(crate) fn is_fresh(&self, node: u32, n: &Node) -> bool {
        match self.by_node.get(&node) {
            Some(&id) => {
                let d = &self.docs[id as usize];
                d.alive && d.name_off == n.name_off && d.mtime == n.mtime && d.size == n.size
            }
            None => false,
        }
    }

    /// Nodes whose text contains every literal (case-insensitively, by trigram). `None` when no
    /// literal yields a usable trigram (the caller must scan).
    pub fn candidates(&self, literals: &[String]) -> Option<HashSet<u32>> {
        let mut grams: Vec<u32> = Vec::new();
        for lit in literals {
            // Only fully ASCII windows: non-ASCII case folding is not byte-wise.
            for run in lit.as_bytes().split(|b| !b.is_ascii()) {
                if run.len() >= 3 {
                    for w in run.windows(3) {
                        grams.push(tri(w[0], w[1], w[2]));
                    }
                }
            }
        }
        grams.sort_unstable();
        grams.dedup();
        if grams.is_empty() {
            return None;
        }
        let mut lists: Vec<&Posting> = Vec::with_capacity(grams.len());
        for g in &grams {
            match self.postings.get(g) {
                Some(p) => lists.push(p),
                None => return Some(HashSet::new()),
            }
        }
        lists.sort_by_key(|p| p.data.len());
        let mut acc = Vec::new();
        decode_postings(&lists[0].data, &mut acc);
        let mut tmp = Vec::new();
        for p in &lists[1..] {
            if acc.is_empty() {
                break;
            }
            tmp.clear();
            decode_postings(&p.data, &mut tmp);
            let mut j = 0;
            acc.retain(|&d| {
                while j < tmp.len() && tmp[j] < d {
                    j += 1;
                }
                j < tmp.len() && tmp[j] == d
            });
        }
        Some(
            acc.into_iter()
                .filter_map(|d| self.docs.get(d as usize))
                .filter(|d| d.alive)
                .map(|d| d.node)
                .collect(),
        )
    }

    const MAGIC: &'static [u8; 8] = b"MSFCIX\0\x01";

    /// Serialises to `path` atomically.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut body = Vec::with_capacity(
            self.posting_bytes + self.docs.len() * 25 + self.postings.len() * 12,
        );
        for d in &self.docs {
            body.extend_from_slice(&d.node.to_le_bytes());
            body.extend_from_slice(&d.name_off.to_le_bytes());
            body.extend_from_slice(&d.mtime.to_le_bytes());
            body.extend_from_slice(&d.size.to_le_bytes());
            body.push(d.alive as u8);
        }
        for (t, p) in &self.postings {
            body.extend_from_slice(&t.to_le_bytes());
            body.extend_from_slice(&p.last.to_le_bytes());
            body.extend_from_slice(&(p.data.len() as u32).to_le_bytes());
            body.extend_from_slice(&p.data);
        }
        let mut out = Vec::with_capacity(body.len() + 48);
        out.extend_from_slice(Self::MAGIC);
        out.extend_from_slice(&self.epoch.to_le_bytes());
        out.extend_from_slice(&(self.budget_reached as u32).to_le_bytes());
        out.extend_from_slice(&(self.docs.len() as u64).to_le_bytes());
        out.extend_from_slice(&(self.postings.len() as u64).to_le_bytes());
        out.extend_from_slice(&self.bytes_indexed.to_le_bytes());
        out.extend_from_slice(&xxhash_rust::xxh3::xxh3_64(&body).to_le_bytes());
        out.write_all(&body)?;
        crate::paths::write_atomic(path, &out)
    }

    /// Loads an index saved for `epoch`.
    pub fn load(path: &Path, epoch: u32) -> Option<TrigramIndex> {
        let mut f = std::fs::File::open(path).ok()?;
        let mut b = Vec::new();
        f.read_to_end(&mut b).ok()?;
        if b.len() < 48 || &b[0..8] != Self::MAGIC {
            return None;
        }
        let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
        let u64_at = |i: usize| u64::from_le_bytes(b[i..i + 8].try_into().unwrap());
        if u32_at(8) != epoch {
            return None;
        }
        let budget_reached = u32_at(12) != 0;
        let ndocs = u64_at(16) as usize;
        let nposts = u64_at(24) as usize;
        let bytes_indexed = u64_at(32);
        let sum = u64_at(40);
        let body = &b[48..];
        if xxhash_rust::xxh3::xxh3_64(body) != sum || body.len() < ndocs.checked_mul(25)? {
            return None;
        }
        let mut ix = TrigramIndex::new(epoch);
        ix.budget_reached = budget_reached;
        ix.bytes_indexed = bytes_indexed;
        let mut i = 0;
        for _ in 0..ndocs {
            let r = &body[i..i + 25];
            let d = Doc {
                node: u32::from_le_bytes(r[0..4].try_into().unwrap()),
                name_off: u32::from_le_bytes(r[4..8].try_into().unwrap()),
                mtime: i64::from_le_bytes(r[8..16].try_into().unwrap()),
                size: u64::from_le_bytes(r[16..24].try_into().unwrap()),
                alive: r[24] != 0,
            };
            if d.alive {
                ix.by_node.insert(d.node, ix.docs.len() as u32);
            } else {
                ix.dead += 1;
            }
            ix.docs.push(d);
            i += 25;
        }
        for _ in 0..nposts {
            if body.len() < i + 12 {
                return None;
            }
            let t = u32::from_le_bytes(body[i..i + 4].try_into().unwrap());
            let last = u32::from_le_bytes(body[i + 4..i + 8].try_into().unwrap());
            let len = u32::from_le_bytes(body[i + 8..i + 12].try_into().unwrap()) as usize;
            i += 12;
            let data = body.get(i..i + len)?.to_vec();
            i += len;
            if last as usize >= ix.docs.len() {
                return None;
            }
            ix.posting_bytes += data.len();
            ix.postings.insert(t, Posting { last, data });
        }
        Some(ix)
    }
}

/// Whether files of this kind can contain searchable text.
pub(crate) fn may_have_text(kind: Kind, name: &[u8], documents: bool) -> bool {
    match kind {
        Kind::Image => name.len() > 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".svg"),
        Kind::Music
        | Kind::Movie
        | Kind::Archive
        | Kind::Font
        | Kind::DiskImage
        | Kind::Executable => false,
        Kind::Pdf | Kind::Document | Kind::Presentation | Kind::Spreadsheet => {
            documents && extract::doc_format(name).is_some()
        }
        _ => true,
    }
}

/// Reads the searchable text of a file: extracted document text, or decoded file contents.
/// `None` for binary or unreadable files.
pub(crate) fn file_text(
    path: &Path,
    name: &[u8],
    mtime: i64,
    size: u64,
    max: u64,
    cache: &TextCache,
    documents: bool,
) -> Option<Arc<str>> {
    if let Some(fmt) = extract::doc_format(name) {
        if !documents || (fmt == DocFormat::Pdf && !extract::has_pdftotext()) {
            return None;
        }
        return cache.get(path, mtime, size, fmt);
    }
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(size.min(max) as usize);
    f.take(max).read_to_end(&mut buf).ok()?;
    extract::decode_text(&buf).map(|c| Arc::from(c.as_ref()))
}

/// Shared content-index state.
pub(crate) struct ContentShared {
    cfg: ContentIndexConfig,
    dirty: AtomicBool,
    building: AtomicBool,
    ready: AtomicBool,
    pub index: RwLock<TrigramIndex>,
    pub text_cache: TextCache,
}

impl ContentShared {
    pub(crate) fn new(cfg: &Config) -> ContentShared {
        let disk = if cfg.index.persist {
            Some(cfg.storage.text_cache_dir())
        } else {
            None
        };
        ContentShared {
            cfg: cfg.content_index.clone(),
            dirty: AtomicBool::new(true),
            building: AtomicBool::new(false),
            ready: AtomicBool::new(false),
            index: RwLock::new(TrigramIndex::default()),
            text_cache: TextCache::new(cfg.grep.text_cache_bytes, disk),
        }
    }

    pub(crate) fn mark_dirty(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_ready(&self) -> bool {
        self.cfg.enabled && self.ready.load(Ordering::Relaxed)
    }

    pub(crate) fn status(&self) -> ContentStatus {
        let ix = self.index.read();
        ContentStatus {
            enabled: self.cfg.enabled,
            ready: self.ready.load(Ordering::Relaxed),
            building: self.building.load(Ordering::Relaxed),
            files: ix.files(),
            bytes_indexed: ix.bytes_indexed,
            memory_bytes: ix.memory_bytes(),
            budget_reached: ix.budget_reached,
        }
    }
}

struct Todo {
    node: u32,
    name_off: u32,
    mtime: i64,
    size: u64,
    path: std::path::PathBuf,
    name: Vec<u8>,
}

/// Background builder loop (runs on its own low-priority thread).
pub(crate) fn run_builder(shared: Arc<Shared>) {
    let c = &shared.content;
    if !c.cfg.enabled {
        return;
    }
    if shared.cfg.resources.low_priority {
        crate::sys::lower_thread_priority();
    }
    let path = shared.cfg.storage.content_index_path();
    let mut loaded = false;
    let mut trigrams = Vec::new();
    while !shared.stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(500));
        if *shared.state.lock() != IndexState::Ready || shared.paused.load(Ordering::Relaxed) {
            continue;
        }
        let epoch = shared.index.read().epoch();
        if !loaded {
            loaded = true;
            if shared.cfg.index.persist {
                if let Some(ix) = TrigramIndex::load(&path, epoch) {
                    *c.index.write() = ix;
                    c.ready.store(true, Ordering::Relaxed);
                }
                c.text_cache.prune_disk(256 << 20);
            }
        }
        if c.index.read().epoch != epoch {
            *c.index.write() = TrigramIndex::new(epoch);
            c.ready.store(false, Ordering::Relaxed);
        }
        if !c.dirty.swap(false, Ordering::Relaxed) {
            continue;
        }
        c.building.store(true, Ordering::Relaxed);
        (shared.waker)();
        let changed = sync(&shared, &mut trigrams);
        c.building.store(false, Ordering::Relaxed);
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        if changed.is_some() {
            c.ready.store(true, Ordering::Relaxed);
        }
        if changed == Some(true) && shared.cfg.index.persist {
            if let Err(e) = c.index.read().save(&path) {
                log::warn!("search: could not save the content index: {e}");
            }
        }
        (shared.waker)();
    }
}

/// One synchronisation pass. Returns `Some(changed)` when it completed, `None` if interrupted.
fn sync(shared: &Shared, trigrams: &mut Vec<u32>) -> Option<bool> {
    let c = &shared.content;
    let cfg = &c.cfg;
    let mut todo = Vec::new();
    let mut live: HashSet<u32> = HashSet::new();
    {
        let ix = shared.index.read();
        let cix = c.index.read();
        let skip = flags::DIR
            | flags::SYMLINK
            | flags::SPECIAL
            | flags::PRIVATE
            | flags::IN_HIDDEN
            | flags::DELETED
            | flags::ROOT;
        for (i, n) in ix.nodes().iter().enumerate() {
            if n.flags & skip != 0 || n.flags & flags::READ == 0 || n.size == 0 {
                continue;
            }
            let name = ix.name_of(n);
            let is_doc = extract::doc_format(name).is_some();
            let limit = if is_doc {
                cfg.max_file_size.saturating_mul(16)
            } else {
                cfg.max_file_size
            };
            if n.size > limit || !may_have_text(Kind::from_u8(n.kind), name, cfg.documents) {
                continue;
            }
            let id = i as u32;
            live.insert(id);
            if !cix.is_fresh(id, n) {
                todo.push(Todo {
                    node: id,
                    name_off: n.name_off,
                    mtime: n.mtime,
                    size: n.size,
                    path: ix.path(id),
                    name: name.to_vec(),
                });
            }
        }
    }
    let mut changed = false;
    {
        let mut cix = c.index.write();
        let stale: Vec<u32> = cix
            .by_node
            .keys()
            .copied()
            .filter(|n| !live.contains(n))
            .collect();
        changed |= !stale.is_empty();
        for n in stale {
            cix.kill_node(n);
        }
        // Rebuild from scratch when tombstones dominate.
        if cix.dead > 1000 && cix.dead * 3 > cix.docs.len() {
            let epoch = cix.epoch;
            *cix = TrigramIndex::new(epoch);
            drop(cix);
            c.mark_dirty();
            return Some(true);
        }
        if cix.budget_reached {
            todo.clear();
        }
    }
    let throttle = Duration::from_micros(shared.cfg.resources.throttle_us);
    for chunk in todo.chunks(32) {
        let mut batch = Vec::with_capacity(chunk.len());
        for t in chunk {
            if !shared.wait_unpaused() {
                return None;
            }
            let text = file_text(
                &t.path,
                &t.name,
                t.mtime,
                t.size,
                cfg.max_file_size.saturating_mul(16),
                &c.text_cache,
                cfg.documents,
            );
            let len = text.as_ref().map(|s| s.len()).unwrap_or(0);
            match &text {
                Some(s) => trigrams_of(s.as_bytes(), trigrams),
                None => trigrams.clear(),
            }
            batch.push((
                Doc {
                    node: t.node,
                    name_off: t.name_off,
                    mtime: t.mtime,
                    size: t.size,
                    alive: true,
                },
                trigrams.clone(),
                len,
            ));
            if !throttle.is_zero() {
                std::thread::sleep(throttle);
            }
        }
        let mut cix = c.index.write();
        for (d, g, len) in batch {
            if cix.bytes_indexed + len as u64 > cfg.max_total_bytes
                || cix.memory_bytes() as u64 > cfg.max_memory_bytes
            {
                cix.budget_reached = true;
                break;
            }
            cix.add(d, &g, len);
            changed = true;
        }
        if cix.budget_reached {
            break;
        }
    }
    Some(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(node: u32) -> Doc {
        Doc {
            node,
            name_off: node,
            mtime: 1,
            size: 1,
            alive: true,
        }
    }

    fn add(ix: &mut TrigramIndex, node: u32, text: &str) {
        let mut t = Vec::new();
        trigrams_of(text.as_bytes(), &mut t);
        ix.add(doc(node), &t, text.len());
    }

    #[test]
    fn candidates_and_updates() {
        let mut ix = TrigramIndex::new(7);
        add(&mut ix, 10, "The quick brown fox");
        add(&mut ix, 11, "jumps over the lazy dog");
        add(&mut ix, 12, "QUICK thinking");
        let c = ix.candidates(&["quick".into()]).unwrap();
        assert_eq!(c, [10, 12].into_iter().collect());
        assert!(ix.candidates(&["zebra".into()]).unwrap().is_empty());
        assert!(ix.candidates(&["ab".into()]).is_none());
        assert_eq!(
            ix.candidates(&["lazy".into(), "dog".into()]).unwrap(),
            [11].into_iter().collect()
        );
        // Re-adding a node replaces its document.
        add(&mut ix, 12, "slow thinking");
        assert_eq!(
            ix.candidates(&["quick".into()]).unwrap(),
            [10].into_iter().collect()
        );
        assert_eq!(ix.files(), 3);
        // Persistence.
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("cix");
        ix.save(&p).unwrap();
        assert!(TrigramIndex::load(&p, 8).is_none());
        let back = TrigramIndex::load(&p, 7).unwrap();
        assert_eq!(
            back.candidates(&["thinking".into()]).unwrap(),
            [12].into_iter().collect()
        );
        assert_eq!(back.files(), 3);
    }

    #[test]
    fn varint_round_trip() {
        let mut p = Posting::default();
        let ids = [0u32, 1, 2, 200, 70000, 70001, 5_000_000];
        for (k, &id) in ids.iter().enumerate() {
            if k == 0 {
                push_varint(&mut p.data, id);
            } else {
                push_varint(&mut p.data, id - p.last - 1);
            }
            p.last = id;
        }
        let mut out = Vec::new();
        decode_postings(&p.data, &mut out);
        assert_eq!(out, ids);
    }
}
