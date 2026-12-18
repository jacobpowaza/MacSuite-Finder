//! The in-memory file-name index.
//!
//! Layout (≈ 60 bytes per file in practice):
//!
//! * `nodes`: one 40-byte [`Node`] per entry: parent id, name offset/lengths, flags, kind, depth,
//!   size, mtime and birth time. Paths are never stored; they are rebuilt by walking parents.
//! * `names`: a byte arena holding each name once (identical names are interned during crawls)
//!   followed, only when it differs, by its lowercase form.
//! * `dirs`: per-directory side table (children ids, device, ignore rules). For directories the
//!   node's `size` field holds the index into this table, since folder sizes are not shown.
//!
//! Deleted nodes become tombstones whose slots are reused, so ids stay stable for the lifetime of
//! the process and no remapping is ever needed; the name arena is compacted in place when garbage
//! dominates.

pub(crate) mod engine;
pub(crate) mod snapshot;

use std::collections::HashMap;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::exclude::{IgnoreStack, Rules};
use crate::kind::{self, Kind};
use crate::sys::{Creds, FileType, RawEntry, os};

pub const NONE: u32 = u32::MAX;

/// Node flag bits.
pub mod flags {
    pub const DIR: u16 = 1 << 0;
    pub const SYMLINK: u16 = 1 << 1;
    /// The name starts with a dot.
    pub const HIDDEN: u16 = 1 << 2;
    /// The entry or one of its ancestors (below the root) is hidden.
    pub const IN_HIDDEN: u16 = 1 << 3;
    pub const EXEC: u16 = 1 << 4;
    pub const WRITE: u16 = 1 << 5;
    pub const READ: u16 = 1 << 6;
    /// The lowercase name is stored separately, right after the original.
    pub const LOWER_SEP: u16 = 1 << 7;
    pub const DELETED: u16 = 1 << 8;
    pub const ROOT: u16 = 1 << 9;
    /// A mount point that was not descended.
    pub const MOUNT: u16 = 1 << 10;
    /// Inside a private location (never read for content).
    pub const PRIVATE: u16 = 1 << 11;
    /// FIFO, socket or device.
    pub const SPECIAL: u16 = 1 << 12;
    /// Present in the open history (frecency boost lookup needed).
    pub const FRECENT: u16 = 1 << 13;
    /// Directory has an inotify watch.
    pub const WATCHED: u16 = 1 << 14;
    /// Directory could not be listed (permissions).
    pub const UNREADABLE: u16 = 1 << 15;
}

/// One indexed entry. 40 bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct Node {
    pub parent: u32,
    pub name_off: u32,
    pub name_len: u16,
    pub lower_len: u16,
    pub flags: u16,
    pub kind: u8,
    pub depth: u8,
    /// File size; for directories, the index into the directory table.
    pub size: u64,
    /// Modification time in nanoseconds since the Unix epoch.
    pub mtime: i64,
    /// Birth (or change) time in seconds since the Unix epoch.
    pub btime: i64,
}

impl Node {
    /// Modification time in seconds.
    #[inline]
    pub fn mtime_secs(&self) -> i64 {
        self.mtime.div_euclid(1_000_000_000)
    }
    #[inline]
    pub fn is_dir(&self) -> bool {
        self.flags & flags::DIR != 0
    }
    #[inline]
    pub fn is_live(&self) -> bool {
        self.flags & flags::DELETED == 0
    }
    #[inline]
    pub fn has(&self, f: u16) -> bool {
        self.flags & f != 0
    }
    /// Size shown to users (0 for folders).
    #[inline]
    pub fn file_size(&self) -> u64 {
        if self.is_dir() { 0 } else { self.size }
    }
}

/// Per-directory data.
#[derive(Clone, Debug, Default)]
pub struct DirInfo {
    pub node: u32,
    /// Unique number of this directory incarnation; jobs carry it to detect stale listings.
    pub serial: u32,
    pub dev: u64,
    pub children: Vec<u32>,
    pub ignore: Option<Arc<IgnoreStack>>,
    /// Whether `ignore` has been computed (it is not persisted).
    pub ignore_ready: bool,
}

