//! The entries of an archive as a folder tree.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::{ArchiveEntry, ArchiveEntryKind};
use crate::entry::{Entry, FileKind};
use crate::mime::{self, MimeDb};

/// One item of an [`ArchiveTree`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveNode {
    pub entry: ArchiveEntry,
    /// A folder that has no entry of its own in the archive (only implied by the paths of the
    /// entries inside it).
    pub synthesized: bool,
    children: Vec<usize>,
}

impl ArchiveNode {
    pub fn path(&self) -> &Path {
        &self.entry.path
    }

    pub fn name(&self) -> &OsStr {
        self.entry.name()
    }

    pub fn is_dir(&self) -> bool {
        self.entry.is_dir()
    }

    /// Number of items directly inside (folders only).
    pub fn child_count(&self) -> usize {
        self.children.len()
    }

    /// A listing [`Entry`] for the views. Its path is `archive/<path inside>` (a virtual path:
    /// see [`split_archive_path`](super::split_archive_path)); `dev` is 0 and `ino` a hash of
    /// the inner path, so they never match a real file. Read-only permission bits.
    pub fn to_entry(&self, archive: &Path) -> Entry {
        let e = &self.entry;
        let name = self.name().to_string_lossy().into_owned();
        let path = archive.join(&e.path);
        let kind = match e.kind {
            ArchiveEntryKind::Dir => FileKind::Dir,
            ArchiveEntryKind::Special => FileKind::Special,
            _ => FileKind::File,
        };
        let mime: &str = match e.kind {
            ArchiveEntryKind::Dir => mime::DIRECTORY,
            ArchiveEntryKind::Special => "inode/chardevice",
            _ => {
                let db = MimeDb::get();
                match db.from_name(&name) {
                    Some(m) => db.unalias(m),
                    None if e.size == 0 => mime::EMPTY,
                    None => mime::OCTET,
                }
            }
        };
        // No time known (synthesized folder without dated items, or an entry without a time):
        // the archive file's own mtime, never 1970.
        let secs = e.modified.or_else(|| std::fs::metadata(archive).ok().map(|m| std::os::unix::fs::MetadataExt::mtime(&m))).unwrap_or(0);
        let ns = secs.saturating_mul(1_000_000_000);
        let type_bits = match e.kind {
            ArchiveEntryKind::Dir => 0o040000,
            ArchiveEntryKind::Symlink => 0o120000,
            _ => 0o100000,
        };
        let perm = e.mode.unwrap_or(if kind == FileKind::Dir { 0o755 } else { 0o644 }) & 0o555;
        Entry {
            hidden: name.starts_with('.'),
            name: Arc::from(name.as_str()),
            path: Arc::from(path.as_path()),
            kind,
            is_symlink: e.kind == ArchiveEntryKind::Symlink,
            broken_link: false,
            size: if kind == FileKind::Dir { 0 } else { e.size },
            modified: ns,
            created: None,
            accessed: ns,
            changed: ns,
            mode: type_bits | perm,
            uid: 0,
            gid: 0,
            dev: 0,
            ino: hash_path(&e.path),
            nlink: 1,
            mime: Arc::from(mime),
            mime_certain: true,
            tag_colors: 0,
        }
    }
}

fn hash_path(p: &Path) -> u64 {
    ahash::RandomState::with_seeds(1, 2, 3, 4).hash_one(p)
}

fn dir_entry(path: PathBuf) -> ArchiveEntry {
    ArchiveEntry { path, kind: ArchiveEntryKind::Dir, size: 0, compressed_size: None, modified: None, mode: None, encrypted: false, link_target: None }
}

/// The entries of an archive arranged as folders, built incrementally from listing batches.
/// Folders that only appear as part of other paths (`a/b/c.txt` without `a/` entries) are
/// synthesized. When a path occurs twice, the later entry wins (as when extracting), except
/// that a folder with items in it stays a folder.
#[derive(Clone, Debug)]
pub struct ArchiveTree {
    nodes: Vec<ArchiveNode>,
    index: HashMap<PathBuf, usize>,
}

impl Default for ArchiveTree {
    fn default() -> ArchiveTree {
        ArchiveTree::new()
    }
}

impl ArchiveTree {
    /// An empty tree (just the root folder, path `""`).
    pub fn new() -> ArchiveTree {
        let root = ArchiveNode { entry: dir_entry(PathBuf::new()), synthesized: true, children: Vec::new() };
        let mut index = HashMap::new();
        index.insert(PathBuf::new(), 0);
        ArchiveTree { nodes: vec![root], index }
    }

