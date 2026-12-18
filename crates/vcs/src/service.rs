//! `StatusService`: debounced, cancellable status runs on worker threads.
//!
//! One runner thread exists per repository only while that repository has work; an idle service
//! owns no threads. Runs for one repository are serialised and coalesced: all subscribed folders
//! of a repository are answered by a single `git status` with one pathspec per folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::StatusConfig;
use crate::discover::RepoInfo;
use crate::git::{self, FolderRequest, StatusError};
use crate::status::{FolderStatus, Unavailable};

/// A result delivered to the service callback.
#[derive(Clone, Debug)]
pub struct StatusUpdate {
    pub repo: RepoInfo,
    /// The folder exactly as passed to [`StatusService::subscribe`].
    pub folder: PathBuf,
    /// The newest generation this result reflects: every [`StatusService::invalidate`] that
    /// returned a value `<= generation` happened before git started. Results arrive in
    /// generation order per repository; a caller only needs to drop results for folders it no
    /// longer shows (the service already drops results for released subscriptions).
    pub generation: u64,
    pub outcome: Result<FolderStatus, Unavailable>,
    /// Wall time of the git run(s) behind this result (zero when answered from a cooldown).
    pub elapsed: Duration,
}

type Callback = Box<dyn Fn(StatusUpdate) + Send + 'static>;

struct FolderEntry {
    rel: PathBuf,
    refs: usize,
    delivered: bool,
}

struct RepoState {
    repo: RepoInfo,
    folders: HashMap<PathBuf, FolderEntry>,
    generation: u64,
    dirty: bool,
    running: bool,
    /// Earliest start of the next run (throttle).
    next_allowed: Option<Instant>,
    cooldown_until: Option<Instant>,
    cancel: Arc<AtomicBool>,
}

struct Shared {
    config: StatusConfig,
    git: Option<PathBuf>,
    callback: Mutex<Callback>,
    repos: Mutex<HashMap<PathBuf, RepoState>>,
    wake: Condvar,
    generation: AtomicU64,
    shutdown: AtomicBool,
}

impl Shared {
    fn repos(&self) -> MutexGuard<'_, HashMap<PathBuf, RepoState>> {
        self.repos.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn deliver(&self, update: StatusUpdate) {
        let cb = self.callback.lock().unwrap_or_else(|e| e.into_inner());
        cb(update);
    }

    fn next_generation(&self) -> u64 {
        self.generation.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// Sets the shutdown flag when the last [`StatusService`] clone is dropped.
struct Owner(Arc<Shared>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.shutdown.store(true, Ordering::SeqCst);
        for rs in self.0.repos().values() {
            rs.cancel.store(true, Ordering::SeqCst);
        }
        self.0.wake.notify_all();
    }
}

/// Git status for folder views. Cloning shares the service; dropping the last clone stops all
/// runs (killing any git process in flight) and makes outstanding [`Subscription`]s inert.
#[derive(Clone)]
pub struct StatusService {
    owner: Arc<Owner>,
}

/// Interest in one folder's status. Results keep arriving (after every invalidation) until
/// this is dropped. Several subscriptions to the same folder share one result stream: the
/// callback is invoked once per result, not once per subscription (a new subscription to an
/// already-subscribed folder triggers a fresh run, so its owner gets a result too).
pub struct Subscription {
    shared: Arc<Shared>,
    key: PathBuf,
    folder: PathBuf,
    repo: RepoInfo,
}

impl StatusService {
    /// Creates the service. `on_update` is called on worker threads (never on the caller's
    /// thread, never with internal locks held); forward the update to your event loop. Calls are
    /// serialised. No thread is started until the first subscription.
    pub fn new(config: StatusConfig, on_update: impl Fn(StatusUpdate) + Send + 'static) -> Self {
        let git = git::resolve(&config);
        let shared = Arc::new(Shared {
            config,
            git,
            callback: Mutex::new(Box::new(on_update)),
            repos: Mutex::new(HashMap::new()),
            wake: Condvar::new(),
            generation: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
        });
        StatusService {
            owner: Arc::new(Owner(shared)),
        }
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.owner.0
    }

    /// Whether a `git` executable was found when the service was created. When `false`, every
    /// method is a no-op returning `None`, and the UI should hide Git features.
    pub fn is_available(&self) -> bool {
        self.shared().git.is_some()
    }

    /// The configuration the service runs with.
    pub fn config(&self) -> &StatusConfig {
        &self.shared().config
    }

