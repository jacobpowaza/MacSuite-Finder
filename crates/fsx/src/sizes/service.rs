//! Folder sizes for list views ("Calculate all sizes").
//!
//! A [`FolderSizeService`] computes the sizes of many folders on background workers at idle
//! priority:
//!
//! * **Priority**: [`request`](FolderSizeService::request) takes the visible folders first and
//!   the rest after; [`prioritize`](FolderSizeService::prioritize) moves folders that scrolled
//!   into view to the front.
//! * **Generations**: every request carries a generation (bump it on navigation). A newer
//!   generation drops the queue and cancels running walks of older ones; results always carry
//!   their generation so stale ones can be ignored.
//! * **Cache**: results are kept in an LRU keyed by the folder's `(dev, ino, mtime)`;
//!   [`cached_entry`](FolderSizeService::cached_entry) answers from it without any I/O. A
//!   folder's mtime changes only when its direct contents change, so a cached size can miss a
//!   change deep inside it; call [`invalidate`](FolderSizeService::invalidate) when that
//!   matters (e.g. after the app's own operations finish).
//! * **Network and MTP volumes** are skipped ([`FolderSizeOutcome::Skipped`]) unless the folder
//!   being shown (`base`) is on one itself.
//!
//! No threads exist until the first request; workers exit after two idle seconds.

use std::collections::{BinaryHeap, HashMap};
use std::num::NonZeroUsize;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

use super::{SizeTotals, calculate_sizes_sync};
use crate::entry::Entry;
use crate::error::FsError;
use crate::mounts::{Mount, mount_for_path, mounts};

/// Why a folder was not measured.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The folder is on a network or MTP volume and the shown folder isn't.
    RemoteVolume,
    /// Not a folder.
    NotAFolder,
}

/// The size of one folder, or why there is none.
#[derive(Clone, Debug, PartialEq)]
pub enum FolderSizeOutcome {
    /// The totals (`totals.unreadable > 0` when parts couldn't be read).
    Done(SizeTotals),
    Skipped(SkipReason),
    /// The folder itself couldn't be read.
    Failed(FsError),
}

/// A result for the UI.
#[derive(Clone, Debug, PartialEq)]
pub struct FolderSizeResult {
    pub generation: u64,
    pub path: PathBuf,
    pub outcome: FolderSizeOutcome,
    /// Answered from the cache.
    pub cached: bool,
}

/// Cache key: (device, inode, modification time in ns).
type Key = (u64, u64, i64);

#[derive(PartialEq, Eq)]
struct Task {
    /// 0 = visible.
    prio: u8,
    seq: u64,
    path: PathBuf,
}

impl Ord for Task {
    fn cmp(&self, o: &Task) -> std::cmp::Ordering {
        // Max-heap: lower priority value and lower sequence number first.
        o.prio.cmp(&self.prio).then_with(|| o.seq.cmp(&self.seq))
    }
}

impl PartialOrd for Task {
    fn partial_cmp(&self, o: &Task) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

struct State {
    generation: u64,
    base_remote: bool,
    mounts: Arc<Vec<Mount>>,
    heap: BinaryHeap<Task>,
    /// Path → sequence number of its live queue entry (older heap entries are stale).
    queued: HashMap<PathBuf, u64>,
    seq: u64,
    workers: usize,
    /// Cancel flags of running walks, with their generation.
    running: Vec<(u64, Arc<AtomicBool>)>,
    cache: lru::LruCache<Key, SizeTotals>,
}

struct Inner {
    state: Mutex<State>,
    cv: Condvar,
    on_result: Box<dyn Fn(FolderSizeResult) + Send + Sync>,
    max_workers: usize,
}

/// Background folder sizes with priorities, generations and a cache. Cheap to clone.
#[derive(Clone)]
pub struct FolderSizeService {
    inner: Arc<Inner>,
}

const IDLE_EXIT: Duration = Duration::from_secs(2);
const CACHE_ENTRIES: usize = 8192;

impl FolderSizeService {
    /// A service with one worker (disks prefer one walker at a time).
    pub fn new(on_result: impl Fn(FolderSizeResult) + Send + Sync + 'static) -> FolderSizeService {
        FolderSizeService::with_workers(1, on_result)
    }

