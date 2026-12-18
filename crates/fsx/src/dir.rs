//! Asynchronous directory loading with live updates.
//!
//! [`open_dir`] lists a directory on a worker thread, streaming entries in batches so the first
//! items appear immediately even in folders with 100k+ files, then sniffs the content type of
//! files whose name did not identify them, and finally watches the directory (inotify via
//! `notify`) and reports coalesced changes until the handle is dropped.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, unbounded};
use notify::{RecursiveMode, Watcher};

use crate::entry::{Entry, dot_hidden};
use crate::error::FsError;

#[derive(Debug)]
pub enum DirEvent {
    /// Entries found while listing.
    Batch { generation: u64, entries: Vec<Entry> },
    /// Listing finished (possibly with an error, e.g. permission denied).
    Done { generation: u64, error: Option<FsError> },
    /// Entries created or modified after the listing.
    Upsert { generation: u64, entries: Vec<Entry> },
    /// Entries that disappeared.
    Remove { generation: u64, names: Vec<Arc<str>> },
    /// Content-sniffed MIME types for entries whose name was not enough.
    Sniffed { generation: u64, entries: Vec<Entry> },
    /// The directory itself was deleted or moved away.
    Gone { generation: u64 },
}

pub type Sink = Arc<dyn Fn(DirEvent) + Send + Sync>;

/// Keeps a directory load / watch alive. Dropping it cancels everything.
pub struct DirHandle {
    cancel: Arc<AtomicBool>,
    pub path: PathBuf,
    pub generation: u64,
}

impl Drop for DirHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

const FIRST_BATCH: usize = 256;
const BATCH: usize = 4096;
const COALESCE: Duration = Duration::from_millis(60);

/// Start loading and watching `path`. Events are tagged with `generation` so stale events from a
/// previous folder can be ignored by the receiver.
pub fn open_dir(path: PathBuf, generation: u64, sink: Sink) -> DirHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let p = path.clone();
    let spawned = std::thread::Builder::new().name("fsx-dir".into()).spawn(move || run(p, generation, sink, c));
    if let Err(e) = spawned {
        log::error!("cannot spawn directory thread: {e}");
    }
    DirHandle { cancel, path, generation }
}

fn run(path: PathBuf, generation: u64, sink: Sink, cancel: Arc<AtomicBool>) {
    // Start watching before listing so no change between the two is lost (duplicates are
    // harmless: the receiver upserts by name).
    let (wtx, wrx) = unbounded::<notify::Result<notify::Event>>();
    // No open/read access events: reading a file (sniffing its type below, a thumbnail, Quick
    // Look) would otherwise report it as changed, and the re-sniff of that "change" opens it
    // again — an endless loop of upserts and redraws for every file of unknown type.
    let config = notify::Config::default().with_event_kinds(notify::EventKindMask::CORE | notify::EventKindMask::ACCESS_CLOSE);
    let watcher = notify::RecommendedWatcher::new(
        move |ev: notify::Result<notify::Event>| {
            if !matches!(&ev, Ok(e) if !changes_content(&e.kind)) {
                let _ = wtx.send(ev);
            }
        },
        config,
    );
    let mut watcher = match watcher {
        Ok(mut w) => match w.watch(&path, RecursiveMode::NonRecursive) {
            Ok(()) => Some(w),
            Err(e) => {
                log::debug!("watch {}: {e}", path.display());
                None
            }
        },
        Err(e) => {
            log::warn!("no file watcher: {e}");
            None
        }
    };

    let t0 = Instant::now();
    let mut uncertain = Vec::new();
    let error = list(&path, generation, &sink, &cancel, &mut uncertain).err();
    if cancel.load(Ordering::Relaxed) {
        return;
    }
    let failed = error.is_some();
    sink(DirEvent::Done { generation, error });
    log::debug!("listed {} in {:?}", path.display(), t0.elapsed());
    if failed {
        return;
    }

    // Sniff files whose type could not be determined from the name.
    for chunk in uncertain.chunks_mut(512) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        for e in chunk.iter_mut() {
            e.sniff_mime();
        }
        sink(DirEvent::Sniffed { generation, entries: chunk.to_vec() });
    }
    drop(uncertain);

    if watcher.is_none() {
        return;
    }
    let hidden = dot_hidden(&path);
    let mut pending: ahash::AHashSet<PathBuf> = ahash::AHashSet::new();
    let mut deadline: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let timeout = match deadline {
            Some(d) => d.saturating_duration_since(Instant::now()),
            None => Duration::from_millis(250),
        };
        match wrx.recv_timeout(timeout) {
            Ok(Ok(ev)) => {
                for p in ev.paths {
                    if p == path {
                        if !path.exists() {
                            sink(DirEvent::Gone { generation });
                            watcher.take();
                            return;
                        }
                        continue;
                    }
                    if p.parent() == Some(path.as_path()) {
                        pending.insert(p);
                    }
                }
                if deadline.is_none() && !pending.is_empty() {
                    deadline = Some(Instant::now() + COALESCE);
                }
            }
            Ok(Err(e)) => log::debug!("watch error: {e}"),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if let Some(d) = deadline
            && Instant::now() >= d
        {
            deadline = None;
            let mut up = Vec::new();
            let mut gone = Vec::new();
            for p in pending.drain() {
                match std::fs::symlink_metadata(&p) {
                    Ok(m) => {
                        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                        let mut e = Entry::from_meta(p.clone(), name, &m);
                        e.hidden |= hidden.contains(&*e.name);
                        e.sniff_mime();
                        up.push(e);
                    }
                    Err(_) => {
                        if let Some(n) = p.file_name() {
                            gone.push(Arc::from(n.to_string_lossy().as_ref()));
                        }
                    }
                }
            }
            if !gone.is_empty() {
                sink(DirEvent::Remove { generation, names: gone });
            }
            if !up.is_empty() {
                sink(DirEvent::Upsert { generation, entries: up });
            }
            if !path.exists() {
                sink(DirEvent::Gone { generation });
                break;
            }
        }
    }
}

