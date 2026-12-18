//! Background indexing: a coordinator thread that owns the job queue and applies results to the
//! index, a pool of low-priority crawler threads that list directories in parallel, an inotify
//! watcher (with a watch budget and polling fallback) and periodic snapshot saving.
//!
//! Every change to the tree goes through one primitive: *list a directory and diff it against the
//! indexed children*. Initial crawls, startup reconciliation (only directories whose mtime
//! changed), inotify events, polling of unwatched folders and periodic refreshes all reduce to
//! jobs of that kind, which keeps the update logic small and uniform.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, select, unbounded};
use notify::{EventKind, RecursiveMode, Watcher};
use parking_lot::{Condvar, Mutex, RwLock};

use super::snapshot;
use super::{BuildCtx, Index, NONE, flags};
use crate::config::Config;
use crate::exclude::{IgnoreStack, Rules};
use crate::history::History;
use crate::sys::{self, Creds, FileType, RawEntry, os};

/// How changes are being followed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WatchMode {
    /// Not following changes.
    Off,
    /// Every indexed folder has an inotify watch.
    Inotify,
    /// Some folders are watched, the rest polled (watch budget exhausted).
    Mixed,
    /// Only polling.
    Polling,
}

/// Coarse indexer state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndexState {
    Disabled,
    /// Loading the snapshot.
    Loading,
    /// Crawling or reconciling.
    Scanning,
    Ready,
}

/// Snapshot of the indexer's progress.
#[derive(Clone, Debug)]
pub struct IndexStatus {
    pub state: IndexState,
    /// Indexed entries (files and folders, excluding roots).
    pub indexed: usize,
    pub folders: usize,
    /// Whether a crawl, reconciliation or refresh is running.
    pub scanning: bool,
    /// Directories queued or being listed.
    pub pending: usize,
    pub roots: Vec<PathBuf>,
    pub watch_mode: WatchMode,
    pub watched_folders: usize,
    pub paused: bool,
    /// The entry limit was reached; some files are not indexed.
    pub truncated: bool,
    pub memory_bytes: usize,
    /// When the index was last written to disk (Unix seconds).
    pub last_saved: Option<i64>,
    /// Duration of the last full crawl or reconciliation.
    pub last_scan: Option<Duration>,
    pub content: crate::content::ContentStatus,
}

pub(crate) enum Cmd {
    Fs(notify::Result<notify::Event>),
    Rescan { paths: Vec<PathBuf>, deep: bool },
    Refresh,
    RecordOpen(PathBuf),
    Save,
    Stop,
}

struct Job {
    dir: u32,
    serial: u32,
    path: PathBuf,
    deep: bool,
    root: bool,
    /// Only list when the directory's mtime differs from this.
    if_changed: Option<i64>,
    ignore: Option<Arc<IgnoreStack>>,
}

struct Child {
    e: RawEntry,
    private: bool,
}

enum ListResult {
    Unchanged,
    Failed(Option<i32>),
    Listed {
        me: RawEntry,
        children: Vec<Child>,
        ignore: Option<Arc<IgnoreStack>>,
    },
}

struct Listing {
    job: Job,
    result: ListResult,
}

/// State shared between the service, the coordinator and the crawlers.
pub(crate) struct Shared {
    pub index: RwLock<Index>,
    pub cfg: Config,
    pub rules: Rules,
    pub creds: Creds,
    pub stop: AtomicBool,
    pub paused: AtomicBool,
    pause_lock: Mutex<()>,
    pause_cv: Condvar,
    pub pending: AtomicUsize,
    pub scanning: AtomicBool,
    /// The index has been fully built at least once (snapshot loaded or first crawl finished).
    pub complete: AtomicBool,
    /// No queued work, no undelivered filesystem events.
    pub idle: AtomicBool,
    pub truncated: AtomicBool,
    pub state: Mutex<IndexState>,
    pub watch: Mutex<(WatchMode, usize)>,
    pub last_saved: Mutex<Option<i64>>,
    pub last_scan: Mutex<Option<Duration>>,
    pub history: Mutex<History>,
    /// Frecency boosts by node id (resolved from the history).
    pub frecency: RwLock<HashMap<u32, f32>>,
    pub waker: Box<dyn Fn() + Send + Sync>,
    pub cmd: Sender<Cmd>,
    pub content: crate::content::ContentShared,
}

