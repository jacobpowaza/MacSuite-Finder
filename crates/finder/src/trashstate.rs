//! Whether the Trash has items, and the mount table, cached app-wide so drawing code and menus
//! never touch the disk.
//!
//! Counting the Trash reads every trash folder, including those on other volumes (which can be
//! slow network mounts), so it never runs on the UI thread. One worker thread refreshes the state
//! at startup, when a trash `files/` folder changes (inotify), after jobs that touch the Trash
//! (`refresh`) and on volume events, then posts `AppMsg::TrashState` when anything changed. With
//! nothing happening it sleeps in a blocking receive: no polling, no idle cost.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};
use platform::{Waker, WindowId};

use crate::browser::AppMsg;

/// Events arriving together (a job trashing many items) are folded into one recount.
const SETTLE: Duration = Duration::from_millis(120);
const MAX_SETTLE: Duration = Duration::from_secs(1);
/// How long a count stays trustworthy when some trash folder could not be watched.
const UNWATCHED_TTL: Duration = Duration::from_secs(2);

#[derive(Default)]
struct State {
    /// Items in all trash folders; None until the first count finished.
    count: Option<usize>,
    mounts: Arc<Vec<fsx::Mount>>,
    at: Option<Instant>,
    /// A change was reported (or a recount asked for) and the recount has not finished.
    pending: bool,
    /// Every trash folder is watched, so the count stays current between recounts.
    watched: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static TX: OnceLock<Mutex<Sender<Msg>>> = OnceLock::new();

enum Msg {
    /// Recount; the windows listed asked for Empty Trash and wait for the true count.
    Refresh(Option<WindowId>),
    /// A watched trash folder changed.
    Changed,
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(State::default))
}

/// Start the worker and count the Trash for the first time.
pub fn start(waker: Waker) {
    let (tx, rx) = channel();
    if TX.set(Mutex::new(tx.clone())).is_err() {
        return;
    }
    let spawned = std::thread::Builder::new().name("trash-state".into()).spawn(move || run(rx, tx, waker));
    if let Err(e) = spawned {
        log::warn!("cannot start the trash state worker: {e}");
        return;
    }
    refresh(None);
}

/// Recount the Trash and re-read the mount table on the worker (jobs that touched the Trash,
/// volume events). With `then`, that window gets `AppMsg::TrashState` back even when nothing
/// changed, to finish an Empty Trash with the true count.
pub fn refresh(then: Option<WindowId>) {
    with(|s| s.pending = true);
    if let Some(tx) = TX.get() {
        let _ = tx.lock().unwrap_or_else(|e| e.into_inner()).send(Msg::Refresh(then));
    }
}

/// Whether the Trash has items, as last counted (false until the first count).
pub fn is_full() -> bool {
    with(|s| s.count.unwrap_or(0) > 0)
}

/// The item count if it is known to be current: counted, no change reported since, and either
/// every trash folder is watched or the count is recent. None means "ask `refresh` first".
pub fn current_count() -> Option<usize> {
    with(|s| {
        let recent = s.at.is_some_and(|t| t.elapsed() < UNWATCHED_TTL);
        if s.pending || !(s.watched || recent) { None } else { s.count }
    })
}

/// The item count as last counted, current or not (None until the first count).
pub fn counted() -> Option<usize> {
    with(|s| s.count)
}

/// The mount table as last read (empty until the first read).
pub fn mounts() -> Arc<Vec<fsx::Mount>> {
    with(|s| s.mounts.clone())
}

/// Whether a watch event can mean the folder's contents changed (not just a read of it, which
/// counting the Trash itself causes).
fn is_change(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, EventKind};
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        _ => true,
    }
}

/// What to watch so a trash folder's changes arrive: its `files/` folder, or, while it does not
/// exist yet, the nearest existing ancestor up to `stop` (the Trash being created).
fn watch_target(files: &Path, stop: &Path) -> Option<PathBuf> {
    let mut p = files;
    loop {
        if p.is_dir() {
            return Some(p.to_path_buf());
        }
        if p == stop {
            return None;
        }
        p = p.parent()?;
    }
}

