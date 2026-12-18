//! Disk usage scan ("Show Disk Usage"): a size tree of a folder, streamed while it is built.
//!
//! [`scan_tree`] walks the folder on one worker thread at idle CPU and I/O priority and calls
//! back with [`UsageSnapshot`]s about four times a second and once at the end. A snapshot holds
//! a compact copy of the tree: items smaller than [`ScanOptions::min_fraction`] of the total
//! (or beyond [`ScanOptions::max_children`] per folder) are merged into one "Smaller Items" node
//! per folder, so a snapshot stays small however many files there are. Zooming in asks the
//! handle for a detailed copy of one folder ([`ScanHandle::subtree`]).
//!
//! Sizes are allocated sizes (blocks on disk). The scan never leaves the starting file system:
//! mount points below it are leaf nodes of kind [`UsageKind::MountPoint`] with size 0. Hard
//! links are counted once. Symbolic links are counted as links, never followed.
//!
//! Memory: the worker keeps every folder, but per folder only the
//! [`ScanOptions::files_per_folder`] largest files individually; the rest of a folder's files
//! are kept as one total.

use std::ffi::{OsStr, OsString};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::error::FsError;

/// What a node of the usage tree is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UsageKind {
    Folder,
    File,
    /// Another file system mounted here; not scanned (size 0).
    MountPoint,
    /// Items merged because each is too small to show (see [`UsageNode::files`] and
    /// [`UsageNode::items`]).
    SmallerItems,
    /// A folder whose contents couldn't be read.
    Unreadable,
}

/// One node of a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageNode {
    /// Name (empty for Smaller Items).
    pub name: OsString,
    pub kind: UsageKind,
    /// Allocated size in bytes, including everything inside.
    pub size: u64,
    /// Logical size (sum of file lengths) in bytes.
    pub bytes: u64,
    /// Number of files (non-folders) inside (1 for a file; the merged count for Smaller Items).
    pub files: u64,
    /// For Smaller Items: how many items were merged.
    pub items: u64,
    /// True once everything inside has been scanned.
    pub complete: bool,
    /// Largest first.
    pub children: Vec<UsageNode>,
}

impl UsageNode {
    /// The name for display ("Smaller Items" for merged items).
    pub fn display_name(&self) -> String {
        if self.kind == UsageKind::SmallerItems { "Smaller Items".into() } else { self.name.to_string_lossy().into_owned() }
    }

    /// Number of nodes in this subtree (including this one).
    pub fn node_count(&self) -> usize {
        1 + self.children.iter().map(UsageNode::node_count).sum::<usize>()
    }
}

/// Options of [`scan_tree`].
#[derive(Clone, Debug)]
pub struct ScanOptions {
    /// How often snapshots are sent while scanning.
    pub snapshot_interval: Duration,
    /// Items smaller than this fraction of the snapshot's root are merged into Smaller Items.
    pub min_fraction: f64,
    /// At most this many children per folder in a snapshot (the rest are merged).
    pub max_children: usize,
    /// Files kept individually per folder while scanning (the rest of the folder's files are
    /// only counted), which bounds memory.
    pub files_per_folder: usize,
    /// Run the worker at nice 19 and idle I/O priority.
    pub idle_priority: bool,
}

impl Default for ScanOptions {
    fn default() -> ScanOptions {
        ScanOptions { snapshot_interval: Duration::from_millis(250), min_fraction: 0.001, max_children: 64, files_per_folder: 32, idle_priority: true }
    }
}

/// A progress or final report.
#[derive(Clone, Debug)]
pub struct UsageSnapshot {
    /// The compact tree, rooted at the scanned folder.
    pub root: Arc<UsageNode>,
    /// Folders and files scanned so far.
    pub folders: u64,
    pub files: u64,
    /// Entries that couldn't be read.
    pub unreadable: u64,
    pub first_error: Option<FsError>,
    /// True for the last snapshot.
    pub done: bool,
    pub cancelled: bool,
    pub elapsed: Duration,
}

const NONE: u32 = u32::MAX;