impl Shared {
    pub(crate) fn new(cfg: Config, waker: Box<dyn Fn() + Send + Sync>, cmd: Sender<Cmd>) -> Shared {
        let rules = Rules::with_roots(&cfg.exclude, &cfg.index.resolved_roots());
        let history = History::load(&cfg.storage.history_path(), cfg.query.history_size);
        let content = crate::content::ContentShared::new(&cfg);
        Shared {
            index: RwLock::new(Index::new()),
            rules,
            creds: Creds::current(),
            stop: AtomicBool::new(false),
            paused: AtomicBool::new(false),
            pause_lock: Mutex::new(()),
            pause_cv: Condvar::new(),
            pending: AtomicUsize::new(0),
            scanning: AtomicBool::new(false),
            complete: AtomicBool::new(false),
            idle: AtomicBool::new(false),
            truncated: AtomicBool::new(false),
            state: Mutex::new(if cfg.index.enabled {
                IndexState::Loading
            } else {
                IndexState::Disabled
            }),
            watch: Mutex::new((WatchMode::Off, 0)),
            last_saved: Mutex::new(None),
            last_scan: Mutex::new(None),
            history: Mutex::new(history),
            frecency: RwLock::new(HashMap::new()),
            waker,
            cmd,
            content,
            cfg,
        }
    }

    pub(crate) fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
        if !p {
            let _g = self.pause_lock.lock();
            self.pause_cv.notify_all();
        }
    }

    /// Blocks while paused. Returns false when stopping.
    pub(crate) fn wait_unpaused(&self) -> bool {
        while self.paused.load(Ordering::Relaxed) && !self.stop.load(Ordering::Relaxed) {
            let mut g = self.pause_lock.lock();
            if self.paused.load(Ordering::Relaxed) {
                self.pause_cv.wait_for(&mut g, Duration::from_millis(250));
            }
        }
        !self.stop.load(Ordering::Relaxed)
    }

    pub(crate) fn wake_all(&self) {
        let _g = self.pause_lock.lock();
        self.pause_cv.notify_all();
    }

    pub(crate) fn config_hash(&self) -> u64 {
        let c = &self.cfg;
        let key = format!(
            "{:?}|{:?}|{}|{}|{:?}",
            c.index.resolved_roots(),
            c.exclude,
            c.index.cross_filesystems,
            c.index.respect_gitignore,
            sys::os(b"v1")
        );
        xxhash_rust::xxh3::xxh3_64(key.as_bytes())
    }

    pub(crate) fn status(&self) -> IndexStatus {
        let (indexed, folders, roots, memory) = {
            let ix = self.index.read();
            (
                ix.len(),
                ix.dir_count(),
                ix.roots().iter().map(|r| r.path.clone()).collect(),
                ix.memory_bytes(),
            )
        };
        let (watch_mode, watched_folders) = *self.watch.lock();
        IndexStatus {
            state: *self.state.lock(),
            indexed,
            folders,
            scanning: self.scanning.load(Ordering::Relaxed),
            pending: self.pending.load(Ordering::Relaxed),
            roots,
            watch_mode,
            watched_folders,
            paused: self.paused.load(Ordering::Relaxed),
            truncated: self.truncated.load(Ordering::Relaxed),
            memory_bytes: memory,
            last_saved: *self.last_saved.lock(),
            last_scan: *self.last_scan.lock(),
            content: self.content.status(),
        }
    }

    /// Re-resolves history paths to node ids and marks them in the index.
    pub(crate) fn resolve_frecency(&self) {
        if !self.cfg.query.frecency {
            return;
        }
        let entries = self.history.lock().boosts(sys::now());
        let mut ix = self.index.write();
        let old: Vec<u32> = self.frecency.read().keys().copied().collect();
        for id in old {
            if (id as usize) < ix.nodes.len() {
                ix.set_flag(id, flags::FRECENT, false);
            }
        }
        let mut map = HashMap::new();
        for (path, boost) in entries {
            if let Some(id) = ix.lookup(&path) {
                ix.set_flag(id, flags::FRECENT, true);
                map.insert(id, boost);
            }
        }
        drop(ix);
        *self.frecency.write() = map;
    }
}

