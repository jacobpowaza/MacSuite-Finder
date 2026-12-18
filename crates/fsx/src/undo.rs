//! Undo / redo of file operations (Finder's Edit ▸ Undo).
//!
//! Every [`JobReport`] carries an [`UndoRecord`] describing what the job changed. Feed reports
//! to [`UndoStack::job_finished`]; the stack keeps them and, on [`UndoStack::undo`] /
//! [`UndoStack::redo`], returns the job that reverses the change. Submit that job with
//! [`OpsEngine::submit_as`](crate::ops::OpsEngine::submit_as) using the returned origin; when it
//! finishes, its report (passed to `job_finished` like any other) moves the entry to the redo
//! (or undo) stack. Reversals:
//!
//! | change | undo |
//! |---|---|
//! | copy, duplicate, new folder, alias, archive, new document | move the created items to the Trash |
//! | move, rename | move the items back |
//! | move to Trash | put the items back |
//! | put back | move the items to the Trash again |
//! | tags, permissions | restore the previous values |
//!
//! Before an undo is offered the stack checks that the items it needs still exist; if not,
//! the entry is dropped and [`ErrorCode::CantUndo`] is returned.

use std::path::{Path, PathBuf};

use crate::error::{ErrorCode, FsError, display_name};
use crate::ops::{Change, JobReport, JobSpec, ModeChange, Origin, UndoRecord};

/// A job to submit to undo or redo something.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoRequest {
    /// The menu title, e.g. `Undo Move of “a.txt”`.
    pub title: String,
    pub spec: JobSpec,
    /// Pass this to [`OpsEngine::submit_as`](crate::ops::OpsEngine::submit_as).
    pub origin: Origin,
}

/// The undo and redo stacks.
#[derive(Debug)]
pub struct UndoStack {
    undo: Vec<UndoRecord>,
    redo: Vec<UndoRecord>,
    limit: usize,
}

impl Default for UndoStack {
    fn default() -> UndoStack {
        UndoStack::new(100)
    }
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn cant(p: &Path, verb: &str) -> FsError {
    FsError::with_code(ErrorCode::CantUndo, p, format!("The operation can’t be {verb} because the item “{}” can’t be found.", display_name(p)))
}

/// The job reversing `c`.
pub fn reverse_spec(c: &Change) -> JobSpec {
    match c {
        Change::Created { paths } | Change::Restored { paths } => JobSpec::Trash { items: paths.clone() },
        Change::Moved { pairs } => JobSpec::MovePaths { pairs: pairs.iter().rev().map(|(a, b)| (b.clone(), a.clone())).collect() },
        Change::Trashed { items } => JobSpec::PutBack { items: items.iter().map(|t| t.info_path.clone()).collect() },
        Change::Tags { items } => JobSpec::SetTags { items: items.iter().map(|(p, old, _)| (p.clone(), old.clone())).collect() },
        Change::Permissions { items } => JobSpec::SetPermissions { items: items.iter().map(|(p, old, _)| (p.clone(), ModeChange::Set(*old))).collect(), recursive: false },
        Change::Compound(v) => JobSpec::Sequence(v.iter().rev().map(reverse_spec).collect()),
    }
}

/// Check that everything a reversal needs is still there.
pub fn check_reversible(c: &Change, verb: &str) -> Result<(), FsError> {
    match c {
        Change::Created { paths } | Change::Restored { paths } => paths.iter().find(|p| !exists(p)).map_or(Ok(()), |p| Err(cant(p, verb))),
        Change::Moved { pairs } => pairs.iter().find(|(_, to)| !exists(to)).map_or(Ok(()), |(_, to)| Err(cant(to, verb))),
        Change::Trashed { items } => items.iter().find(|t| !exists(&t.files_path) || !exists(&t.info_path)).map_or(Ok(()), |t| Err(cant(&t.original, verb))),
        Change::Tags { items } => items.iter().find(|(p, ..)| !exists(p)).map_or(Ok(()), |(p, ..)| Err(cant(p, verb))),
        Change::Permissions { items } => items.iter().find(|(p, ..)| !exists(p)).map_or(Ok(()), |(p, ..)| Err(cant(p, verb))),
        Change::Compound(v) => {
            // Later parts are reversed first; earlier parts may depend on them (e.g. items moved
            // into a new folder), so only the last part can be checked now.
            match v.iter().rev().find(|c| !crate::ops::jobs_change_is_empty(c)) {
                Some(last) => check_reversible(last, verb),
                None => Ok(()),
            }
        }
    }
}

impl UndoStack {
    /// A stack keeping at most `limit` undo steps.
    pub fn new(limit: usize) -> UndoStack {
        UndoStack { undo: Vec::new(), redo: Vec::new(), limit: limit.max(1) }
    }