fn run(rx: Receiver<Msg>, tx: Sender<Msg>, waker: Waker) {
    // Paths whose events matter: the trash folders (the watch on a missing Trash's parent also
    // sees unrelated siblings, which are dropped here).
    let roots: Arc<Mutex<Vec<PathBuf>>> = Arc::default();
    let filter = roots.clone();
    let events = Mutex::new(tx);
    // Only changes: reading a folder to count it reports an open/close of it, which would
    // otherwise recount forever.
    let config = notify::Config::default().with_event_kinds(notify::EventKindMask::CORE);
    let mut watcher = notify::RecommendedWatcher::new(
        move |ev: notify::Result<notify::Event>| {
            let Ok(ev) = ev else { return };
            if !is_change(&ev.kind) {
                return;
            }
            let roots = filter.lock().unwrap_or_else(|e| e.into_inner());
            if ev.paths.iter().any(|p| roots.iter().any(|r| p.starts_with(r))) {
                drop(roots);
                with(|s| s.pending = true);
                let _ = events.lock().unwrap_or_else(|e| e.into_inner()).send(Msg::Changed);
            }
        },
        config,
    )
    .map_err(|e| log::warn!("trash watch unavailable: {e}"))
    .ok();
    let mut watching: Vec<PathBuf> = Vec::new();
    while let Ok(first) = rx.recv() {
        let mut then = Vec::new();
        let mut take = |m: Msg| {
            if let Msg::Refresh(Some(w)) = m
                && !then.contains(&w)
            {
                then.push(w);
            }
        };
        take(first);
        // A steady stream of changes still gets recounted at least once a second.
        let started = Instant::now();
        while started.elapsed() < MAX_SETTLE {
            match rx.recv_timeout(SETTLE) {
                Ok(m) => take(m),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
        // Clear `pending` before counting: a change during the count sets it again.
        with(|s| s.pending = false);
        let mounts = fsx::mounts();
        let trash = fsx::Trash::system();
        let home = trash.home_trash();
        let mut dirs = trash.trash_dirs();
        if !dirs.iter().any(|d| d.path == home.path) {
            dirs.insert(0, home);
        }
        let count: usize = dirs.iter().map(|d| std::fs::read_dir(d.files()).map(|r| r.count()).unwrap_or(0)).sum();

        // Keep the watches in step with the trash folders (volumes come and go).
        let data_home = dirs[0].path.parent().map(Path::to_path_buf).unwrap_or_default();
        let wanted: Vec<PathBuf> = dirs
            .iter()
            .enumerate()
            .filter_map(|(i, d)| if i == 0 { watch_target(&d.files(), &data_home) } else { Some(d.files()) })
            .collect();
        *roots.lock().unwrap_or_else(|e| e.into_inner()) = dirs.iter().map(|d| d.path.clone()).collect();
        let mut all_watched = watcher.is_some();
        if let Some(w) = watcher.as_mut() {
            for old in watching.iter().filter(|p| !wanted.contains(p)) {
                let _ = w.unwatch(old);
            }
            watching.retain(|p| wanted.contains(p));
            for p in &wanted {
                if !watching.contains(p) {
                    match w.watch(p, RecursiveMode::NonRecursive) {
                        Ok(()) => watching.push(p.clone()),
                        Err(e) => {
                            log::debug!("trash watch {}: {e}", p.display());
                            all_watched = false;
                        }
                    }
                }
            }
            all_watched &= wanted.len() == dirs.len();
        }

        let changed = with(|s| {
            let changed = s.count.map(|c| c > 0) != Some(count > 0) || *s.mounts != mounts;
            s.count = Some(count);
            if *s.mounts != mounts {
                s.mounts = Arc::new(mounts);
            }
            s.at = Some(Instant::now());
            s.watched = all_watched;
            changed
        });
        if changed || !then.is_empty() {
            waker.send(AppMsg::TrashState { changed, then });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, AccessMode, CreateKind, EventKind, RemoveKind};

    #[test]
    fn reading_the_trash_is_not_a_change() {
        assert!(!is_change(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(!is_change(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(is_change(&EventKind::Create(CreateKind::Any)));
        assert!(is_change(&EventKind::Remove(RemoveKind::Any)));
    }

    #[test]
    fn missing_trash_watches_the_nearest_existing_folder() {
        let base = std::env::temp_dir().join(format!("finder-trashstate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let files = base.join("Trash/files");
        assert_eq!(watch_target(&files, &base), Some(base.clone()));
        std::fs::create_dir_all(&files).unwrap();
        assert_eq!(watch_target(&files, &base), Some(files.clone()));
        assert_eq!(watch_target(&base.join("gone/Trash/files"), &base.join("gone")), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}