/// Whether a watch event can mean an entry changed. Opening, reading and closing a file without
/// writing (`IN_OPEN`, `IN_ACCESS`, `IN_CLOSE_NOWRITE`) do not; close-after-write does.
fn changes_content(kind: &notify::EventKind) -> bool {
    use notify::event::{AccessKind, AccessMode, EventKind};
    match kind {
        EventKind::Access(AccessKind::Close(AccessMode::Write)) => true,
        EventKind::Access(_) => false,
        _ => true,
    }
}

fn list(path: &Path, generation: u64, sink: &Sink, cancel: &AtomicBool, uncertain: &mut Vec<Entry>) -> Result<(), FsError> {
    let rd = std::fs::read_dir(path).map_err(|e| FsError::from_io(&e, path))?;
    let hidden = dot_hidden(path);
    let mut batch = Vec::with_capacity(FIRST_BATCH);
    let mut limit = FIRST_BATCH;
    for de in rd {
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Ok(de) = de else { continue };
        let name = de.file_name().to_string_lossy().into_owned();
        let p = de.path();
        let meta = match de.metadata() {
            Ok(m) => m,
            // Vanished between readdir and stat.
            Err(_) => continue,
        };
        let mut e = Entry::from_meta(p, name, &meta);
        e.hidden |= hidden.contains(&*e.name);
        if !e.mime_certain {
            uncertain.push(e.clone());
        }
        batch.push(e);
        if batch.len() >= limit {
            sink(DirEvent::Batch { generation, entries: std::mem::replace(&mut batch, Vec::with_capacity(BATCH)) });
            limit = BATCH;
        }
    }
    if !batch.is_empty() {
        sink(DirEvent::Batch { generation, entries: batch });
    }
    Ok(())
}

/// List a directory synchronously (used by dialogs, column view previews and tests).
pub fn list_sync(path: &Path) -> Result<Vec<Entry>, FsError> {
    let rd = std::fs::read_dir(path).map_err(|e| FsError::from_io(&e, path))?;
    let hidden = dot_hidden(path);
    let mut v = Vec::new();
    for de in rd.flatten() {
        let name = de.file_name().to_string_lossy().into_owned();
        if let Ok(m) = de.metadata() {
            let mut e = Entry::from_meta(de.path(), name, &m);
            e.hidden |= hidden.contains(&*e.name);
            v.push(e);
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{AccessKind, AccessMode, CreateKind, EventKind, ModifyKind};
    use std::sync::Mutex;

    #[test]
    fn read_access_is_not_a_change() {
        assert!(!changes_content(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
        assert!(!changes_content(&EventKind::Access(AccessKind::Read)));
        assert!(!changes_content(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
        assert!(changes_content(&EventKind::Access(AccessKind::Close(AccessMode::Write))));
        assert!(changes_content(&EventKind::Create(CreateKind::File)));
        assert!(changes_content(&EventKind::Modify(ModifyKind::Any)));
    }

    /// A file whose type needs sniffing must not keep the folder "changing": the sniff opens it,
    /// and that open used to come back as an upsert, sniff again, and so on forever.
    #[test]
    fn sniffing_does_not_loop() {
        let dir = std::env::temp_dir().join(format!("fsx-sniff-loop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("x.bin"), [0u8, 1, 2, 3, 0xff, 0xfe, 7, 9]).unwrap();
        let events: Arc<Mutex<Vec<String>>> = Arc::default();
        let ev2 = events.clone();
        let sink: Sink = Arc::new(move |ev| {
            let tag = match ev {
                DirEvent::Batch { .. } => "batch",
                DirEvent::Done { .. } => "done",
                DirEvent::Upsert { .. } => "upsert",
                DirEvent::Remove { .. } => "remove",
                DirEvent::Sniffed { .. } => "sniffed",
                DirEvent::Gone { .. } => "gone",
            };
            ev2.lock().unwrap().push(tag.to_string());
        });
        let h = open_dir(dir.clone(), 1, sink);
        std::thread::sleep(Duration::from_millis(800));
        let seen = events.lock().unwrap().clone();
        assert!(seen.iter().any(|e| e == "sniffed"), "{seen:?}");
        assert!(!seen.iter().any(|e| e == "upsert"), "reading the file reported a change: {seen:?}");
        // A real change still arrives.
        std::fs::write(dir.join("new.txt"), b"hi").unwrap();
        std::thread::sleep(Duration::from_millis(500));
        assert!(events.lock().unwrap().iter().any(|e| e == "upsert"));
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