    /// Build a tree from entries.
    pub fn from_entries(entries: impl IntoIterator<Item = ArchiveEntry>) -> ArchiveTree {
        let mut t = ArchiveTree::new();
        t.extend(entries);
        t
    }

    pub fn extend(&mut self, entries: impl IntoIterator<Item = ArchiveEntry>) {
        for e in entries {
            self.insert(e);
        }
    }

    /// Number of items (not counting the root).
    pub fn len(&self) -> usize {
        self.nodes.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.len() == 1
    }

    /// The folder for `path`, synthesizing it and its parents as needed.
    fn ensure_dir(&mut self, path: &Path) -> usize {
        // Archive paths are untrusted. Walk backwards without growing the call stack.
        let mut missing = Vec::new();
        let mut ancestor = path;
        while !self.index.contains_key(ancestor) {
            missing.push(ancestor);
            ancestor = ancestor.parent().unwrap_or(Path::new(""));
        }
        let mut parent = self.index[ancestor];
        if !self.nodes[parent].is_dir() {
            let n = &mut self.nodes[parent];
            n.entry = dir_entry(ancestor.to_path_buf());
            n.synthesized = true;
        }
        for path in missing.into_iter().rev() {
            let i = self.nodes.len();
            self.nodes.push(ArchiveNode { entry: dir_entry(path.to_path_buf()), synthesized: true, children: Vec::new() });
            self.nodes[parent].children.push(i);
            self.index.insert(path.to_path_buf(), i);
            parent = i;
        }
        parent
    }

    /// Add one entry.
    pub fn insert(&mut self, e: ArchiveEntry) {
        if e.path.as_os_str().is_empty() {
            return;
        }
        let modified = e.modified;
        let parent_path = e.path.parent().unwrap_or(Path::new("")).to_path_buf();
        if let Some(&i) = self.index.get(&e.path) {
            let n = &mut self.nodes[i];
            if !n.children.is_empty() && !e.is_dir() {
                return;
            }
            n.entry = e;
            n.synthesized = false;
            self.bump(&parent_path, modified);
            return;
        }
        let parent = self.ensure_dir(&parent_path);
        let i = self.nodes.len();
        self.index.insert(e.path.clone(), i);
        self.nodes.push(ArchiveNode { entry: e, synthesized: false, children: Vec::new() });
        self.nodes[parent].children.push(i);
        self.bump(&parent_path, modified);
    }

    /// Synthesized folders take the newest modification time of everything inside them: raise
    /// `dir` and its synthesized ancestors to `t`. (Explicit folder entries keep their own
    /// time; an explicit time of 0 is kept as it is.)
    fn bump(&mut self, dir: &Path, t: Option<i64>) {
        let Some(t) = t else { return };
        let mut cur = Some(dir);
        while let Some(d) = cur {
            if let Some(&i) = self.index.get(d) {
                let n = &mut self.nodes[i];
                if n.synthesized {
                    if n.entry.modified.is_some_and(|m| m >= t) {
                        // Everything above is at least as new already.
                        break;
                    }
                    n.entry.modified = Some(t);
                }
            }
            cur = if d.as_os_str().is_empty() { None } else { Some(d.parent().unwrap_or(Path::new(""))) };
        }
    }

    /// The item at `path` (`""` is the root folder).
    pub fn node(&self, path: &Path) -> Option<&ArchiveNode> {
        self.index.get(path).map(|&i| &self.nodes[i])
    }

    /// The items directly inside folder `path` (`""` for the top level), in archive order.
    /// `None` if `path` isn't a folder of the archive.
    pub fn children(&self, path: &Path) -> Option<Vec<&ArchiveNode>> {
        let n = self.node(path)?;
        n.is_dir().then(|| n.children.iter().map(|&c| &self.nodes[c]).collect())
    }

    /// Total uncompressed size and number of items inside `path` (recursively; for a file, its
    /// own size and 1).
    pub fn totals(&self, path: &Path) -> Option<(u64, u64)> {
        let &i = self.index.get(path)?;
        if !self.nodes[i].is_dir() {
            return Some((self.nodes[i].entry.size, 1));
        }
        let (mut bytes, mut items) = (0u64, 0u64);
        let mut stack = self.nodes[i].children.clone();
        while let Some(c) = stack.pop() {
            let n = &self.nodes[c];
            items += 1;
            bytes += if n.is_dir() { 0 } else { n.entry.size };
            stack.extend_from_slice(&n.children);
        }
        Some((bytes, items))
    }