/// Lists one directory (crawler thread).
fn list(shared: &Shared, job: &Job) -> ListResult {
    let me = match sys::stat(&job.path) {
        Ok(m) => m,
        Err(e) => return ListResult::Failed(e.raw_os_error()),
    };
    if me.ftype != FileType::Dir {
        return ListResult::Failed(Some(libc::ENOTDIR));
    }
    if let Some(m) = job.if_changed {
        if m == me.mtime {
            return ListResult::Unchanged;
        }
    }
    let entries = match sys::read_dir(&job.path, !job.root) {
        Ok(v) => v,
        Err(e) => return ListResult::Failed(e.raw_os_error()),
    };
    let rules = &shared.rules;
    let ignore = if shared.cfg.index.respect_gitignore {
        IgnoreStack::extend(
            job.ignore.clone(),
            &job.path,
            entries.iter().map(|e| e.name.as_slice()),
        )
    } else {
        None
    };
    if rules.is_cache_listing(entries.iter().map(|e| e.name.as_slice())) {
        return ListResult::Listed {
            me,
            children: Vec::new(),
            ignore,
        };
    }
    let has_cargo = rules.smart_defaults && entries.iter().any(|e| e.name == b"Cargo.toml");
    let mut children = Vec::with_capacity(entries.len());
    let mut child_path = job.path.clone();
    for e in entries {
        let is_dir = e.ftype == FileType::Dir;
        if has_cargo && is_dir && e.name == crate::config::CARGO_TARGET_DIR.as_bytes() {
            continue;
        }
        child_path.push(os(&e.name));
        let excluded = rules.is_excluded(&child_path, &e.name, is_dir)
            || ignore
                .as_ref()
                .map(|s| s.is_ignored(&child_path, is_dir))
                .unwrap_or(false);
        let private = !excluded && rules.is_private(&child_path);
        child_path.pop();
        if !excluded {
            children.push(Child { e, private });
        }
    }
    ListResult::Listed {
        me,
        children,
        ignore,
    }
}

fn crawler(shared: Arc<Shared>, jobs: Receiver<Job>, out: Sender<Listing>) {
    if shared.cfg.resources.low_priority {
        sys::lower_thread_priority();
    }
    let throttle = Duration::from_micros(shared.cfg.resources.throttle_us);
    while let Ok(job) = jobs.recv() {
        if shared.stop.load(Ordering::Relaxed) || !shared.wait_unpaused() {
            break;
        }
        let result = list(&shared, &job);
        if out.send(Listing { job, result }).is_err() {
            break;
        }
        if !throttle.is_zero() {
            std::thread::sleep(throttle);
        }
    }
}

/// Result of applying listings.
#[derive(Default)]
struct Outcome {
    jobs: Vec<Job>,
    watch: Vec<(u32, PathBuf)>,
    unwatch: Vec<PathBuf>,
    changed: bool,
}

struct Coordinator {
    shared: Arc<Shared>,
    jobs_tx: Sender<Job>,
    listings: Receiver<Listing>,
    cmds: Receiver<Cmd>,
    watcher: Option<notify::RecommendedWatcher>,
    watch_budget: usize,
    watched: usize,
    watch_queue: VecDeque<(u32, PathBuf)>,
    dirty_dirs: HashSet<PathBuf>,
    dirty_files: HashSet<PathBuf>,
    dirty_since: Option<Instant>,
    need_reconcile: bool,
    scan_started: Option<Instant>,
    bulk: bool,
    saved_generation: u64,
    last_save: Instant,
    last_poll: Instant,
    last_refresh: Instant,
}

impl Coordinator {
    fn ctx(&self) -> (Rules, Creds) {
        (self.shared.rules.clone(), self.shared.creds.clone())
    }