    /// Starts reporting the status of `folder` (an absolute path inside `repo`'s work tree; a
    /// path reached through a symlink is resolved). A first result is scheduled at once
    /// (subject to the per-repository throttle). Returns `None` when git is missing or the
    /// folder is not inside the work tree.
    pub fn subscribe(&self, repo: &RepoInfo, folder: &Path) -> Option<Subscription> {
        let shared = self.shared();
        shared.git.as_ref()?;
        let rel = repo.relative_path(folder).or_else(|| {
            std::fs::canonicalize(folder)
                .ok()
                .and_then(|c| repo.relative_path(&c))
        })?;
        let key = repo.git_dir().to_path_buf();
        let generation = shared.next_generation();
        let mut repos = shared.repos();
        let rs = repos.entry(key.clone()).or_insert_with(|| RepoState {
            repo: repo.clone(),
            folders: HashMap::new(),
            generation: 0,
            dirty: false,
            running: false,
            next_allowed: None,
            cooldown_until: None,
            cancel: Arc::new(AtomicBool::new(false)),
        });
        let entry = rs
            .folders
            .entry(folder.to_path_buf())
            .or_insert(FolderEntry {
                rel,
                refs: 0,
                delivered: false,
            });
        entry.refs += 1;
        entry.delivered = false;
        rs.cancel.store(false, Ordering::SeqCst);
        // Always run, even for a folder that is already subscribed: the new subscriber has not
        // seen a result yet.
        rs.generation = generation;
        rs.dirty = true;
        let spawn = !rs.running;
        rs.running = true;
        drop(repos);
        if spawn {
            spawn_runner(shared.clone(), key.clone());
        } else {
            shared.wake.notify_all();
        }
        Some(Subscription {
            shared: shared.clone(),
            key,
            folder: folder.to_path_buf(),
            repo: repo.clone(),
        })
    }

    /// Marks `repo`'s status as stale (call on fs-watch events in shown folders, on events from
    /// [`RepoInfo::watch_dirs`], or when the window gains focus). Runs are coalesced to at most
    /// one per [`StatusConfig::min_interval`] per repository. Returns the generation that a
    /// later result must reach to include this change, or `None` if nothing is subscribed in
    /// `repo` (or git is missing).
    pub fn invalidate(&self, repo: &RepoInfo) -> Option<u64> {
        invalidate_key(self.shared(), repo.git_dir())
    }

    /// [`invalidate`](Self::invalidate) for every repository with subscriptions (window focus).
    pub fn invalidate_all(&self) {
        let keys: Vec<PathBuf> = self.shared().repos().keys().cloned().collect();
        for k in keys {
            invalidate_key(self.shared(), &k);
        }
    }
}

fn invalidate_key(shared: &Arc<Shared>, key: &Path) -> Option<u64> {
    shared.git.as_ref()?;
    let generation = shared.next_generation();
    let mut repos = shared.repos();
    let rs = repos.get_mut(key)?;
    if rs.folders.is_empty() {
        return None;
    }
    rs.generation = generation;
    rs.dirty = true;
    let spawn = !rs.running;
    rs.running = true;
    drop(repos);
    if spawn {
        spawn_runner(shared.clone(), key.to_path_buf());
    }
    Some(generation)
}

impl Subscription {
    pub fn folder(&self) -> &Path {
        &self.folder
    }

    pub fn repo(&self) -> &RepoInfo {
        &self.repo
    }