    /// Record a finished job (user, undo or redo).
    pub fn job_finished(&mut self, report: &JobReport) {
        let Some(rec) = &report.undo else { return };
        match &report.origin {
            Origin::User => {
                self.push_undo(rec.clone());
                self.redo.clear();
            }
            Origin::Undo { title } => self.redo.push(UndoRecord { title: title.clone(), change: rec.change.clone() }),
            Origin::Redo { title } => self.push_undo(UndoRecord { title: title.clone(), change: rec.change.clone() }),
        }
    }

    /// Record a change made outside the engine.
    pub fn push(&mut self, rec: UndoRecord) {
        self.push_undo(rec);
        self.redo.clear();
    }

    fn push_undo(&mut self, rec: UndoRecord) {
        self.undo.push(rec);
        if self.undo.len() > self.limit {
            self.undo.remove(0);
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Edit menu title: `Undo Move of “a.txt”`, or `Undo` when there is nothing to undo.
    pub fn undo_title(&self) -> String {
        self.undo.last().map(|r| format!("Undo {}", r.title)).unwrap_or_else(|| "Undo".into())
    }

    /// Edit menu title: `Redo Rename`, or `Redo`.
    pub fn redo_title(&self) -> String {
        self.redo.last().map(|r| format!("Redo {}", r.title)).unwrap_or_else(|| "Redo".into())
    }

    /// Take the last change off the undo stack and return the job reversing it. If its items
    /// changed in the meantime, the entry is discarded and an error explains why.
    pub fn undo(&mut self) -> Option<Result<UndoRequest, FsError>> {
        let rec = self.undo.pop()?;
        Some(check_reversible(&rec.change, "undone").map(|()| UndoRequest {
            title: format!("Undo {}", rec.title),
            spec: reverse_spec(&rec.change),
            origin: Origin::Undo { title: rec.title.clone() },
        }))
    }

    /// Take the last undone change off the redo stack and return the job redoing it.
    pub fn redo(&mut self) -> Option<Result<UndoRequest, FsError>> {
        let rec = self.redo.pop()?;
        Some(check_reversible(&rec.change, "redone").map(|()| UndoRequest {
            title: format!("Redo {}", rec.title),
            spec: reverse_spec(&rec.change),
            origin: Origin::Redo { title: rec.title.clone() },
        }))
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Paths touched by the top undo entry (for the UI to reveal after undoing).
    pub fn top_paths(&self) -> Vec<PathBuf> {
        fn collect(c: &Change, out: &mut Vec<PathBuf>) {
            match c {
                Change::Created { paths } | Change::Restored { paths } => out.extend(paths.iter().cloned()),
                Change::Moved { pairs } => out.extend(pairs.iter().map(|p| p.1.clone())),
                Change::Trashed { items } => out.extend(items.iter().map(|t| t.original.clone())),
                Change::Tags { items } => out.extend(items.iter().map(|t| t.0.clone())),
                Change::Permissions { items } => out.extend(items.iter().map(|t| t.0.clone())),
                Change::Compound(v) => v.iter().for_each(|c| collect(c, out)),
            }
        }
        let mut v = Vec::new();
        if let Some(r) = self.undo.last() {
            collect(&r.change, &mut v);
        }
        v
    }
}
