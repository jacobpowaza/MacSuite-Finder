//! View Options ▸ "Calculate all sizes" (DESIGN-POWER-FEATURES §4 "Folder sizes").
//!
//! Each pane that shows a real folder in list view with the option on owns one
//! `fsx::FolderSizeService` (created on first use, so a pane that never asks costs nothing).
//! The service's generation is the folder's load generation: navigating requests a newer one,
//! which drops the queue and cancels running walks; results of older generations are ignored.
//! Rows on screen are asked for first, the rest after; scrolling moves newly visible rows to
//! the front. Folders on network or MTP volumes are skipped by the service. A watch event that
//! changes a subfolder asks for it again (and empties the service's cache, because a change deep
//! inside doesn't change the subfolder's own modification time).

use std::path::PathBuf;
use std::sync::Arc;

use ahash::AHashSet;
use fsx::{FolderSizeOutcome, FolderSizeResult, FolderSizeService};
use platform::{Waker, WindowId};

use crate::browser::AppMsg;
use crate::model::{DirSize, Folder};

pub struct PaneSizes {
    svc: FolderSizeService,
    /// Folder generation the requests are for.
    generation: u64,
    /// Folder names already asked for in this generation.
    requested: AHashSet<Arc<str>>,
    /// The folder revision of the last request.
    revision: u64,
    /// Visible rows in the last frame, and the rows last moved to the front.
    visible: (usize, usize),
    prioritized: (usize, usize),
}

impl PaneSizes {
    pub fn new(win: WindowId, waker: Waker) -> PaneSizes {
        let svc = FolderSizeService::new(move |result| waker.send(AppMsg::DirSize { win, result }));
        PaneSizes { svc, generation: 0, requested: AHashSet::new(), revision: u64::MAX, visible: (0, 0), prioritized: (0, 0) }
    }

    /// Ask for the sizes of `folder`'s subfolders: rows `visible` (display positions) first.
    pub fn tick(&mut self, folder: &mut Folder, visible: (usize, usize)) {
        if self.generation != folder.generation {
            self.generation = folder.generation;
            self.requested.clear();
            self.revision = u64::MAX;
        }
        let changed = self.revision != folder.revision;
        // Rows that scrolled into view go first once scrolling settles (one unchanged frame),
        // so a fling doesn't queue every page it passed.
        let settled = self.visible == visible && self.prioritized != visible;
        if !changed && self.visible == visible && !settled {
            return;
        }
        let (lo, hi) = (visible.0.min(folder.order.len()), visible.1.min(folder.order.len()));
        let mut first = Vec::new();
        let mut rest = Vec::new();
        let mut cached = Vec::new();
        let mut want = |pos: usize, front: bool, first: &mut Vec<PathBuf>, rest: &mut Vec<PathBuf>, requested: &mut AHashSet<Arc<str>>| {
            let e = folder.entry(folder.order[pos]);
            if !e.is_dir() || e.is_symlink || requested.contains(&e.name) {
                return;
            }
            requested.insert(e.name.clone());
            // Answered from the cache at once (no I/O), else queued.
            if let Some(t) = self.svc.cached_entry(e) {
                cached.push((e.name.clone(), t.bytes));
            } else if front {
                first.push(e.path.to_path_buf());
            } else {
                rest.push(e.path.to_path_buf());
            }
        };
        for pos in lo..hi {
            want(pos, true, &mut first, &mut rest, &mut self.requested);
        }
        if changed {
            for pos in (0..lo).chain(hi..folder.order.len()) {
                want(pos, false, &mut first, &mut rest, &mut self.requested);
            }
        }
        for (name, bytes) in cached {
            folder.set_dir_size(name, DirSize::Bytes { bytes, at: None });
        }
        if !first.is_empty() || !rest.is_empty() {
            self.svc.request(self.generation, &folder.path, first, rest);
        }
        if settled {
            self.prioritized = visible;
            // Scrolled: rows that came into view and are still waiting go first.
            let pending: Vec<PathBuf> = (lo..hi)
                .map(|p| folder.entry(folder.order[p]))
                .filter(|e| e.is_dir() && !folder.dir_sizes.contains_key(&e.name))
                .map(|e| e.path.to_path_buf())
                .collect();
            if !pending.is_empty() {
                self.svc.prioritize(self.generation, &pending);
            }
        }
        self.revision = folder.revision;
        self.visible = visible;
    }

    /// Subfolders changed on disk: measure them again (the old value stays until then).
    pub fn invalidate(&mut self, names: &[Arc<str>]) {
        if names.is_empty() {
            return;
        }
        self.svc.invalidate();
        for n in names {
            self.requested.remove(n);
        }
        self.revision = u64::MAX;
    }
}

/// Dropped when the option is turned off or the pane leaves list view: stop every walk.
impl Drop for PaneSizes {
    fn drop(&mut self) {
        self.svc.cancel_all();
    }
}

/// Apply a result to the pane folder it belongs to (by generation). Returns whether it
/// changed anything.
pub fn deliver(folder: &mut Folder, r: FolderSizeResult) -> bool {
    if r.generation != folder.generation || r.path.parent() != Some(folder.path.as_path()) {
        return false;
    }
    let Some(name) = r.path.file_name().map(|n| Arc::<str>::from(n.to_string_lossy().as_ref())) else { return false };
    if folder.find(&name).is_none() {
        return false;
    }
    let size = match r.outcome {
        FolderSizeOutcome::Done(t) => DirSize::Bytes { bytes: t.bytes, at: (!r.cached).then(std::time::Instant::now) },
        FolderSizeOutcome::Skipped(_) | FolderSizeOutcome::Failed(_) => DirSize::None,
    };
    // A re-measured folder keeps its fade only the first time.
    let size = match (folder.dir_sizes.get(&name), size) {
        (Some(DirSize::Bytes { .. }), DirSize::Bytes { bytes, .. }) => DirSize::Bytes { bytes, at: None },
        (_, s) => s,
    };
    folder.set_dir_size(name, size);
    true
}
