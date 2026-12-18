//! Recursive folder size calculation ("Calculate all sizes" / Get Info), the folder-size
//! service for list views ([`service`]) and the disk usage scan ([`usage`]).
//!
//! [`calculate_sizes`] walks the given items on a worker thread and reports running totals
//! through a callback until it finishes or the returned [`SizeHandle`] is cancelled or dropped.
//! Hard-linked files are counted once; symbolic links are counted as links (never followed);
//! mount points below the starting items are not crossed.

pub mod service;
pub mod usage;

pub use service::{FolderSizeOutcome, FolderSizeResult, FolderSizeService, SkipReason};
pub use usage::{ScanHandle, ScanOptions, UsageKind, UsageNode, UsageSnapshot, scan_tree};

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::error::FsError;

/// Totals for a set of items.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SizeTotals {
    /// Sum of logical file sizes in bytes (what Finder shows as "N bytes").
    pub bytes: u64,
    /// Space allocated on disk in bytes ("N on disk").
    pub disk_bytes: u64,
    /// Number of items, not counting the starting items themselves when they are folders
    /// (Finder's "N items" for a folder counts its contents).
    pub items: u64,
    pub files: u64,
    pub dirs: u64,
    /// Number of entries that could not be read (permission denied, …).
    pub unreadable: u64,
}

/// A progress or completion report.
#[derive(Clone, Debug)]
pub struct SizeReport {
    pub totals: SizeTotals,
    /// True for the final report.
    pub done: bool,
    /// True when the calculation was cancelled before finishing.
    pub cancelled: bool,
    /// The first error encountered, if any.
    pub first_error: Option<FsError>,
}

/// Running calculation; dropping it cancels the calculation.
pub struct SizeHandle {
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SizeHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Block until the calculation has finished and its final report was delivered.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for SizeHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

const REPORT_EVERY: Duration = Duration::from_millis(100);

/// Start calculating the sizes of `items` on a worker thread. `report` is called with running
/// totals about ten times a second and once more with `done = true`.
pub fn calculate_sizes(items: Vec<PathBuf>, report: impl Fn(SizeReport) + Send + 'static) -> SizeHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let thread = std::thread::Builder::new()
        .name("fsx-sizes".into())
        .spawn(move || {
            let mut last = Instant::now();
            let r = calculate_sizes_sync(&items, &c, &mut |t| {
                if last.elapsed() >= REPORT_EVERY {
                    last = Instant::now();
                    report(SizeReport { totals: t.clone(), done: false, cancelled: false, first_error: None });
                }
            });
            report(SizeReport { totals: r.0, done: true, cancelled: c.load(Ordering::Relaxed), first_error: r.1 });
        })
        .ok();
    if thread.is_none() {
        log::error!("cannot spawn size thread");
    }
    SizeHandle { cancel, thread }
}

/// Calculate sizes on the calling thread. `tick` is called after every entry with the running
/// totals. Returns the totals and the first error.
pub fn calculate_sizes_sync(items: &[PathBuf], cancel: &AtomicBool, tick: &mut dyn FnMut(&SizeTotals)) -> (SizeTotals, Option<FsError>) {
    let mut st = Walk { totals: SizeTotals::default(), seen: ahash::AHashSet::new(), first_error: None };
    for it in items {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match std::fs::symlink_metadata(it) {
            Ok(m) => {
                st.account(&m, false);
                if m.is_dir() {
                    st.totals.dirs += 1;
                    st.walk(it, m.dev(), cancel, tick);
                } else {
                    st.totals.items += 1;
                }
            }
            Err(e) => st.error(&e, it),
        }
    }
    (st.totals, st.first_error)
}

struct Walk {
    totals: SizeTotals,
    seen: ahash::AHashSet<(u64, u64)>,
    first_error: Option<FsError>,
}

impl Walk {
    fn error(&mut self, e: &std::io::Error, p: &Path) {
        self.totals.unreadable += 1;
        if self.first_error.is_none() {
            self.first_error = Some(FsError::from_io(e, p));
        }
    }

    fn account(&mut self, m: &std::fs::Metadata, count_item: bool) {
        if count_item {
            self.totals.items += 1;
            if m.is_dir() {
                self.totals.dirs += 1;
            }
        }
        if m.is_dir() {
            self.totals.disk_bytes += m.blocks() * 512;
            return;
        }
        if !m.is_symlink() {
            self.totals.files += 1;
        }
        if m.nlink() > 1 && !self.seen.insert((m.dev(), m.ino())) {
            return;
        }
        self.totals.bytes += m.len();
        self.totals.disk_bytes += m.blocks() * 512;
    }

    fn walk(&mut self, dir: &Path, dev: u64, cancel: &AtomicBool, tick: &mut dyn FnMut(&SizeTotals)) {
        let rd = match std::fs::read_dir(dir) {
            Ok(r) => r,
            Err(e) => return self.error(&e, dir),
        };
        let mut subdirs = Vec::new();
        for ent in rd {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let ent = match ent {
                Ok(e) => e,
                Err(e) => {
                    self.error(&e, dir);
                    continue;
                }
            };
            let p = ent.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) => {
                    self.account(&m, true);
                    if m.is_dir() && m.dev() == dev {
                        subdirs.push(p);
                    }
                }
                Err(e) => self.error(&e, &p),
            }
            tick(&self.totals);
        }
        for d in subdirs {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            self.walk(&d, dev, cancel, tick);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_hardlinks() {
        let t = tempfile::tempdir().expect("tempdir");
        let d = t.path().join("d");
        std::fs::create_dir_all(d.join("sub")).expect("mkdir");
        std::fs::write(d.join("a"), vec![0u8; 1000]).expect("write");
        std::fs::write(d.join("sub/b"), vec![0u8; 500]).expect("write");
        std::fs::hard_link(d.join("a"), d.join("sub/a-link")).expect("link");
        std::os::unix::fs::symlink("a", d.join("ln")).expect("symlink");
        let cancel = AtomicBool::new(false);
        let (t1, err) = calculate_sizes_sync(std::slice::from_ref(&d), &cancel, &mut |_| {});
        assert!(err.is_none());
        assert_eq!(t1.bytes, 1500 + 1); // symlink "a" is one byte
        assert_eq!(t1.items, 5); // a, sub, b, a-link, ln
        assert_eq!(t1.files, 3);
        assert_eq!(t1.dirs, 2);

        let (tx, rx) = crossbeam_channel::unbounded();
        let h = calculate_sizes(vec![d], move |r| {
            let _ = tx.send(r);
        });
        h.wait();
        let last = rx.try_iter().last().expect("report");
        assert!(last.done && !last.cancelled);
        assert_eq!(last.totals.bytes, 1501);
    }

    #[test]
    fn cancel_stops() {
        let t = tempfile::tempdir().expect("tempdir");
        for i in 0..50 {
            std::fs::write(t.path().join(format!("f{i}")), b"x").expect("write");
        }
        let cancel = AtomicBool::new(true);
        let (tot, _) = calculate_sizes_sync(&[t.path().to_path_buf()], &cancel, &mut |_| {});
        assert_eq!(tot.items, 0);
    }
}