struct Node {
    name: Box<OsStr>,
    parent: u32,
    kind: UsageKind,
    size: u64,
    bytes: u64,
    files: u64,
    children: Vec<u32>,
    /// Files of this folder not kept as nodes: (count, size, bytes).
    small: (u64, u64, u64),
    /// Unfinished work below (own listing + unfinished subfolders); 0 = complete.
    pending: u32,
}

struct Arena {
    nodes: Vec<Node>,
    folders: u64,
    files: u64,
    unreadable: u64,
    first_error: Option<FsError>,
}

impl Arena {
    fn add(&mut self, parent: u32, name: &OsStr, kind: UsageKind) -> u32 {
        let id = self.nodes.len() as u32;
        let pending = if kind == UsageKind::Folder { 1 } else { 0 };
        self.nodes.push(Node { name: name.into(), parent, kind, size: 0, bytes: 0, files: 0, children: Vec::new(), small: (0, 0, 0), pending });
        if parent != NONE {
            self.nodes[parent as usize].children.push(id);
            if pending > 0 {
                self.nodes[parent as usize].pending += 1;
            }
        }
        id
    }

    /// Add sizes to `id` and all its ancestors.
    fn propagate(&mut self, mut id: u32, size: u64, bytes: u64, files: u64) {
        while id != NONE {
            let n = &mut self.nodes[id as usize];
            n.size += size;
            n.bytes += bytes;
            n.files += files;
            id = n.parent;
        }
    }

    /// One unit of work below `id` is finished.
    fn finish(&mut self, mut id: u32) {
        while id != NONE {
            let n = &mut self.nodes[id as usize];
            n.pending = n.pending.saturating_sub(1);
            if n.pending > 0 {
                return;
            }
            id = n.parent;
        }
    }

    /// A compact copy of `id`'s subtree.
    fn export(&self, id: u32, min_size: u64, max_children: usize, depth: usize) -> UsageNode {
        let n = &self.nodes[id as usize];
        let mut out = UsageNode {
            name: n.name.to_os_string(),
            kind: n.kind,
            size: n.size,
            bytes: n.bytes,
            files: n.files,
            items: 0,
            complete: n.pending == 0,
            children: Vec::new(),
        };
        if depth == 0 {
            return out;
        }
        let mut kids: Vec<u32> = n.children.clone();
        kids.sort_by_key(|&c| std::cmp::Reverse(self.nodes[c as usize].size));
        let mut merged = UsageNode { name: OsString::new(), kind: UsageKind::SmallerItems, size: n.small.1, bytes: n.small.2, files: n.small.0, items: n.small.0, complete: true, children: Vec::new() };
        for (k, &c) in kids.iter().enumerate() {
            let cn = &self.nodes[c as usize];
            // Mount points are always shown (as tiles), even though their size isn't counted.
            let shown = k < max_children && (cn.kind == UsageKind::MountPoint || (cn.size > 0 && cn.size >= min_size));
            if shown {
                out.children.push(self.export(c, min_size, max_children, depth - 1));
            } else {
                merged.size += cn.size;
                merged.bytes += cn.bytes;
                merged.files += cn.files;
                merged.items += 1;
                merged.complete &= cn.pending == 0;
            }
        }
        if merged.items > 0 {
            out.children.push(merged);
        }
        out
    }

    /// The node at `rel` below the root.
    fn find(&self, rel: &Path) -> Option<u32> {
        let mut id = 0u32;
        for c in rel.components() {
            let name = c.as_os_str();
            id = *self.nodes[id as usize].children.iter().find(|&&k| &*self.nodes[k as usize].name == name)?;
        }
        Some(id)
    }
}