    fn send_job(&self, job: Job) {
        self.shared.pending.fetch_add(1, Ordering::SeqCst);
        if self.jobs_tx.send(job).is_err() {
            self.shared.pending.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn start_scan(&mut self) {
        if !self.shared.scanning.swap(true, Ordering::SeqCst) {
            self.scan_started = Some(Instant::now());
            *self.shared.state.lock() = IndexState::Scanning;
            (self.shared.waker)();
        }
    }

    /// Initial setup: load the snapshot or start a crawl.
    fn startup(&mut self) {
        let shared = self.shared.clone();
        let roots = shared.cfg.index.resolved_roots();
        let mut loaded = false;
        if shared.cfg.index.persist {
            let path = shared.cfg.storage.snapshot_path();
            match snapshot::load(&path, shared.config_hash()) {
                Ok((ix, saved_at)) => {
                    log::info!("search: loaded index snapshot ({} entries)", ix.len());
                    *shared.index.write() = ix;
                    *shared.last_saved.lock() = Some(saved_at);
                    self.saved_generation = shared.index.read().generation();
                    shared.complete.store(true, Ordering::SeqCst);
                    loaded = true;
                    let stale = shared.cfg.index.refresh_interval_secs > 0
                        && sys::now() - saved_at > shared.cfg.index.refresh_interval_secs as i64;
                    self.reconcile(stale);
                }
                Err(snapshot::LoadError::Missing) => {}
                Err(e) => log::info!("search: index snapshot not used: {e}"),
            }
        }
        if !loaded {
            let mut ix = shared.index.write();
            ix.begin_bulk();
            self.bulk = true;
            let mut jobs = Vec::new();
            for r in &roots {
                let Ok(st) = sys::stat(r) else {
                    log::info!("search: root {} is not available", r.display());
                    continue;
                };
                if st.ftype != FileType::Dir {
                    continue;
                }
                let id = ix.add_root(r, &st);
                let serial = ix.dir_info(id).map(|d| d.serial).unwrap_or(0);
                jobs.push(Job {
                    dir: id,
                    serial,
                    path: r.clone(),
                    deep: false,
                    root: true,
                    if_changed: None,
                    ignore: None,
                });
                self.watch_queue.push_back((id, r.clone()));
            }
            drop(ix);
            if !jobs.is_empty() {
                self.start_scan();
            }
            for j in jobs {
                self.send_job(j);
            }
        }
        shared.resolve_frecency();
        if !self.shared.scanning.load(Ordering::SeqCst) {
            *shared.state.lock() = IndexState::Ready;
        }
        (shared.waker)();
    }

    /// Queues a check (or full listing when `full`) of every indexed directory.
    fn reconcile(&mut self, full: bool) {
        let ix = self.shared.index.read();
        let mut dirs: Vec<(u8, u32)> = ix
            .nodes()
            .iter()
            .enumerate()
            .filter(|(_, n)| n.is_live() && n.is_dir() && !n.has(flags::MOUNT))
            .map(|(i, n)| (n.depth, i as u32))
            .collect();
        dirs.sort_unstable();
        let mut jobs = Vec::with_capacity(dirs.len());
        let watching = self.watcher.is_some();
        for (_, id) in dirs {
            let n = *ix.node(id);
            let Some(d) = ix.dir_info(id) else { continue };
            let path = ix.path(id);
            if watching && !n.has(flags::WATCHED) {
                self.watch_queue.push_back((id, path.clone()));
            }
            jobs.push(Job {
                dir: id,
                serial: d.serial,
                path,
                deep: false,
                root: n.has(flags::ROOT),
                if_changed: if full { None } else { Some(n.mtime) },
                ignore: None,
            });
        }
        drop(ix);
        if jobs.is_empty() {
            return;
        }
        self.start_scan();
        let gitignore = self.shared.cfg.index.respect_gitignore;
        for mut j in jobs {
            if gitignore {
                j.ignore = self.parent_ignore(j.dir);
            }
            self.send_job(j);
        }
    }

    fn parent_ignore(&self, dir: u32) -> Option<Arc<IgnoreStack>> {
        let mut ix = self.shared.index.write();
        let parent = ix.node(dir).parent;
        if parent == NONE {
            None
        } else {
            ix.ignore_stack(parent)
        }
    }

    /// Polls directories without a watch.
    fn poll_unwatched(&mut self) {
        let ix = self.shared.index.read();
        let mut jobs = Vec::new();
        for (i, n) in ix.nodes().iter().enumerate() {
            if !n.is_live() || !n.is_dir() || n.has(flags::WATCHED) || n.has(flags::MOUNT) {
                continue;
            }
            let id = i as u32;
            let Some(d) = ix.dir_info(id) else { continue };
            jobs.push(Job {
                dir: id,
                serial: d.serial,
                path: ix.path(id),
                deep: false,
                root: n.has(flags::ROOT),
                if_changed: Some(n.mtime),
                ignore: None,
            });
        }
        drop(ix);
        let gitignore = self.shared.cfg.index.respect_gitignore;
        for mut j in jobs {
            if gitignore {
                j.ignore = self.parent_ignore(j.dir);
            }
            self.send_job(j);
        }
    }

    /// Applies a batch of listings under one write lock.
    fn apply(&mut self, batch: Vec<Listing>) {
        let (rules, creds) = self.ctx();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut out = Outcome::default();
        let actx = ApplyCtx {
            build: ctx,
            max_entries: self.shared.cfg.index.max_entries as usize,
            cross: self.shared.cfg.index.cross_filesystems,
            gitignore: self.shared.cfg.index.respect_gitignore,
            truncated: &self.shared.truncated,
        };
        {
            let mut ix = self.shared.index.write();
            for l in batch {
                apply_one(&mut ix, l, &actx, &mut out);
            }
            if out.changed {
                ix.maybe_compact_names();
            }
        }
        self.after_apply(out);
    }

    fn after_apply(&mut self, out: Outcome) {
        for j in out.jobs {
            self.send_job(j);
        }
        if let Some(w) = self.watcher.as_mut() {
            for p in &out.unwatch {
                let _ = w.unwatch(p);
                self.watched = self.watched.saturating_sub(1);
            }
        }
        if self.watcher.is_some() {
            self.watch_queue.extend(out.watch);
        }
        if out.changed {
            self.shared.content.mark_dirty();
        }
    }

    /// Adds queued watches within the budget (a bounded number per call).
    fn drain_watch_queue(&mut self, max: usize) {
        if self.watcher.is_none() || self.watch_queue.is_empty() {
            return;
        }
        let mut done: Vec<(u32, PathBuf)> = Vec::new();
        let mut n = 0;
        while n < max {
            if self.watched >= self.watch_budget {
                break;
            }
            let Some((id, path)) = self.watch_queue.pop_front() else {
                break;
            };
            n += 1;
            let w = self.watcher.as_mut().unwrap();
            match w.watch(&path, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.watched += 1;
                    done.push((id, path));
                }
                Err(e) => {
                    let limit = matches!(&e.kind, notify::ErrorKind::MaxFilesWatch)
                        || matches!(&e.kind, notify::ErrorKind::Io(io) if io.raw_os_error() == Some(libc::ENOSPC));
                    if limit {
                        log::info!(
                            "search: inotify watch limit reached at {} folders; polling the rest",
                            self.watched
                        );
                        self.watch_budget = self.watched;
                        self.watch_queue.push_front((id, path));
                        break;
                    }
                }
            }
        }
        if !done.is_empty() {
            let mut ix = self.shared.index.write();
            for (id, path) in done {
                if (id as usize) < ix.nodes.len()
                    && ix.node(id).is_dir()
                    && ix.node(id).is_live()
                    && ix.path(id) == path
                {
                    ix.set_flag(id, flags::WATCHED, true);
                }
            }
        }
        self.update_watch_mode();
    }

    fn update_watch_mode(&self) {
        let dirs = self.shared.index.read().dir_count();
        let still_adding = !self.watch_queue.is_empty() && self.watched < self.watch_budget;
        let mode = if self.watcher.is_none() {
            if self.shared.cfg.index.watch {
                WatchMode::Polling
            } else {
                WatchMode::Off
            }
        } else if self.watched >= dirs || still_adding {
            WatchMode::Inotify
        } else if self.watched == 0 {
            WatchMode::Polling
        } else {
            WatchMode::Mixed
        };
        *self.shared.watch.lock() = (mode, self.watched);
    }

    fn on_fs_event(&mut self, ev: notify::Result<notify::Event>) {
        let ev = match ev {
            Ok(e) => e,
            Err(e) => {
                log::debug!("search: watcher error: {e}");
                self.need_reconcile = true;
                return;
            }
        };
        if ev.need_rescan() {
            self.need_reconcile = true;
        }
        let file_only = matches!(
            ev.kind,
            EventKind::Modify(notify::event::ModifyKind::Data(_))
                | EventKind::Modify(notify::event::ModifyKind::Metadata(_))
                | EventKind::Access(notify::event::AccessKind::Close(
                    notify::event::AccessMode::Write
                ))
        );
        if matches!(ev.kind, EventKind::Access(_)) && !file_only {
            return;
        }
        for p in ev.paths {
            if file_only {
                self.dirty_files.insert(p);
            } else {
                if let Some(parent) = p.parent() {
                    self.dirty_dirs.insert(parent.to_path_buf());
                }
                // The path itself may be a watched directory that was deleted or moved.
                self.dirty_files.insert(p);
            }
        }
        if self.dirty_since.is_none() {
            self.dirty_since = Some(Instant::now());
        }
        self.shared.idle.store(false, Ordering::SeqCst);
    }

    /// Turns accumulated events into metadata updates and directory rescans.
    fn flush_dirty(&mut self) {
        self.dirty_since = None;
        let files: Vec<PathBuf> = self.dirty_files.drain().collect();
        let mut dirs: Vec<PathBuf> = self.dirty_dirs.drain().collect();
        let (rules, creds) = self.ctx();
        let ctx = BuildCtx {
            rules: &rules,
            creds: &creds,
        };
        let mut changed = false;
        {
            let mut ix = self.shared.index.write();
            for f in files {
                match (ix.lookup(&f), sys::stat(&f)) {
                    (Some(id), Ok(st)) => {
                        let n = *ix.node(id);
                        let same_type = n.is_dir() == (st.ftype == FileType::Dir);
                        if same_type && !n.has(flags::ROOT) {
                            changed |= ix.update(id, &st, &ctx);
                        } else if let Some(p) = f.parent() {
                            dirs.push(p.to_path_buf());
                        }
                    }
                    (Some(_), Err(_)) | (None, _) => {
                        if let Some(p) = f.parent() {
                            dirs.push(p.to_path_buf());
                        }
                    }
                }
            }
        }
        if changed {
            self.shared.content.mark_dirty();
        }
        dirs.sort();
        dirs.dedup();
        self.rescan_paths(&dirs, false);
    }

    /// Lists the given directories (or their nearest indexed ancestors) again.
    fn rescan_paths(&mut self, paths: &[PathBuf], deep: bool) {
        let mut jobs = Vec::new();
        {
            let mut ix = self.shared.index.write();
            let mut seen = HashSet::new();
            for p in paths {
                let mut cur = p.as_path();
                let id = loop {
                    if let Some(id) = ix.lookup(cur) {
                        break Some(id);
                    }
                    match cur.parent() {
                        Some(par) if ix.covers(par) => cur = par,
                        _ => break None,
                    }
                };
                let Some(mut id) = id else { continue };
                if !ix.node(id).is_dir() {
                    id = ix.node(id).parent;
                    if id == NONE {
                        continue;
                    }
                }
                if !seen.insert(id) {
                    continue;
                }
                let n = *ix.node(id);
                let Some(d) = ix.dir_info(id) else { continue };
                let serial = d.serial;
                let ignore = if self.shared.cfg.index.respect_gitignore && n.parent != NONE {
                    ix.ignore_stack(n.parent)
                } else {
                    None
                };
                jobs.push(Job {
                    dir: id,
                    serial,
                    path: ix.path(id),
                    deep,
                    root: n.has(flags::ROOT),
                    if_changed: None,
                    ignore,
                });
            }
        }
        if deep && !jobs.is_empty() {
            self.start_scan();
        }
        for j in jobs {
            self.send_job(j);
        }
    }

    fn maybe_save(&mut self, force: bool) {
        if !self.shared.cfg.index.persist {
            return;
        }
        let ix = self.shared.index.read();
        let generation = ix.generation();
        if generation == self.saved_generation || (ix.roots().is_empty() && ix.is_empty()) {
            return;
        }
        if !force
            && self.last_save.elapsed()
                < Duration::from_secs(self.shared.cfg.index.snapshot_interval_secs)
        {
            return;
        }
        let data = ix.snapshot_data();
        drop(ix);
        let path = self.shared.cfg.storage.snapshot_path();
        match snapshot::save(&path, &data, self.shared.config_hash()) {
            Ok(()) => {
                self.saved_generation = generation;
                *self.shared.last_saved.lock() = Some(sys::now());
            }
            Err(e) => log::warn!("search: could not save the index: {e}"),
        }
        self.last_save = Instant::now();
    }

    fn on_scan_finished(&mut self) {
        if self.bulk {
            self.shared.index.write().end_bulk();
            self.bulk = false;
        }
        if let Some(t) = self.scan_started.take() {
            *self.shared.last_scan.lock() = Some(t.elapsed());
        }
        self.shared.scanning.store(false, Ordering::SeqCst);
        self.shared.complete.store(true, Ordering::SeqCst);
        *self.shared.state.lock() = IndexState::Ready;
        self.shared.resolve_frecency();
        self.shared.content.mark_dirty();
        self.maybe_save(true);
        (self.shared.waker)();
    }

    fn run(mut self) {
        if self.shared.cfg.resources.low_priority {
            sys::lower_thread_priority();
        }
        self.startup();
        let tick = crossbeam_channel::tick(Duration::from_millis(100));
        let mut last_wake = Instant::now();
        loop {
            select! {
                recv(self.listings) -> l => {
                    let Ok(first) = l else { break };
                    let mut batch = vec![first];
                    let started = Instant::now();
                    while batch.len() < 512 && started.elapsed() < Duration::from_millis(20) {
                        match self.listings.try_recv() {
                            Ok(l) => batch.push(l),
                            Err(_) => break,
                        }
                    }
                    let n = batch.len();
                    self.apply(batch);
                    self.shared.pending.fetch_sub(n, Ordering::SeqCst);
                    if last_wake.elapsed() > Duration::from_millis(250) {
                        last_wake = Instant::now();
                        (self.shared.waker)();
                    }
                }
                recv(self.cmds) -> c => {
                    match c {
                        Ok(Cmd::Fs(ev)) => self.on_fs_event(ev),
                        Ok(Cmd::Rescan { paths, deep }) => self.rescan_paths(&paths, deep),
                        Ok(Cmd::Refresh) => self.reconcile(true),
                        Ok(Cmd::RecordOpen(p)) => {
                            let path = self.shared.cfg.storage.history_path();
                            {
                                let mut h = self.shared.history.lock();
                                h.record(&p, sys::now());
                                if let Err(e) = h.save(&path) {
                                    log::warn!("search: could not save open history: {e}");
                                }
                            }
                            self.shared.resolve_frecency();
                        }
                        Ok(Cmd::Save) => self.maybe_save(true),
                        Ok(Cmd::Stop) | Err(_) => break,
                    }
                }
                recv(tick) -> _ => {}
            }
            if self.shared.stop.load(Ordering::Relaxed) {
                break;
            }
            // Debounced event processing.
            if let Some(t) = self.dirty_since {
                if t.elapsed() >= Duration::from_millis(120) {
                    self.flush_dirty();
                }
            }
            if self.need_reconcile && self.shared.pending.load(Ordering::SeqCst) == 0 {
                self.need_reconcile = false;
                self.reconcile(false);
            }
            self.drain_watch_queue(2000);
            let pending = self.shared.pending.load(Ordering::SeqCst);
            if pending == 0 && self.shared.scanning.load(Ordering::SeqCst) {
                self.on_scan_finished();
            }
            let poll = Duration::from_secs(self.shared.cfg.index.poll_interval_secs.max(1));
            if pending == 0 && self.shared.cfg.index.watch && self.last_poll.elapsed() >= poll {
                self.last_poll = Instant::now();
                if self.watcher.is_none() || self.watched < self.shared.index.read().dir_count() {
                    self.poll_unwatched();
                }
            }
            let refresh = self.shared.cfg.index.refresh_interval_secs;
            if refresh > 0
                && pending == 0
                && self.last_refresh.elapsed() >= Duration::from_secs(refresh)
            {
                self.last_refresh = Instant::now();
                self.reconcile(true);
            }
            if pending == 0 {
                self.maybe_save(false);
            }
            let idle = pending == 0
                && self.dirty_since.is_none()
                && self.cmds.is_empty()
                && !self.need_reconcile;
            self.shared.idle.store(idle, Ordering::SeqCst);
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake_all();
        self.maybe_save(true);
    }
}

struct ApplyCtx<'a> {
    build: BuildCtx<'a>,
    max_entries: usize,
    cross: bool,
    gitignore: bool,
    truncated: &'a AtomicBool,
}

fn apply_one(ix: &mut Index, l: Listing, a: &ApplyCtx, out: &mut Outcome) {
    let ctx = &a.build;
    let (max_entries, cross) = (a.max_entries, a.cross);
    let job = l.job;
    // Stale job: directory removed (and maybe its slot reused) since the job was queued.
    let Some(info) = ix.dir_info(job.dir) else {
        return;
    };
    if info.serial != job.serial {
        return;
    }
    let dir_dev = info.dev;
    match l.result {
        ListResult::Unchanged => {}
        ListResult::Failed(errno) => {
            let n = *ix.node(job.dir);
            if matches!(errno, Some(libc::ENOENT) | Some(libc::ENOTDIR)) && !n.has(flags::ROOT) {
                // Gone: let the parent's listing decide (it will remove the node).
                let parent = n.parent;
                if let Some(pd) = ix.dir_info(parent) {
                    let serial = pd.serial;
                    let pn = *ix.node(parent);
                    let mut pp = job.path.clone();
                    pp.pop();
                    let ignore = if a.gitignore && pn.parent != NONE {
                        ix.ignore_stack(pn.parent)
                    } else {
                        None
                    };
                    out.jobs.push(Job {
                        dir: parent,
                        serial,
                        path: pp,
                        deep: false,
                        root: pn.has(flags::ROOT),
                        if_changed: None,
                        ignore,
                    });
                }
            } else if !n.has(flags::UNREADABLE) {
                // Permission denied and similar: keep the folder, drop what we knew of its contents.
                let kids = ix.children(job.dir).to_vec();
                for k in kids {
                    ix.remove(k, &mut out.unwatch);
                }
                ix.set_flag(job.dir, flags::UNREADABLE, true);
                out.changed = true;
            }
        }
        ListResult::Listed {
            me,
            children,
            ignore,
        } => {
            let n = *ix.node(job.dir);
            if !n.has(flags::ROOT) {
                out.changed |= ix.update(job.dir, &me, ctx);
            } else if n.mtime != me.mtime {
                let node = &mut ix.nodes[job.dir as usize];
                node.mtime = me.mtime;
            }
            ix.set_flag(job.dir, flags::UNREADABLE, false);
            let mut dir_dev = dir_dev;
            if let Some(d) = ix.dir_info_mut(job.dir) {
                d.ignore = ignore.clone();
                d.ignore_ready = true;
                if me.dev != 0 {
                    d.dev = me.dev;
                    dir_dev = me.dev;
                }
            }
            // Existing children by name hash.
            let existing: Vec<u32> = ix.children(job.dir).to_vec();
            let mut by_hash: HashMap<u64, Vec<usize>> = HashMap::with_capacity(existing.len());
            for (i, &c) in existing.iter().enumerate() {
                by_hash
                    .entry(xxhash_rust::xxh3::xxh3_64(ix.name(c)))
                    .or_default()
                    .push(i);
            }
            let mut seen = vec![false; existing.len()];
            for ch in children {
                let e = &ch.e;
                let is_dir = e.ftype == FileType::Dir;
                let mut found = None;
                if !existing.is_empty() {
                    if let Some(cands) = by_hash.get(&xxhash_rust::xxh3::xxh3_64(&e.name)) {
                        for &i in cands {
                            if !seen[i] && ix.name(existing[i]) == e.name.as_slice() {
                                found = Some(i);
                                break;
                            }
                        }
                    }
                }
                if let Some(i) = found {
                    let id = existing[i];
                    let old = *ix.node(id);
                    let old_symlink = old.has(flags::SYMLINK);
                    if old.is_dir() == is_dir && old_symlink == (e.ftype == FileType::Symlink) {
                        seen[i] = true;
                        let mtime_changed = old.mtime != e.mtime;
                        out.changed |= ix.update(id, e, ctx);
                        if is_dir && !old.has(flags::MOUNT) && (job.deep || mtime_changed) {
                            if let Some(d) = ix.dir_info(id) {
                                let mut p = job.path.clone();
                                p.push(os(&e.name));
                                out.jobs.push(Job {
                                    dir: id,
                                    serial: d.serial,
                                    path: p,
                                    deep: job.deep,
                                    root: false,
                                    if_changed: None,
                                    ignore: ignore.clone(),
                                });
                            }
                        }
                        continue;
                    }
                    // Type changed: replace.
                }
                if ix.len() >= max_entries {
                    a.truncated.store(true, Ordering::Relaxed);
                    continue;
                }
                let mount = is_dir && e.dev != 0 && dir_dev != 0 && e.dev != dir_dev;
                let id = ix.insert(job.dir, e, ctx, ch.private, mount && !cross);
                out.changed = true;
                if is_dir {
                    let mut p = job.path.clone();
                    p.push(os(&e.name));
                    out.watch.push((id, p.clone()));
                    if !mount || cross {
                        let d = ix.dir_info(id).unwrap();
                        out.jobs.push(Job {
                            dir: id,
                            serial: d.serial,
                            path: p,
                            deep: false,
                            root: false,
                            if_changed: None,
                            ignore: ignore.clone(),
                        });
                    }
                }
            }
            for (i, &c) in existing.iter().enumerate() {
                if !seen[i] {
                    ix.remove(c, &mut out.unwatch);
                    out.changed = true;
                }
            }
        }
    }
}

/// Handle to the running engine threads.
pub(crate) struct Engine {
    pub coordinator: Option<std::thread::JoinHandle<()>>,
    pub crawlers: Vec<std::thread::JoinHandle<()>>,
}

impl Engine {
    pub(crate) fn start(shared: Arc<Shared>, cmds: Receiver<Cmd>) -> Engine {
        let (jobs_tx, jobs_rx) = unbounded::<Job>();
        let (list_tx, list_rx) = unbounded::<Listing>();
        let n = shared.cfg.resources.crawl_threads();
        let mut crawlers = Vec::new();
        for i in 0..n {
            let s = shared.clone();
            let rx = jobs_rx.clone();
            let tx = list_tx.clone();
            crawlers.push(
                std::thread::Builder::new()
                    .name(format!("search-crawl-{i}"))
                    .spawn(move || crawler(s, rx, tx))
                    .expect("spawn crawler"),
            );
        }
        drop(list_tx);
        let watcher = if shared.cfg.index.watch {
            let tx = shared.cmd.clone();
            match notify::recommended_watcher(move |ev| {
                let _ = tx.send(Cmd::Fs(ev));
            }) {
                Ok(w) => Some(w),
                Err(e) => {
                    log::info!("search: inotify unavailable ({e}); polling for changes");
                    None
                }
            }
        } else {
            None
        };
        let system = sys::max_user_watches().unwrap_or(8192) as usize;
        let cfg_max = shared.cfg.index.max_watches as usize;
        let watch_budget = if cfg_max > 0 {
            cfg_max.min(system)
        } else {
            system / 2
        };
        let now = Instant::now();
        let coord = Coordinator {
            shared: shared.clone(),
            jobs_tx,
            listings: list_rx,
            cmds,
            watcher,
            watch_budget,
            watched: 0,
            watch_queue: VecDeque::new(),
            dirty_dirs: HashSet::new(),
            dirty_files: HashSet::new(),
            dirty_since: None,
            need_reconcile: false,
            scan_started: None,
            bulk: false,
            saved_generation: 0,
            last_save: now,
            last_poll: now,
            last_refresh: now,
        };
        let coordinator = std::thread::Builder::new()
            .name("search-index".into())
            .spawn(move || coord.run())
            .expect("spawn indexer");
        Engine {
            coordinator: Some(coordinator),
            crawlers,
        }
    }

    pub(crate) fn stop(&mut self, shared: &Shared) {
        shared.stop.store(true, Ordering::SeqCst);
        shared.wake_all();
        let _ = shared.cmd.send(Cmd::Stop);
        if let Some(c) = self.coordinator.take() {
            let _ = c.join();
        }
        for c in self.crawlers.drain(..) {
            let _ = c.join();
        }
    }
}