    /// True when anything at or below `path` is encrypted.
    pub fn any_encrypted(&self, path: &Path) -> bool {
        let Some(&i) = self.index.get(path) else { return false };
        let mut stack = vec![i];
        while let Some(c) = stack.pop() {
            let n = &self.nodes[c];
            if n.entry.encrypted {
                return true;
            }
            stack.extend_from_slice(&n.children);
        }
        false
    }

    /// Every item, depth first.
    pub fn iter(&self) -> impl Iterator<Item = &ArchiveNode> {
        self.nodes.iter().skip(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(p: &str, size: u64) -> ArchiveEntry {
        ArchiveEntry {
            path: PathBuf::from(p),
            kind: ArchiveEntryKind::File,
            size,
            compressed_size: None,
            modified: Some(1_600_000_000),
            mode: Some(0o644),
            encrypted: p.ends_with(".secret"),
            link_target: None,
        }
    }

    #[test]
    fn deep_tree_on_small_stack() {
        std::thread::Builder::new().stack_size(128 * 1024).spawn(|| {
            let path = "d/".repeat(1000) + "note";
            let t = ArchiveTree::from_entries([file(&path, 1)]);
            assert_eq!(t.len(), 1001);
            assert_eq!(t.node(Path::new(&path)).unwrap().entry.size, 1);
        }).unwrap().join().unwrap();
    }

    #[test]
    fn synthesizes_folders() {
        let mut t = ArchiveTree::new();
        t.extend([file("a/b/c.txt", 3), file("top.txt", 1), file("a/d.secret", 5)]);
        assert_eq!(t.len(), 5);
        let top: Vec<_> = t.children(Path::new("")).expect("root").iter().map(|n| n.name().to_os_string()).collect();
        assert_eq!(top, ["a", "top.txt"]);
        let a = t.node(Path::new("a")).expect("a");
        assert!(a.is_dir() && a.synthesized && a.child_count() == 2);
        assert_eq!(t.totals(Path::new("a")), Some((8, 3)));
        assert!(t.any_encrypted(Path::new("a")));
        assert!(!t.any_encrypted(Path::new("a/b")));
        assert!(t.children(Path::new("top.txt")).is_none());
        // A real folder entry arriving later replaces the synthesized one, keeping children.
        t.insert(ArchiveEntry { mode: Some(0o700), ..dir_entry(PathBuf::from("a")) });
        let a = t.node(Path::new("a")).expect("a");
        assert!(!a.synthesized && a.child_count() == 2 && a.entry.mode == Some(0o700));
        // A file entry can't replace a folder that has items.
        t.insert(file("a", 9));
        assert!(t.node(Path::new("a")).expect("a").is_dir());
        // Views get read-only entries with virtual paths.
        let e = t.node(Path::new("a/b/c.txt")).expect("c").to_entry(Path::new("/x/y.zip"));
        assert_eq!(&*e.path, Path::new("/x/y.zip/a/b/c.txt"));
        assert_eq!(e.mode & 0o222, 0);
        assert_eq!(&*e.mime, "text/plain");
        assert_eq!(e.size, 3);
    }

    #[test]
    fn synthesized_folders_take_newest_descendant_time() {
        let mut t = ArchiveTree::new();
        let at = |p: &str, m: Option<i64>| ArchiveEntry { modified: m, ..file(p, 1) };
        t.extend([at("a/b/old", Some(100)), at("a/b/new", Some(500)), at("a/x", Some(300)), at("n/f", None)]);
        let m = |p: &str| t.node(Path::new(p)).unwrap().entry.modified;
        assert_eq!((m("a/b"), m("a")), (Some(500), Some(500)));
        assert_eq!(m("n"), None);
        // Explicit folders keep their own time, including 0.
        t.insert(ArchiveEntry { modified: Some(0), ..dir_entry(PathBuf::from("z")) });
        t.insert(at("z/f", Some(900)));
        assert_eq!(m_of(&t, "z"), Some(0));
        // Folders without dated items fall back to the archive file's mtime.
        let dir = std::env::temp_dir().join(format!("fsx-tree-mtime-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let ar = dir.join("x.zip");
        std::fs::write(&ar, b"").unwrap();
        let want = std::os::unix::fs::MetadataExt::mtime(&std::fs::metadata(&ar).unwrap());
        let e = t.node(Path::new("n")).unwrap().to_entry(&ar);
        assert_eq!(e.modified, want * 1_000_000_000);
        let e = t.node(Path::new("a")).unwrap().to_entry(&ar);
        assert_eq!(e.modified, 500 * 1_000_000_000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn m_of(t: &ArchiveTree, p: &str) -> Option<i64> {
        t.node(Path::new(p)).unwrap().entry.modified
    }
}