    /// A service with up to `workers` walkers (for SSDs).
    pub fn with_workers(workers: usize, on_result: impl Fn(FolderSizeResult) + Send + Sync + 'static) -> FolderSizeService {
        let cap = NonZeroUsize::new(CACHE_ENTRIES).unwrap_or(NonZeroUsize::MIN);
        FolderSizeService {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    generation: 0,
                    base_remote: false,
                    mounts: Arc::new(Vec::new()),
                    heap: BinaryHeap::new(),
                    queued: HashMap::new(),
                    seq: 0,
                    workers: 0,
                    running: Vec::new(),
                    cache: lru::LruCache::new(cap),
                }),
                cv: Condvar::new(),
                on_result: Box::new(on_result),
                max_workers: workers.max(1),
            }),
        }
    }

    /// The current generation.
    pub fn generation(&self) -> u64 {
        self.inner.state.lock().generation
    }

    /// Ask for the sizes of `visible` (first, in order) and then `rest`, for a window showing
    /// folder `base`. A `generation` newer than the current one replaces all pending work (and
    /// cancels running walks); the same generation adds to it; an older one is ignored. Reads
    /// the mount table (no I/O on the folders themselves) and returns at once.
    pub fn request(&self, generation: u64, base: &Path, visible: Vec<PathBuf>, rest: Vec<PathBuf>) {
        let mut st = self.inner.state.lock();
        if generation < st.generation {
            return;
        }
        if generation > st.generation || st.mounts.is_empty() {
            if generation > st.generation {
                st.generation = generation;
                st.heap.clear();
                st.queued.clear();
                for (g, flag) in &st.running {
                    if *g < generation {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            }
            let table = Arc::new(mounts());
            st.base_remote = mount_for_path(base, &table).is_some_and(Mount::is_remote);
            st.mounts = table;
        }
        for p in visible {
            enqueue(&mut st, p, 0);
        }
        for p in rest {
            enqueue(&mut st, p, 1);
        }
        self.spawn_workers(&mut st);
        drop(st);
        self.inner.cv.notify_all();
    }

    /// Move `paths` (already requested in `generation`) to the front, in order.
    pub fn prioritize(&self, generation: u64, paths: &[PathBuf]) {
        let mut st = self.inner.state.lock();
        if generation != st.generation {
            return;
        }
        for p in paths {
            if st.queued.contains_key(p) {
                enqueue(&mut st, p.clone(), 0);
            }
        }
    }

    /// Drop all pending work and cancel running walks (the generation stays).
    pub fn cancel_all(&self) {
        let mut st = self.inner.state.lock();
        st.heap.clear();
        st.queued.clear();
        for (_, flag) in &st.running {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// The cached size of a folder with this identity, without I/O.
    pub fn cached(&self, dev: u64, ino: u64, mtime_ns: i64) -> Option<SizeTotals> {
        self.inner.state.lock().cache.get(&(dev, ino, mtime_ns)).cloned()
    }

    /// The cached size of a listed folder (by its `dev`, `ino`, `modified`), without I/O.
    pub fn cached_entry(&self, e: &Entry) -> Option<SizeTotals> {
        self.cached(e.dev, e.ino, e.modified)
    }

    /// Forget every cached size (e.g. after a large change below a shown folder).
    pub fn invalidate(&self) {
        self.inner.state.lock().cache.clear();
    }

    /// Number of worker threads alive (0 when idle for a while).
    pub fn worker_count(&self) -> usize {
        self.inner.state.lock().workers
    }

    fn spawn_workers(&self, st: &mut State) {
        while st.workers < self.inner.max_workers && st.workers < st.queued.len() {
            let inner = self.inner.clone();
            let ok = std::thread::Builder::new().name("fsx-folder-sizes".into()).spawn(move || worker(inner)).is_ok();
            if !ok {
                log::error!("cannot spawn folder size worker");
                break;
            }
            st.workers += 1;
        }
    }
}

fn enqueue(st: &mut State, path: PathBuf, prio: u8) {
    st.seq += 1;
    let seq = st.seq;
    st.queued.insert(path.clone(), seq);
    st.heap.push(Task { prio, seq, path });
}

fn key(m: &std::fs::Metadata) -> Key {
    (m.dev(), m.ino(), m.mtime().saturating_mul(1_000_000_000).saturating_add(m.mtime_nsec()))
}

fn worker(inner: Arc<Inner>) {
    super::usage::lower_thread_priority();
    loop {
        let (task, generation, base_remote, table) = {
            let mut st = inner.state.lock();
            let task = loop {
                match st.heap.pop() {
                    Some(t) if st.queued.get(&t.path) == Some(&t.seq) => {
                        st.queued.remove(&t.path);
                        break Some(t);
                    }
                    Some(_) => continue,
                    None => {
                        let r = inner.cv.wait_for(&mut st, IDLE_EXIT);
                        if r.timed_out() && st.heap.is_empty() {
                            break None;
                        }
                    }
                }
            };
            let Some(task) = task else {
                st.workers -= 1;
                return;
            };
            (task, st.generation, st.base_remote, st.mounts.clone())
        };
        let path = task.path;
        let result = |outcome, cached| FolderSizeResult { generation, path: path.clone(), outcome, cached };
        if !base_remote && mount_for_path(&path, &table).is_some_and(Mount::is_remote) {
            (inner.on_result)(result(FolderSizeOutcome::Skipped(SkipReason::RemoteVolume), false));
            continue;
        }
        let m = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                (inner.on_result)(result(FolderSizeOutcome::Failed(FsError::from_io(&e, &path)), false));
                continue;
            }
        };
        if !m.is_dir() {
            (inner.on_result)(result(FolderSizeOutcome::Skipped(SkipReason::NotAFolder), false));
            continue;
        }
        let k = key(&m);
        let hit = inner.state.lock().cache.get(&k).cloned();
        if let Some(t) = hit {
            (inner.on_result)(result(FolderSizeOutcome::Done(t), true));
            continue;
        }
        let flag = Arc::new(AtomicBool::new(false));
        {
            let mut st = inner.state.lock();
            if st.generation != generation {
                continue;
            }
            st.running.push((generation, flag.clone()));
        }
        let (totals, err) = calculate_sizes_sync(std::slice::from_ref(&path), &flag, &mut |_| {});
        let cancelled = flag.load(Ordering::Relaxed);
        {
            let mut st = inner.state.lock();
            st.running.retain(|(_, f)| !Arc::ptr_eq(f, &flag));
            if !cancelled && err.as_ref().is_none_or(|e| e.path != path) {
                st.cache.put(k, totals.clone());
            }
        }
        if cancelled {
            continue;
        }
        let outcome = match err {
            // The folder itself couldn't be listed.
            Some(e) if e.path == path => FolderSizeOutcome::Failed(e),
            _ => FolderSizeOutcome::Done(totals),
        };
        (inner.on_result)(result(outcome, false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn collect() -> (Arc<Mutex<Vec<FolderSizeResult>>>, impl Fn(FolderSizeResult) + Send + Sync + 'static) {
        let v: Arc<Mutex<Vec<FolderSizeResult>>> = Default::default();
        let v2 = v.clone();
        (v, move |r| v2.lock().push(r))
    }

    fn wait_for(v: &Mutex<Vec<FolderSizeResult>>, n: usize) {
        let t = Instant::now();
        while v.lock().len() < n {
            assert!(t.elapsed() < Duration::from_secs(20), "timed out: {:?}", v.lock());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn sizes_priority_cache_generation() {
        let t = tempfile::tempdir().expect("tmp");
        let base = t.path();
        let dirs: Vec<PathBuf> = (0..6).map(|i| base.join(format!("d{i}"))).collect();
        for (i, d) in dirs.iter().enumerate() {
            std::fs::create_dir(d).expect("mkdir");
            std::fs::write(d.join("f"), vec![0u8; 100 * (i + 1)]).expect("w");
        }
        std::fs::write(base.join("file"), b"x").expect("w");
        let (got, cb) = collect();
        let svc = FolderSizeService::new(cb);
        assert_eq!(svc.worker_count(), 0, "no threads before the first request");
        // Visible ones first, in order (one worker: strictly ordered).
        svc.request(1, base, vec![dirs[4].clone(), dirs[5].clone()], vec![dirs[0].clone(), dirs[1].clone(), base.join("file")]);
        wait_for(&got, 5);
        let order: Vec<PathBuf> = got.lock().iter().map(|r| r.path.clone()).collect();
        assert_eq!(&order[..2], &[dirs[4].clone(), dirs[5].clone()]);
        let r4 = got.lock().iter().find(|r| r.path == dirs[4]).cloned().expect("d4");
        assert!(matches!(&r4.outcome, FolderSizeOutcome::Done(t) if t.bytes == 500 && t.files == 1));
        assert!(got.lock().iter().any(|r| r.outcome == FolderSizeOutcome::Skipped(SkipReason::NotAFolder)));
        // Cache: by identity without I/O, and repeated requests are answered from it.
        let e = Entry::from_path(&dirs[4]).expect("entry");
        assert_eq!(svc.cached_entry(&e).map(|t| t.bytes), Some(500));
        got.lock().clear();
        svc.request(2, base, vec![dirs[4].clone()], vec![]);
        wait_for(&got, 1);
        assert!(got.lock()[0].cached && got.lock()[0].generation == 2);
        // Changing the folder's contents changes its mtime: no stale hit.
        std::fs::write(dirs[4].join("g"), vec![0u8; 50]).expect("w");
        got.lock().clear();
        svc.request(3, base, vec![dirs[4].clone()], vec![]);
        wait_for(&got, 1);
        assert!(matches!(&got.lock()[0].outcome, FolderSizeOutcome::Done(t) if t.bytes == 550));
        assert!(!got.lock()[0].cached);
        // Older generations are ignored.
        got.lock().clear();
        svc.request(2, base, vec![dirs[0].clone()], vec![]);
        std::thread::sleep(Duration::from_millis(100));
        assert!(got.lock().is_empty());
        // Workers go away when idle.
        let t0 = Instant::now();
        while svc.worker_count() > 0 {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn new_generation_cancels_queue() {
        let t = tempfile::tempdir().expect("tmp");
        let base = t.path();
        let many: Vec<PathBuf> = (0..50).map(|i| base.join(format!("d{i}"))).collect();
        for d in &many {
            std::fs::create_dir(d).expect("mkdir");
        }
        // The first result blocks the worker until generation 2 has been requested.
        let got: Arc<Mutex<Vec<FolderSizeResult>>> = Default::default();
        let gate = Arc::new(AtomicBool::new(false));
        let (g2, gate2) = (got.clone(), gate.clone());
        let svc = FolderSizeService::new(move |r| {
            g2.lock().push(r);
            while !gate2.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(1));
            }
        });
        svc.request(1, base, vec![], many.clone());
        wait_for(&got, 1);
        svc.request(2, base, vec![many[49].clone()], vec![]);
        gate.store(true, Ordering::Relaxed);
        let t0 = Instant::now();
        while !got.lock().iter().any(|r| r.generation == 2) {
            assert!(t0.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(50));
        let v = got.lock();
        assert_eq!(v.iter().filter(|r| r.generation == 1).count(), 1, "the rest of generation 1 was dropped");
        assert_eq!(v.len(), 2);
        drop(v);
        svc.cancel_all();
    }

    #[test]
    fn remote_volumes_are_skipped_unless_browsing_them() {
        let table = mounts();
        // Only checkable when a remote mount exists; otherwise check the local path is measured.
        let t = tempfile::tempdir().expect("tmp");
        let (got, cb) = collect();
        let svc = FolderSizeService::new(cb);
        svc.request(1, t.path(), vec![t.path().to_path_buf()], vec![]);
        wait_for(&got, 1);
        assert!(matches!(got.lock()[0].outcome, FolderSizeOutcome::Done(_)));
        if let Some(m) = table.iter().find(|m| m.is_remote()) {
            got.lock().clear();
            svc.request(2, t.path(), vec![m.mount_point.clone()], vec![]);
            wait_for(&got, 1);
            assert_eq!(got.lock()[0].outcome, FolderSizeOutcome::Skipped(SkipReason::RemoteVolume));
        }
    }
}