/// A running scan. Dropping it cancels the scan.
pub struct ScanHandle {
    cancel: Arc<AtomicBool>,
    arena: Arc<Mutex<Arena>>,
    opts: ScanOptions,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ScanHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// True when the worker has finished (completed or cancelled).
    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Block until the scan has finished and the final snapshot was delivered.
    pub fn wait(&mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// A detailed copy of the folder at `rel` (relative to the scanned folder; empty for the
    /// root), for zooming in: items below `min_fraction` of that folder are merged, at most
    /// `max_depth` levels. Works while scanning (with what has been found so far).
    pub fn subtree(&self, rel: &Path, min_fraction: f64, max_depth: usize) -> Option<UsageNode> {
        let a = self.arena.lock();
        if a.nodes.is_empty() {
            return None;
        }
        let id = a.find(rel)?;
        let min = (a.nodes[id as usize].size as f64 * min_fraction) as u64;
        Some(a.export(id, min, self.opts.max_children, max_depth))
    }
}

impl Drop for ScanHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// Lower the calling thread's CPU and I/O priority (nice 19, I/O class idle). Failures are
/// ignored: priority is an optimisation.
pub(crate) fn lower_thread_priority() {
    // SAFETY: syscalls on the calling thread's own id; no memory is passed.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
        libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, tid as libc::c_long, IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT);
    }
}

fn alloc(m: &std::fs::Metadata) -> u64 {
    m.blocks().saturating_mul(512)
}

/// Start scanning `root` on a worker thread. `on_progress` gets snapshots every
/// [`ScanOptions::snapshot_interval`] and a last one with `done = true` (also when cancelled).
pub fn scan_tree(root: PathBuf, opts: ScanOptions, on_progress: impl Fn(UsageSnapshot) + Send + 'static) -> ScanHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let arena = Arc::new(Mutex::new(Arena { nodes: Vec::new(), folders: 0, files: 0, unreadable: 0, first_error: None }));
    let (c, a, o) = (cancel.clone(), arena.clone(), opts.clone());
    let thread = std::thread::Builder::new()
        .name("fsx-disk-usage".into())
        .spawn(move || {
            if o.idle_priority {
                lower_thread_priority();
            }
            run_scan(&root, &o, &c, &a, &on_progress);
        })
        .map_err(|e| log::error!("cannot spawn disk usage thread: {e}"))
        .ok();
    ScanHandle { cancel, arena, opts, thread }
}

fn snapshot(arena: &Mutex<Arena>, opts: &ScanOptions, done: bool, cancelled: bool, started: Instant) -> UsageSnapshot {
    let a = arena.lock();
    let root = if a.nodes.is_empty() {
        UsageNode { name: OsString::new(), kind: UsageKind::Unreadable, size: 0, bytes: 0, files: 0, items: 0, complete: true, children: vec![] }
    } else {
        let min = (a.nodes[0].size as f64 * opts.min_fraction) as u64;
        a.export(0, min, opts.max_children, usize::MAX)
    };
    UsageSnapshot {
        root: Arc::new(root),
        folders: a.folders,
        files: a.files,
        unreadable: a.unreadable,
        first_error: a.first_error.clone(),
        done,
        cancelled,
        elapsed: started.elapsed(),
    }
}