/// An indexed root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootInfo {
    pub node: u32,
    pub path: PathBuf,
}

/// Context for turning raw entries into nodes.
pub struct BuildCtx<'a> {
    pub rules: &'a Rules,
    pub creds: &'a Creds,
}

/// The file-name index.
#[derive(Default)]
pub struct Index {
    pub(crate) nodes: Vec<Node>,
    pub(crate) names: Vec<u8>,
    pub(crate) dirs: Vec<DirInfo>,
    pub(crate) roots: Vec<RootInfo>,
    free_nodes: Vec<u32>,
    free_dirs: Vec<u32>,
    live: usize,
    live_dirs: usize,
    garbage: usize,
    next_serial: u32,
    /// Bumped on every mutation.
    pub(crate) generation: u64,
    /// Identifies this set of node ids (persisted with the snapshot); a fresh crawl gets a new
    /// epoch so caches keyed by node id (the content index) know to start over.
    pub(crate) epoch: u32,
    /// Name interning table used while bulk-inserting (dropped when idle to save memory).
    intern: Option<HashMap<u64, u32>>,
}

fn lowercase(name: &[u8]) -> Option<Vec<u8>> {
    if name.is_ascii() {
        if name.iter().any(|b| b.is_ascii_uppercase()) {
            return Some(name.to_ascii_lowercase());
        }
        return None;
    }
    match std::str::from_utf8(name) {
        Ok(s) => {
            let l = s.to_lowercase();
            if l.as_bytes() == name {
                None
            } else {
                Some(l.into_bytes())
            }
        }
        Err(_) => {
            if name.iter().any(|b| b.is_ascii_uppercase()) {
                Some(name.to_ascii_lowercase())
            } else {
                None
            }
        }
    }
}

impl Index {
    pub fn new() -> Index {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seed = xxhash_rust::xxh3::xxh3_64(
            &[
                nanos.to_le_bytes().as_slice(),
                &std::process::id().to_le_bytes(),
            ]
            .concat(),
        );
        Index {
            next_serial: 1,
            epoch: (seed as u32).max(1),
            ..Default::default()
        }
    }

    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Live entries (excluding roots).
    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    pub fn dir_count(&self) -> usize {
        self.live_dirs
    }