    /// Same as [`StatusService::invalidate`] for this subscription's repository.
    pub fn invalidate(&self) -> Option<u64> {
        if self.shared.shutdown.load(Ordering::SeqCst) {
            return None;
        }
        invalidate_key(&self.shared, &self.key)
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut repos = self.shared.repos();
        let Some(rs) = repos.get_mut(&self.key) else {
            return;
        };
        if let Some(entry) = rs.folders.get_mut(&self.folder) {
            entry.refs -= 1;
            if entry.refs == 0 {
                rs.folders.remove(&self.folder);
            }
        }
        if rs.folders.is_empty() {
            rs.cancel.store(true, Ordering::SeqCst);
            if !rs.running {
                repos.remove(&self.key);
            }
        }
        drop(repos);
        self.shared.wake.notify_all();
    }
}

fn spawn_runner(shared: Arc<Shared>, key: PathBuf) {
    let spawned = std::thread::Builder::new()
        .name("vcs-status".into())
        .spawn({
            let shared = shared.clone();
            let key = key.clone();
            move || runner(shared, key)
        });
    if let Err(e) = spawned {
        log::warn!("vcs: cannot start status worker: {e}");
        if let Some(rs) = shared.repos().get_mut(&key) {
            rs.running = false;
        }
    }
}

/// The per-repository worker loop: wait for the throttle slot, run, deliver, repeat while dirty.
fn runner(shared: Arc<Shared>, key: PathBuf) {
    if shared.config.idle_priority {
        git::lower_thread_priority();
    }
    let git_program = shared.git.clone().expect("runner started without git");
    loop {
        // Wait phase.
        let (repo, requests, generation, cancel) = {
            let mut repos = shared.repos();
            loop {
                let Some(rs) = repos.get_mut(&key) else {
                    return;
                };
                if shared.shutdown.load(Ordering::SeqCst) || rs.folders.is_empty() {
                    repos.remove(&key);
                    return;
                }
                if !rs.dirty {
                    rs.running = false;
                    return;
                }
                let now = Instant::now();
                let cooling = rs.cooldown_until.filter(|&t| t > now);
                if cooling.is_some() {
                    // Answer new folders right away instead of making them wait out the cooldown.
                    let pending: Vec<(PathBuf, u64)> = rs
                        .folders
                        .iter_mut()
                        .filter(|(_, e)| !e.delivered)
                        .map(|(f, e)| {
                            e.delivered = true;
                            (f.clone(), rs.generation)
                        })
                        .collect();
                    if !pending.is_empty() {
                        let repo = rs.repo.clone();
                        drop(repos);
                        for (folder, generation) in pending {
                            shared.deliver(StatusUpdate {
                                repo: repo.clone(),
                                folder,
                                generation,
                                outcome: Err(Unavailable::TimedOut {
                                    budget: shared.config.time_budget,
                                }),
                                elapsed: Duration::ZERO,
                            });
                        }
                        repos = shared.repos();
                        continue;
                    }
                }
                let start_at = [rs.next_allowed, cooling].into_iter().flatten().max();
                match start_at {
                    Some(t) if t > now => {
                        repos = shared
                            .wake
                            .wait_timeout(repos, t - now)
                            .unwrap_or_else(|e| e.into_inner())
                            .0;
                    }
                    _ => {
                        rs.dirty = false;
                        let requests: Vec<FolderRequest> = rs
                            .folders
                            .iter()
                            .map(|(f, e)| FolderRequest {
                                folder: f.clone(),
                                rel: e.rel.clone(),
                            })
                            .collect();
                        break (rs.repo.clone(), requests, rs.generation, rs.cancel.clone());
                    }
                }
            }
        };

        // Run phase (no locks held).
        let started = Instant::now();
        let result = git::status(&git_program, &repo, &requests, &shared.config, &cancel);
        let elapsed = started.elapsed();

        // Deliver phase.
        let mut repos = shared.repos();
        let Some(rs) = repos.get_mut(&key) else {
            return;
        };
        // Throttle: at least `min_interval` between starts, and at least as long idle as the last
        // run took (git never uses more than ~50% of a core on a repository that keeps changing).
        rs.next_allowed =
            Some((started + shared.config.min_interval).max(Instant::now() + elapsed));
        let outcomes: Vec<Result<FolderStatus, Unavailable>> = match result {
            Err(StatusError::Cancelled) => {
                rs.dirty = true; // whatever was asked is still unanswered
                continue;
            }
            Err(StatusError::GitMissing) => {
                // git disappeared after startup: stop quietly, as if it had never been there.
                rs.running = false;
                rs.dirty = false;
                return;
            }
            Err(StatusError::Unavailable(u)) => {
                if matches!(u, Unavailable::TimedOut { .. }) {
                    rs.cooldown_until = Some(Instant::now() + shared.config.timeout_cooldown);
                }
                requests.iter().map(|_| Err(u.clone())).collect()
            }
            Ok(list) => {
                rs.cooldown_until = None;
                list.into_iter().map(Ok).collect()
            }
        };
        let mut updates = Vec::new();
        for (req, outcome) in requests.into_iter().zip(outcomes) {
            // Drop results for folders released while git ran.
            let Some(entry) = rs.folders.get_mut(&req.folder) else {
                continue;
            };
            entry.delivered = true;
            updates.push(StatusUpdate {
                repo: repo.clone(),
                folder: req.folder,
                generation,
                outcome,
                elapsed,
            });
        }
        drop(repos);
        if shared.shutdown.load(Ordering::SeqCst) {
            return;
        }
        for u in updates {
            shared.deliver(u);
        }
    }
}

/// Runs status for one folder on the calling thread (blocking for up to
/// [`StatusConfig::time_budget`]). For tests, benchmarks and one-off checks from a worker; views
/// should use [`StatusService`].
pub fn status_blocking(
    repo: &RepoInfo,
    folder: &Path,
    config: &StatusConfig,
) -> Result<FolderStatus, Unavailable> {
    let git_program = git::resolve(config).ok_or(Unavailable::GitMissing)?;
    let rel = repo
        .relative_path(folder)
        .or_else(|| {
            std::fs::canonicalize(folder)
                .ok()
                .and_then(|c| repo.relative_path(&c))
        })
        .ok_or(Unavailable::OutsideWorkTree)?;
    let req = [FolderRequest {
        folder: folder.to_path_buf(),
        rel,
    }];
    match git::status(&git_program, repo, &req, config, &AtomicBool::new(false)) {
        Ok(mut v) => Ok(v.remove(0)),
        Err(StatusError::Unavailable(u)) => Err(u),
        Err(StatusError::GitMissing) => Err(Unavailable::GitMissing),
        Err(StatusError::Cancelled) => unreachable!("never cancelled"),
    }
}