fn run_scan(root: &Path, opts: &ScanOptions, cancel: &AtomicBool, arena: &Mutex<Arena>, on_progress: &dyn Fn(UsageSnapshot)) {
    let started = Instant::now();
    let name = root.file_name().map(OsStr::to_os_string).unwrap_or_else(|| root.as_os_str().to_os_string());
    let rm = match std::fs::symlink_metadata(root) {
        Ok(m) => m,
        Err(e) => {
            let mut a = arena.lock();
            a.unreadable += 1;
            a.first_error = Some(FsError::from_io(&e, root));
            drop(a);
            on_progress(snapshot(arena, opts, true, false, started));
            return;
        }
    };
    let dev = rm.dev();
    let mut seen: ahash::AHashSet<(u64, u64)> = Default::default();
    {
        let mut a = arena.lock();
        if !rm.is_dir() {
            let id = a.add(NONE, &name, UsageKind::File);
            a.propagate(id, alloc(&rm), rm.len(), 1);
            a.files = 1;
            drop(a);
            on_progress(snapshot(arena, opts, true, false, started));
            return;
        }
        let id = a.add(NONE, &name, UsageKind::Folder);
        a.propagate(id, alloc(&rm), 0, 0);
    }
    let mut last = Instant::now();
    // Depth first, so whole subtrees complete early.
    let mut stack: Vec<(u32, PathBuf)> = vec![(0, root.to_path_buf())];
    struct FileItem {
        name: OsString,
        size: u64,
        bytes: u64,
    }
    while let Some((id, dir)) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let mut subdirs: Vec<(OsString, u64, bool)> = Vec::new(); // (name, alloc, is mount point)
        let mut files: Vec<FileItem> = Vec::new();
        let mut errors: Vec<FsError> = Vec::new();
        let mut unreadable_dir = false;
        match std::fs::read_dir(&dir) {
            Ok(rd) => {
                for ent in rd {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let ent = match ent {
                        Ok(e) => e,
                        Err(e) => {
                            errors.push(FsError::from_io(&e, &dir));
                            continue;
                        }
                    };
                    // DirEntry::metadata doesn't follow symlinks (fstatat on the open folder).
                    let m = match ent.metadata() {
                        Ok(m) => m,
                        Err(e) => {
                            errors.push(FsError::from_io(&e, &ent.path()));
                            continue;
                        }
                    };
                    if m.is_dir() {
                        subdirs.push((ent.file_name(), alloc(&m), m.dev() != dev));
                    } else {
                        let counted = m.nlink() <= 1 || seen.insert((m.dev(), m.ino()));
                        let (size, bytes) = if counted { (alloc(&m), m.len()) } else { (0, 0) };
                        files.push(FileItem { name: ent.file_name(), size, bytes });
                    }
                }
            }
            Err(e) => {
                unreadable_dir = true;
                errors.push(FsError::from_io(&e, &dir));
            }
        }
        files.sort_by_key(|f| std::cmp::Reverse(f.size));
        let mut push: Vec<(u32, PathBuf)> = Vec::new();
        {
            let mut a = arena.lock();
            a.folders += 1;
            a.unreadable += errors.len() as u64;
            if a.first_error.is_none() {
                a.first_error = errors.into_iter().next();
            }
            if unreadable_dir && id != 0 {
                a.nodes[id as usize].kind = UsageKind::Unreadable;
            }
            let keep = opts.files_per_folder.min(files.len());
            let (mut s, mut b) = (0u64, 0u64);
            for (k, f) in files.iter().enumerate() {
                if k < keep {
                    let fid = a.add(id, &f.name, UsageKind::File);
                    let n = &mut a.nodes[fid as usize];
                    n.size = f.size;
                    n.bytes = f.bytes;
                    n.files = 1;
                } else {
                    let sm = &mut a.nodes[id as usize].small;
                    sm.0 += 1;
                    sm.1 += f.size;
                    sm.2 += f.bytes;
                }
                s += f.size;
                b += f.bytes;
            }
            a.files += files.len() as u64;
            a.propagate(id, s, b, files.len() as u64);
            for (n, sz, mount) in subdirs {
                if mount {
                    a.add(id, &n, UsageKind::MountPoint);
                } else {
                    let sid = a.add(id, &n, UsageKind::Folder);
                    a.propagate(sid, sz, 0, 0);
                    push.push((sid, dir.join(&n)));
                }
            }
            a.finish(id);
        }
        // Visit in name order (stack: reversed).
        push.sort_by(|x, y| y.1.cmp(&x.1));
        stack.extend(push);
        if last.elapsed() >= opts.snapshot_interval {
            last = Instant::now();
            on_progress(snapshot(arena, opts, false, false, started));
        }
    }
    let cancelled = cancel.load(Ordering::Relaxed);
    on_progress(snapshot(arena, opts, true, cancelled, started));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(t: &Path) {
        std::fs::create_dir_all(t.join("big/inner")).expect("mkdir");
        std::fs::create_dir_all(t.join("small")).expect("mkdir");
        std::fs::write(t.join("big/inner/a.bin"), vec![1u8; 256 * 1024]).expect("w");
        std::fs::write(t.join("big/b.bin"), vec![1u8; 128 * 1024]).expect("w");
        std::fs::hard_link(t.join("big/b.bin"), t.join("big/b-link.bin")).expect("link");
        for i in 0..50 {
            std::fs::write(t.join(format!("small/f{i}")), vec![1u8; 10]).expect("w");
        }
        std::os::unix::fs::symlink("/", t.join("rootlink")).expect("symlink");
    }

    fn find<'a>(n: &'a UsageNode, name: &str) -> &'a UsageNode {
        n.children.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("{name} in {:?}", n.children.iter().map(|c| &c.name).collect::<Vec<_>>()))
    }

    #[test]
    fn scan_counts_and_merges() {
        let t = tempfile::tempdir().expect("tmp");
        tree(t.path());
        let (tx, rx) = crossbeam_channel::unbounded();
        let opts = ScanOptions { min_fraction: 0.0, files_per_folder: 4, ..ScanOptions::default() };
        let mut h = scan_tree(t.path().to_path_buf(), opts, move |s| {
            let _ = tx.send(s);
        });
        h.wait();
        let last = rx.try_iter().last().expect("snapshot");
        assert!(last.done && !last.cancelled && last.root.complete);
        let r = &last.root;
        assert_eq!(r.files, 50 + 3 + 1);
        assert_eq!(r.bytes, 256 * 1024 + 128 * 1024 + 500 + 1, "hard link counted once; symlink is 1 byte");
        let big = find(r, "big");
        assert!(big.bytes == 384 * 1024 && big.complete);
        assert!(r.children.windows(2).all(|w| w[0].size >= w[1].size), "largest first");
        // Only 4 files of "small" are kept individually; the rest are merged.
        let small = find(r, "small");
        let merged = small.children.iter().find(|c| c.kind == UsageKind::SmallerItems).expect("merged");
        assert_eq!(merged.files, 46);
        assert_eq!(small.files, 50);
        // Subtree for zooming.
        let z = h.subtree(Path::new("big"), 0.0, 8).expect("big");
        assert_eq!(z.size, big.size);
        assert!(z.children.iter().any(|c| c.name == "inner" && c.children.len() == 1));
        assert!(h.subtree(Path::new("nope"), 0.0, 8).is_none());
        // Raising the threshold above the small folder's share merges it into Smaller Items.
        let share = small.size as f64 / r.size as f64;
        let z = h.subtree(Path::new(""), share + 0.01, 8).expect("root");
        assert!(z.children.iter().all(|c| c.name != "small"));
        let merged = z.children.iter().find(|c| c.kind == UsageKind::SmallerItems).expect("merged");
        assert!(merged.files >= 50);
        // Nothing is lost by merging: children add up to the folder minus its own blocks.
        assert!(z.children.iter().map(|c| c.size).sum::<u64>() <= z.size);
        assert_eq!(z.children.iter().map(|c| c.bytes).sum::<u64>(), z.bytes);
    }

    #[test]
    fn mount_points_are_leaves() {
        // /dev normally has file systems mounted inside (pts, shm, mqueue). Only stats are done.
        let table = crate::mounts::mounts();
        let Some(m) = table.iter().find(|m| m.mount_point.parent() == Some(Path::new("/dev"))) else {
            eprintln!("skipping: nothing mounted directly below /dev");
            return;
        };
        let name = m.mount_point.file_name().expect("name").to_os_string();
        let (tx, rx) = crossbeam_channel::unbounded();
        let opts = ScanOptions { min_fraction: 0.0, max_children: usize::MAX, idle_priority: false, ..ScanOptions::default() };
        let mut h = scan_tree(PathBuf::from("/dev"), opts, move |s| {
            let _ = tx.send(s);
        });
        h.wait();
        let last = rx.try_iter().last().expect("snapshot");
        let node = last.root.children.iter().find(|c| c.name == name).expect("mount point listed");
        assert_eq!((node.kind, node.size, node.children.len()), (UsageKind::MountPoint, 0, 0));
    }

    #[test]
    fn cancel_and_missing_root() {
        let t = tempfile::tempdir().expect("tmp");
        tree(t.path());
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut h = scan_tree(t.path().to_path_buf(), ScanOptions::default(), move |s| {
            let _ = tx.send(s);
        });
        h.cancel();
        h.wait();
        let last = rx.try_iter().last().expect("snapshot");
        assert!(last.done);
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut h = scan_tree(t.path().join("missing"), ScanOptions::default(), move |s| {
            let _ = tx.send(s);
        });
        h.wait();
        let last = rx.try_iter().last().expect("snapshot");
        assert!(last.done && last.first_error.is_some());
    }
}