    pub fn roots(&self) -> &[RootInfo] {
        &self.roots
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Approximate heap bytes used.
    pub fn memory_bytes(&self) -> usize {
        let dir_children: usize = self.dirs.iter().map(|d| d.children.capacity() * 4).sum();
        self.nodes.capacity() * std::mem::size_of::<Node>()
            + self.names.capacity()
            + self.dirs.capacity() * std::mem::size_of::<DirInfo>()
            + dir_children
            + (self.free_nodes.capacity() + self.free_dirs.capacity()) * 4
            + self.intern.as_ref().map(|m| m.capacity() * 16).unwrap_or(0)
    }

    #[inline]
    pub fn node(&self, id: u32) -> &Node {
        &self.nodes[id as usize]
    }

    #[inline]
    pub(crate) fn nodes(&self) -> &[Node] {
        &self.nodes
    }

    /// Original name bytes. For roots this is the full root path.
    #[inline]
    pub fn name(&self, id: u32) -> &[u8] {
        let n = &self.nodes[id as usize];
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    #[inline]
    pub(crate) fn name_of(&self, n: &Node) -> &[u8] {
        &self.names[n.name_off as usize..n.name_off as usize + n.name_len as usize]
    }

    /// Lowercase name bytes.
    #[inline]
    pub(crate) fn lower_of(&self, n: &Node) -> &[u8] {
        let off = if n.flags & flags::LOWER_SEP != 0 {
            n.name_off as usize + n.name_len as usize
        } else {
            n.name_off as usize
        };
        &self.names[off..off + n.lower_len as usize]
    }

    pub fn lower(&self, id: u32) -> &[u8] {
        self.lower_of(&self.nodes[id as usize])
    }

    /// Display name: the last path component (roots store their full path).
    pub fn display_name(&self, id: u32) -> &[u8] {
        let n = self.name(id);
        if self.nodes[id as usize].has(flags::ROOT) {
            let p = Path::new(os(n));
            return p.file_name().map(|f| f.as_bytes()).unwrap_or(n);
        }
        n
    }

    /// Children of a directory node.
    pub fn children(&self, id: u32) -> &[u32] {
        let n = &self.nodes[id as usize];
        if !n.is_dir() || !n.is_live() {
            return &[];
        }
        &self.dirs[n.size as usize].children
    }

    pub(crate) fn dir_info(&self, id: u32) -> Option<&DirInfo> {
        let n = self.nodes.get(id as usize)?;
        if !n.is_dir() || !n.is_live() {
            return None;
        }
        self.dirs.get(n.size as usize)
    }

    pub(crate) fn dir_info_mut(&mut self, id: u32) -> Option<&mut DirInfo> {
        let n = *self.nodes.get(id as usize)?;
        if !n.is_dir() || !n.is_live() {
            return None;
        }
        self.dirs.get_mut(n.size as usize)
    }

    /// Appends the absolute path of `id` to `buf` (as raw bytes).
    pub fn path_bytes_into(&self, id: u32, buf: &mut Vec<u8>) {
        let mut chain: [u32; 64] = [0; 64];
        let mut ids: Vec<u32> = Vec::new();
        let mut len = 0;
        let mut cur = id;
        while cur != NONE {
            if len < chain.len() {
                chain[len] = cur;
            } else {
                if ids.is_empty() {
                    ids.extend_from_slice(&chain);
                }
                ids.push(cur);
            }
            len += 1;
            cur = self.nodes[cur as usize].parent;
        }
        let slice: &[u32] = if ids.is_empty() { &chain[..len] } else { &ids };
        for (i, &nid) in slice.iter().rev().enumerate() {
            let name = self.name(nid);
            if i > 0 && buf.last() != Some(&b'/') {
                buf.push(b'/');
            }
            buf.extend_from_slice(name);
        }
    }

    /// Absolute path of `id`.
    pub fn path(&self, id: u32) -> PathBuf {
        let mut b = Vec::with_capacity(96);
        self.path_bytes_into(id, &mut b);
        PathBuf::from(std::ffi::OsString::from_vec(b))
    }

    /// Whether `id` is `ancestor` or lies below it.
    pub fn is_within(&self, mut id: u32, ancestor: u32) -> bool {
        while id != NONE {
            if id == ancestor {
                return true;
            }
            id = self.nodes[id as usize].parent;
        }
        false
    }

    /// Finds the root containing `path` and the remainder components.
    fn root_for<'p>(&self, path: &'p Path) -> Option<(u32, &'p Path)> {
        let mut best: Option<(usize, u32, &Path)> = None;
        for r in &self.roots {
            if let Ok(rest) = path.strip_prefix(&r.path) {
                let l = r.path.as_os_str().len();
                if best.map(|b| l > b.0).unwrap_or(true) {
                    best = Some((l, r.node, rest));
                }
            }
        }
        best.map(|(_, n, rest)| (n, rest))
    }

    /// Child of `dir` named `name`.
    pub fn child_by_name(&self, dir: u32, name: &[u8]) -> Option<u32> {
        self.children(dir)
            .iter()
            .copied()
            .find(|&c| self.name(c) == name)
    }

    /// Node id for an absolute path, if indexed.
    pub fn lookup(&self, path: &Path) -> Option<u32> {
        let (mut cur, rest) = self.root_for(path)?;
        for c in rest.components() {
            use std::path::Component;
            match c {
                Component::Normal(n) => cur = self.child_by_name(cur, n.as_bytes())?,
                Component::CurDir => {}
                _ => return None,
            }
        }
        Some(cur)
    }

    /// Whether `path` is inside one of the roots (indexed or not).
    pub fn covers(&self, path: &Path) -> bool {
        self.root_for(path).is_some()
    }

    // ---------------------------------------------------------------- mutation

    pub(crate) fn begin_bulk(&mut self) {
        if self.intern.is_none() {
            self.intern = Some(HashMap::new());
        }
    }

    pub(crate) fn end_bulk(&mut self) {
        self.intern = None;
    }

    fn push_name(&mut self, name: &[u8]) -> (u32, u16, u16, bool) {
        let name = &name[..name.len().min(u16::MAX as usize)];
        let lower = lowercase(name);
        let key = self
            .intern
            .as_ref()
            .map(|_| xxhash_rust::xxh3::xxh3_64(name));
        if let (Some(k), Some(m)) = (key, &self.intern) {
            if let Some(&off) = m.get(&k) {
                let o = off as usize;
                if self.names.get(o..o + name.len()) == Some(name) {
                    let (ll, sep) = match &lower {
                        Some(l)
                            if self.names.get(o + name.len()..o + name.len() + l.len())
                                == Some(l.as_slice()) =>
                        {
                            (l.len(), true)
                        }
                        Some(_) => return self.append_name(name, lower, key),
                        None => (name.len(), false),
                    };
                    return (off, name.len() as u16, ll as u16, sep);
                }
            }
        }
        self.append_name(name, lower, key)
    }

    fn append_name(
        &mut self,
        name: &[u8],
        lower: Option<Vec<u8>>,
        key: Option<u64>,
    ) -> (u32, u16, u16, bool) {
        let off = self.names.len() as u32;
        self.names.extend_from_slice(name);
        let (ll, sep) = match lower {
            Some(l) => {
                let ll = l.len().min(u16::MAX as usize);
                self.names.extend_from_slice(&l[..ll]);
                (ll, true)
            }
            None => (name.len(), false),
        };
        if let (Some(k), Some(m)) = (key, &mut self.intern) {
            m.entry(k).or_insert(off);
        }
        (off, name.len() as u16, ll as u16, sep)
    }

    fn alloc_node(&mut self, n: Node) -> u32 {
        self.live += 1;
        self.generation += 1;
        if let Some(id) = self.free_nodes.pop() {
            self.nodes[id as usize] = n;
            id
        } else {
            self.nodes.push(n);
            (self.nodes.len() - 1) as u32
        }
    }

    fn alloc_dir(&mut self, node: u32, dev: u64) -> u32 {
        let serial = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        self.live_dirs += 1;
        let info = DirInfo {
            node,
            serial,
            dev,
            children: Vec::new(),
            ignore: None,
            ignore_ready: false,
        };
        if let Some(i) = self.free_dirs.pop() {
            self.dirs[i as usize] = info;
            i
        } else {
            self.dirs.push(info);
            (self.dirs.len() - 1) as u32
        }
    }

    /// Adds a root. Returns its node id (existing if already present).
    pub(crate) fn add_root(&mut self, path: &Path, st: &RawEntry) -> u32 {
        if let Some(r) = self.roots.iter().find(|r| r.path == path) {
            return r.node;
        }
        let (off, len, ll, sep) = self.push_name(path.as_os_str().as_bytes());
        let mut f = flags::DIR | flags::ROOT | flags::READ;
        if sep {
            f |= flags::LOWER_SEP;
        }
        let id = self.alloc_node(Node {
            parent: NONE,
            name_off: off,
            name_len: len,
            lower_len: ll,
            flags: f,
            kind: Kind::Folder as u8,
            depth: 0,
            size: 0,
            mtime: st.mtime,
            btime: st.btime,
        });
        self.live -= 1; // roots are not counted as entries
        let d = self.alloc_dir(id, st.dev);
        self.nodes[id as usize].size = d as u64;
        self.roots.push(RootInfo {
            node: id,
            path: path.to_path_buf(),
        });
        id
    }

    fn flags_for(&self, parent: &Node, e: &RawEntry, ctx: &BuildCtx, path_private: bool) -> u16 {
        let mut f = 0u16;
        match e.ftype {
            FileType::Dir => f |= flags::DIR,
            FileType::Symlink => f |= flags::SYMLINK,
            FileType::Other => f |= flags::SPECIAL,
            FileType::File => {}
        }
        if e.name.first() == Some(&b'.') {
            f |= flags::HIDDEN | flags::IN_HIDDEN;
        }
        if parent.has(flags::IN_HIDDEN) {
            f |= flags::IN_HIDDEN;
        }
        if parent.has(flags::PRIVATE) || path_private {
            f |= flags::PRIVATE;
        }
        let (r, w, x) = ctx.creds.access(e.mode, e.uid, e.gid);
        if r {
            f |= flags::READ;
        }
        if w {
            f |= flags::WRITE;
        }
        if x && e.ftype == FileType::File {
            f |= flags::EXEC;
        }
        f
    }

    /// Inserts a child of `parent`. The caller has already applied exclusion rules.
    pub(crate) fn insert(
        &mut self,
        parent: u32,
        e: &RawEntry,
        ctx: &BuildCtx,
        path_private: bool,
        mount: bool,
    ) -> u32 {
        let p = self.nodes[parent as usize];
        let mut f = self.flags_for(&p, e, ctx, path_private);
        let (off, len, ll, sep) = self.push_name(&e.name);
        if sep {
            f |= flags::LOWER_SEP;
        }
        if mount {
            f |= flags::MOUNT;
        }
        let kind = if e.ftype == FileType::Dir {
            Kind::Folder
        } else {
            kind::classify(&e.name, f & flags::EXEC != 0)
        };
        let id = self.alloc_node(Node {
            parent,
            name_off: off,
            name_len: len,
            lower_len: ll,
            flags: f,
            kind: kind as u8,
            depth: p.depth.saturating_add(1),
            size: e.size,
            mtime: e.mtime,
            btime: e.btime,
        });
        if e.ftype == FileType::Dir {
            let d = self.alloc_dir(id, e.dev);
            self.nodes[id as usize].size = d as u64;
        }
        let pd = p.size as usize;
        self.dirs[pd].children.push(id);
        id
    }

    /// Updates metadata of an existing node from a fresh stat (same type). Returns whether
    /// anything changed.
    pub(crate) fn update(&mut self, id: u32, e: &RawEntry, ctx: &BuildCtx) -> bool {
        let n = self.nodes[id as usize];
        let parent = if n.parent == NONE {
            n
        } else {
            self.nodes[n.parent as usize]
        };
        let keep = n.flags
            & (flags::LOWER_SEP
                | flags::ROOT
                | flags::MOUNT
                | flags::FRECENT
                | flags::WATCHED
                | flags::UNREADABLE
                | flags::PRIVATE);
        let mut f = if n.has(flags::ROOT) {
            n.flags
        } else {
            self.flags_for(&parent, e, ctx, false) | keep
        };
        if n.has(flags::ROOT) {
            f = n.flags;
        }
        let size = if n.is_dir() { n.size } else { e.size };
        let kind = if n.is_dir() || (f & flags::EXEC) == (n.flags & flags::EXEC) {
            n.kind
        } else {
            kind::classify(self.name_of(&n), f & flags::EXEC != 0) as u8
        };
        let changed = n.mtime != e.mtime
            || n.btime != e.btime
            || size != n.size
            || f != n.flags
            || kind != n.kind;
        if changed {
            let m = &mut self.nodes[id as usize];
            m.mtime = e.mtime;
            m.btime = e.btime;
            m.size = size;
            m.flags = f;
            m.kind = kind;
            self.generation += 1;
        }
        changed
    }

    pub(crate) fn set_flag(&mut self, id: u32, f: u16, on: bool) {
        let n = &mut self.nodes[id as usize];
        if on {
            n.flags |= f;
        } else {
            n.flags &= !f;
        }
    }

    /// Removes `id` and everything below it. Paths of removed directories that had watches are
    /// appended to `unwatched`.
    pub(crate) fn remove(&mut self, id: u32, unwatched: &mut Vec<PathBuf>) {
        let n = self.nodes[id as usize];
        if !n.is_live() || n.has(flags::ROOT) {
            return;
        }
        if n.parent != NONE {
            if let Some(d) = self.dir_info_mut(n.parent) {
                if let Some(pos) = d.children.iter().position(|&c| c == id) {
                    d.children.swap_remove(pos);
                }
            }
        }
        let mut stack = vec![id];
        while let Some(cur) = stack.pop() {
            let cn = self.nodes[cur as usize];
            if cn.is_dir() {
                if cn.has(flags::WATCHED) {
                    unwatched.push(self.path(cur));
                }
                let di = cn.size as usize;
                let children = std::mem::take(&mut self.dirs[di].children);
                stack.extend(children);
                self.dirs[di] = DirInfo::default();
                self.free_dirs.push(di as u32);
                self.live_dirs -= 1;
            }
            self.garbage += cn.name_len as usize
                + if cn.has(flags::LOWER_SEP) {
                    cn.lower_len as usize
                } else {
                    0
                };
            let m = &mut self.nodes[cur as usize];
            m.flags = flags::DELETED;
            m.parent = NONE;
            m.size = 0;
            self.free_nodes.push(cur);
            self.live -= 1;
        }
        self.generation += 1;
    }

    /// Compacts the name arena when more than half of it is garbage. Node ids are unchanged.
    pub(crate) fn maybe_compact_names(&mut self) {
        if self.garbage < (8 << 20) || self.garbage * 2 < self.names.len() {
            return;
        }
        let mut names = Vec::with_capacity(self.names.len() - self.garbage);
        let mut moved: HashMap<u32, u32> = HashMap::new();
        for i in 0..self.nodes.len() {
            let n = self.nodes[i];
            if !n.is_live() {
                continue;
            }
            let total = n.name_len as usize
                + if n.has(flags::LOWER_SEP) {
                    n.lower_len as usize
                } else {
                    0
                };
            let new_off = *moved.entry(n.name_off).or_insert_with(|| {
                let o = names.len() as u32;
                names.extend_from_slice(
                    &self.names[n.name_off as usize..n.name_off as usize + total],
                );
                o
            });
            self.nodes[i].name_off = new_off;
        }
        self.names = names;
        self.garbage = 0;
    }

    /// Rebuilds derived state after loading nodes from a snapshot: children lists, free lists and
    /// counters.
    pub(crate) fn rebuild_derived(&mut self) {
        self.free_nodes.clear();
        self.free_dirs.clear();
        self.live = 0;
        self.live_dirs = 0;
        let mut dir_count = 0usize;
        for n in &self.nodes {
            if n.is_live() && n.is_dir() {
                dir_count = dir_count.max(n.size as usize + 1);
            }
        }
        let mut dirs: Vec<DirInfo> = vec![DirInfo::default(); dir_count];
        let mut used = vec![false; dir_count];
        let mut child_counts = vec![0u32; dir_count];
        for n in &self.nodes {
            if n.is_live() && n.parent != NONE {
                let p = self.nodes[n.parent as usize];
                child_counts[p.size as usize] += 1;
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            if !n.is_live() {
                self.free_nodes.push(i as u32);
                continue;
            }
            if !n.has(flags::ROOT) {
                self.live += 1;
            }
            if n.is_dir() {
                let di = n.size as usize;
                used[di] = true;
                dirs[di].node = i as u32;
                dirs[di].serial = self.next_serial;
                self.next_serial = self.next_serial.wrapping_add(1).max(1);
                dirs[di].children.reserve_exact(child_counts[di] as usize);
                self.live_dirs += 1;
            }
        }
        for (i, n) in self.nodes.iter().enumerate() {
            if n.is_live() && n.parent != NONE {
                let p = self.nodes[n.parent as usize];
                dirs[p.size as usize].children.push(i as u32);
            }
        }
        for (i, u) in used.iter().enumerate() {
            if !u {
                self.free_dirs.push(i as u32);
            }
        }
        self.dirs = dirs;
        self.free_nodes.reverse();
        self.generation += 1;
    }

    /// Returns the `.gitignore` stack for a directory, computing (and caching) it from the
    /// ancestors' ignore files when not yet known.
    pub(crate) fn ignore_stack(&mut self, dir: u32) -> Option<Arc<IgnoreStack>> {
        if let Some(d) = self.dir_info(dir) {
            if d.ignore_ready {
                return d.ignore.clone();
            }
        }
        let n = *self.node(dir);
        let parent_stack = if n.parent == NONE {
            None
        } else {
            self.ignore_stack(n.parent)
        };
        let path = self.path(dir);
        let child_names: Vec<Vec<u8>> = self
            .children(dir)
            .iter()
            .map(|&c| self.name(c).to_vec())
            .collect();
        let stack = IgnoreStack::extend(
            parent_stack,
            &path,
            child_names.iter().map(|v| v.as_slice()),
        );
        if let Some(d) = self.dir_info_mut(dir) {
            d.ignore = stack.clone();
            d.ignore_ready = true;
        }
        stack
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn raw(name: &str, dir: bool, size: u64, mtime: i64) -> RawEntry {
        RawEntry {
            name: name.as_bytes().to_vec(),
            ftype: if dir { FileType::Dir } else { FileType::File },
            size,
            mtime,
            btime: mtime,
            mode: if dir { 0o755 } else { 0o644 },
            uid: unsafe { libc::geteuid() },
            gid: 0,
            dev: 1,
        }
    }

    #[test]
    fn insert_lookup_remove() {
        let rules = Rules::none();
        let creds = Creds::current();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut ix = Index::new();
        ix.begin_bulk();
        let root = ix.add_root(Path::new("/r"), &raw("r", true, 0, 1));
        let a = ix.insert(root, &raw("Alpha", true, 0, 1), &ctx, false, false);
        let f = ix.insert(a, &raw("File.TXT", false, 10, 2), &ctx, false, false);
        let g = ix.insert(a, &raw("file.txt", false, 10, 2), &ctx, false, false);
        let h = ix.insert(root, &raw(".hidden", true, 0, 1), &ctx, false, false);
        let hf = ix.insert(h, &raw("x", false, 1, 1), &ctx, false, false);
        ix.end_bulk();
        assert_eq!(ix.len(), 5);
        assert_eq!(ix.path(f), PathBuf::from("/r/Alpha/File.TXT"));
        assert_eq!(ix.lower(f), b"file.txt");
        assert_eq!(ix.lower(g), b"file.txt");
        assert_eq!(ix.lookup(Path::new("/r/Alpha/file.txt")), Some(g));
        assert_eq!(ix.lookup(Path::new("/r/nope")), None);
        assert!(ix.node(hf).has(flags::IN_HIDDEN));
        assert!(!ix.node(f).has(flags::IN_HIDDEN));
        assert_eq!(ix.node(f).depth, 2);
        let mut uw = Vec::new();
        ix.remove(a, &mut uw);
        assert_eq!(ix.len(), 2);
        assert_eq!(ix.lookup(Path::new("/r/Alpha")), None);
        // Slots are reused.
        let n = ix.insert(root, &raw("new", false, 1, 1), &ctx, false, false);
        assert!(n == a || n == f || n == g);
        assert_eq!(ix.path(n), PathBuf::from("/r/new"));
    }

    #[test]
    fn root_slash_paths() {
        let rules = Rules::none();
        let creds = Creds::current();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut ix = Index::new();
        let root = ix.add_root(Path::new("/"), &raw("/", true, 0, 1));
        let e = ix.insert(root, &raw("etc", true, 0, 1), &ctx, false, false);
        assert_eq!(ix.path(e), PathBuf::from("/etc"));
        assert_eq!(ix.lookup(Path::new("/etc")), Some(e));
    }

    #[test]
    fn unicode_lowercase() {
        let rules = Rules::none();
        let creds = Creds::current();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut ix = Index::new();
        let root = ix.add_root(Path::new("/r"), &raw("r", true, 0, 1));
        let e = ix.insert(root, &raw("ÜBER.md", false, 0, 1), &ctx, false, false);
        assert_eq!(ix.lower(e), "über.md".as_bytes());
        assert_eq!(ix.name(e), "ÜBER.md".as_bytes());
    }
}
