//! File operations engine.
//!
//! An [`OpsEngine`] runs [`JobSpec`]s on worker threads (one thread per job, so independent jobs
//! run concurrently like Finder's copy windows). Each job reports through the engine's
//! [`Callbacks`]:
//!
//! * `progress` — throttled [`Progress`] snapshots (about 15 per second, plus one when each phase
//!   starts and one at the end);
//! * `conflict` — a [`ConflictRequest`] when a destination exists. The worker thread blocks until
//!   the request is answered with [`ConflictRequest::reply`] (from any thread, at any later time);
//!   dropping the request unanswered stops the job;
//! * `error` — an [`ErrorRequest`] when one item fails (Retry / Skip / Stop, and Delete
//!   Immediately for items that can't be trashed);
//! * `finished` — a [`JobReport`] with the outcome, the resulting paths (for selecting them in
//!   the UI), skipped errors and an [`UndoRecord`] for the [`UndoStack`](crate::undo::UndoStack).
//!
//! Callbacks run on worker threads; they should only forward the message to the UI thread.
//! Jobs can be cancelled ([`OpsEngine::cancel`]), paused and resumed. A cancelled copy removes
//! the item it was in the middle of copying; items already finished stay.

pub(crate) mod archive;
mod control;
mod engine;
mod fileops;
mod jobs;
pub mod names;
pub mod rename;
mod transfer;

use std::ffi::OsString;
use std::path::PathBuf;
use std::time::Duration;

pub use archive::{ArchiveFormat, archive_format};
pub use engine::{EngineConfig, OpsEngine};
pub use rename::{
    AddPosition, NameFormat, PreviewRow, RenameBatch, RenameItem, RenameProblem, RenameRule, RenameSpec, SequenceOrder, batch_rename_preview, can_apply,
};

pub(crate) use fileops::{remove_tree_quiet as fileops_remove_tree_quiet, rename_noreplace as fileops_rename_noreplace};
pub(crate) use jobs::change_is_empty as jobs_change_is_empty;

use crate::entry::Entry;
use crate::error::FsError;
use crate::trash::TrashedItem;

/// Identifies a submitted job.
pub type JobId = u64;

/// Where a job came from: the user, or the undo stack undoing / redoing an earlier job. The
/// [`UndoStack`](crate::undo::UndoStack) uses this when the job finishes to put its
/// [`UndoRecord`] on the right stack.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Origin {
    User,
    /// Undoing the change titled `title` (the action name, e.g. `Move of “a.txt”`).
    Undo { title: String },
    /// Redoing the change titled `title`.
    Redo { title: String },
}

/// How [`JobSpec::SetPermissions`] changes a mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModeChange {
    /// Set the permission bits (`0o7777` mask) to exactly this value.
    Set(u32),
    /// Turn on the bits in `set` and off the bits in `clear`. When applied recursively, `x`
    /// bits in `set` are only added to folders and to files that already have an `x` bit
    /// (like `chmod +X`).
    Bits { set: u32, clear: u32 },
}

/// A file operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobSpec {
    /// Copy items into a folder. Copying into the items' own folder makes Finder-style
    /// duplicates (`name copy.ext`).
    Copy { sources: Vec<PathBuf>, dest_dir: PathBuf },
    /// Move items into a folder (rename on the same volume, copy + verify + delete across
    /// volumes).
    Move { sources: Vec<PathBuf>, dest_dir: PathBuf },
    /// Move each item to an exact destination path (used by undo; missing parent folders are
    /// created).
    MovePaths { pairs: Vec<(PathBuf, PathBuf)> },
    /// Duplicate items in place (`name copy.ext`, `name copy 2.ext`, …).
    Duplicate { sources: Vec<PathBuf> },
    /// Move items to the Trash.
    Trash { items: Vec<PathBuf> },
    /// Delete items permanently.
    DeleteImmediately { items: Vec<PathBuf> },
    /// Permanently delete everything in all trash directories the user owns.
    EmptyTrash,
    /// Restore trashed items to their original location. Each path is either the item inside a
    /// trash `files` directory or its `.trashinfo` file.
    PutBack { items: Vec<PathBuf> },
    /// Create a folder in `parent` named `name` (default: `untitled folder`, numbered).
    NewFolder { parent: PathBuf, name: Option<String> },
    /// "New Folder with Selection": create a folder next to the items (default name
    /// `New Folder With Items`) and move the items into it.
    NewFolderWithSelection { items: Vec<PathBuf>, name: Option<String> },
    /// Rename one item.
    Rename { path: PathBuf, new_name: String },
    /// Rename several items with a rule (Finder's "Rename N Items…"), numbering in the given
    /// order. Same as `RenameItems` with [`SequenceOrder::Given`] and the current time.
    BatchRename { items: Vec<PathBuf>, rule: RenameRule },
    /// Rename several items as previewed with [`rename::preview`]: one job, one undo step.
    /// Refuses to start (status `Failed`) while any item has a [`RenameProblem`]; never
    /// overwrites; swaps and cycles go through temporary names.
    RenameItems { items: Vec<PathBuf>, spec: RenameSpec },
    /// Make Alias: create `<name> alias` symbolic links (in each item's folder, or `dest_dir`).
    MakeSymlink { items: Vec<PathBuf>, dest_dir: Option<PathBuf> },
    /// Compress items into a ZIP archive next to them (`name.zip`, or `Archive.zip`).
    Compress { items: Vec<PathBuf> },
    /// Expand an archive (into its own folder, or `dest_dir`).
    Extract { archive: PathBuf, dest_dir: Option<PathBuf> },
    /// Extract a whole archive with the same layout as Expand, optionally decrypting it.
    /// One top-level item is placed directly in `dest_dir`; otherwise an archive-named folder
    /// holds the extracted items. Existing names are kept by giving the result a unique name.
    /// Password errors and undo work as with [`JobSpec::ExtractEntries`].
    ExtractAll { archive: PathBuf, dest_dir: PathBuf, password: Option<String> },
    /// Extract chosen items of an archive (paths inside it, as listed by
    /// [`archive::list`](crate::archive::list)) into `dest_dir`, each under its own name, with
    /// conflicts asked like a copy. Empty `entries` extracts every top-level item. Encrypted
    /// entries need `password`: without it (or with a wrong one) the job ends with
    /// `JobStatus::Failed` and [`ErrorCode::PasswordRequired`](crate::ErrorCode::PasswordRequired)
    /// / [`ErrorCode::WrongPassword`](crate::ErrorCode::WrongPassword); ask and submit again.
    /// Undo moves the extracted items to the Trash.
    ExtractEntries { archive: PathBuf, entries: Vec<PathBuf>, dest_dir: PathBuf, password: Option<String> },
    /// Change permission bits, optionally applying to enclosed items.
    SetPermissions { items: Vec<(PathBuf, ModeChange)>, recursive: bool },
    /// Create a new document in `dir`: empty, or a copy of `template`. The name defaults to the
    /// template's name or `untitled`, made unique.
    CreateFile { dir: PathBuf, name: Option<String>, template: Option<PathBuf> },
    /// Replace the tags of items.
    SetTags { items: Vec<(PathBuf, Vec<String>)> },
    /// Run jobs one after another as one job (stops at the first job that stops or fails).
    Sequence(Vec<JobSpec>),
}

/// The kind of a job, for progress windows and undo titles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum JobKind {
    Copy,
    Move,
    Duplicate,
    Trash,
    DeleteImmediately,
    EmptyTrash,
    PutBack,
    NewFolder,
    Rename,
    MakeAlias,
    Compress,
    Extract,
    SetPermissions,
    CreateFile,
    SetTags,
    Sequence,
}

impl JobSpec {
    pub fn kind(&self) -> JobKind {
        match self {
            JobSpec::Copy { .. } => JobKind::Copy,
            JobSpec::Move { .. } | JobSpec::MovePaths { .. } => JobKind::Move,
            JobSpec::Duplicate { .. } => JobKind::Duplicate,
            JobSpec::Trash { .. } => JobKind::Trash,
            JobSpec::DeleteImmediately { .. } => JobKind::DeleteImmediately,
            JobSpec::EmptyTrash => JobKind::EmptyTrash,
            JobSpec::PutBack { .. } => JobKind::PutBack,
            JobSpec::NewFolder { .. } | JobSpec::NewFolderWithSelection { .. } => JobKind::NewFolder,
            JobSpec::Rename { .. } | JobSpec::BatchRename { .. } | JobSpec::RenameItems { .. } => JobKind::Rename,
            JobSpec::MakeSymlink { .. } => JobKind::MakeAlias,
            JobSpec::Compress { .. } => JobKind::Compress,
            JobSpec::Extract { .. } | JobSpec::ExtractAll { .. } | JobSpec::ExtractEntries { .. } => JobKind::Extract,
            JobSpec::SetPermissions { .. } => JobKind::SetPermissions,
            JobSpec::CreateFile { .. } => JobKind::CreateFile,
            JobSpec::SetTags { .. } => JobKind::SetTags,
            JobSpec::Sequence(_) => JobKind::Sequence,
        }
    }
}

/// What a job is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Counting items and bytes.
    Preparing,
    Running,
    /// Waiting for the user to answer a conflict or error.
    Waiting,
    Paused,
    /// Cleaning up after a cancel.
    Cancelling,
    Done,
}

/// A progress snapshot.
#[derive(Clone, Debug)]
pub struct Progress {
    pub job_id: JobId,
    pub kind: JobKind,
    pub phase: Phase,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_items: u64,
    pub done_items: u64,
    /// The item being processed.
    pub current: PathBuf,
    /// Recent throughput (over the last few seconds, excluding paused time).
    pub bytes_per_sec: f64,
    /// Estimated time remaining, when it can be estimated.
    pub eta: Option<Duration>,
}

/// A destination that already exists.
#[derive(Clone, Debug)]
pub struct Conflict {
    pub src: PathBuf,
    pub dst: PathBuf,
    pub src_meta: Entry,
    pub dst_meta: Entry,
    /// True when both items are folders, so [`Resolution::Merge`] is possible.
    pub is_dir: bool,
    /// The job asking.
    pub kind: JobKind,
}

/// How to resolve a [`Conflict`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// Keep both: the new item gets a Keep Both name (`name 2.ext`).
    KeepBoth,
    /// Replace the existing item (safely: the new item is written to a temporary sibling and
    /// swapped in; the old item is deleted only after that succeeded).
    Replace,
    /// Skip this item.
    Skip,
    /// Stop the job (items already done stay).
    Stop,
    /// Merge folders: copy/move the contents into the existing folder, asking again for items
    /// that exist in both. Only valid when [`Conflict::is_dir`] is true (treated as Stop
    /// otherwise).
    Merge,
}

/// The answer to a [`ConflictRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConflictAnswer {
    pub resolution: Resolution,
    /// Use the same resolution for the remaining conflicts of this job (a Merge applies to the
    /// remaining folder conflicts; file conflicts are still asked).
    pub apply_to_all: bool,
}

/// A conflict waiting for an answer.
pub struct ConflictRequest {
    pub job_id: JobId,
    pub conflict: Conflict,
    pub(crate) reply: crossbeam_channel::Sender<ConflictAnswer>,
}

impl ConflictRequest {
    /// Answer the conflict. Can be called from any thread.
    pub fn reply(self, resolution: Resolution, apply_to_all: bool) {
        let _ = self.reply.send(ConflictAnswer { resolution, apply_to_all });
    }
}

impl std::fmt::Debug for ConflictRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConflictRequest").field("job_id", &self.job_id).field("conflict", &self.conflict).finish()
    }
}

/// What to do about a failed item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorChoice {
    /// Try the item again (only when [`ErrorRequest::can_retry`]).
    Retry,
    /// Skip the item and continue.
    Skip,
    /// Stop the job.
    Stop,
    /// Delete the item permanently instead of trashing it (only when
    /// [`ErrorRequest::can_delete_immediately`], i.e. for [`ErrorCode::TrashUnavailable`](crate::ErrorCode::TrashUnavailable)).
    DeleteImmediately,
}

/// The answer to an [`ErrorRequest`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ErrorAnswer {
    pub choice: ErrorChoice,
    /// Use the same choice for further errors of this job (Retry is never repeated
    /// automatically).
    pub apply_to_all: bool,
}

/// An item that failed, waiting for a decision.
pub struct ErrorRequest {
    pub job_id: JobId,
    pub kind: JobKind,
    pub error: FsError,
    /// The item being processed, when available. The error's own path identifies the failure.
    pub current: PathBuf,
    pub can_retry: bool,
    pub can_delete_immediately: bool,
    pub(crate) reply: crossbeam_channel::Sender<ErrorAnswer>,
}

impl ErrorRequest {
    /// Answer the error. Can be called from any thread.
    pub fn reply(self, choice: ErrorChoice, apply_to_all: bool) {
        let _ = self.reply.send(ErrorAnswer { choice, apply_to_all });
    }
}

impl std::fmt::Debug for ErrorRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ErrorRequest").field("job_id", &self.job_id).field("error", &self.error).field("can_retry", &self.can_retry).finish()
    }
}

/// How a job ended.
#[derive(Clone, Debug, PartialEq)]
pub enum JobStatus {
    /// Everything was processed (some items may have been skipped, see [`JobReport::skipped`]).
    Completed,
    /// Cancelled with [`OpsEngine::cancel`].
    Cancelled,
    /// The user chose Stop in a conflict or error.
    Stopped,
    /// The job could not run at all.
    Failed(FsError),
}

/// Sent when a job ends.
#[derive(Clone, Debug)]
pub struct JobReport {
    pub job_id: JobId,
    pub kind: JobKind,
    pub origin: Origin,
    pub status: JobStatus,
    /// The items the job produced or changed, at their new paths (for selecting them).
    pub results: Vec<PathBuf>,
    /// Errors of items the user (or apply-to-all) chose to skip.
    pub skipped: Vec<FsError>,
    /// How to undo what was done (also for partially completed jobs).
    pub undo: Option<UndoRecord>,
}

/// A reversible change made by a job.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Items were created (copies, duplicates, new folders, aliases, archives…). Undo trashes
    /// them.
    Created { paths: Vec<PathBuf> },
    /// Items were moved or renamed (`from`, `to`). Undo moves them back.
    Moved { pairs: Vec<(PathBuf, PathBuf)> },
    /// Items were moved to the Trash. Undo puts them back.
    Trashed { items: Vec<TrashedItem> },
    /// Items were put back from the Trash. Undo trashes them again.
    Restored { paths: Vec<PathBuf> },
    /// Tags were changed: `(path, old tags, new tags)`.
    Tags { items: Vec<(PathBuf, Vec<String>, Vec<String>)> },
    /// Permissions were changed: `(path, old mode, new mode)` (permission bits only).
    Permissions { items: Vec<(PathBuf, u32, u32)> },
    /// Several changes, in the order they were made.
    Compound(Vec<Change>),
}

/// What an undo menu item is called, and how to undo the change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoRecord {
    /// The action name without the "Undo"/"Redo" prefix, e.g. `Move of “a.txt”`,
    /// `Copy of 3 Items`, `Rename`.
    pub title: String,
    pub change: Change,
}

/// Engine callbacks. Every callback is optional; unset conflict and error callbacks answer
/// Stop (so nothing is ever overwritten without a decision).
#[derive(Default)]
pub struct Callbacks {
    pub(crate) progress: Option<Box<dyn Fn(Progress) + Send>>,
    pub(crate) conflict: Option<Box<dyn Fn(ConflictRequest) + Send>>,
    pub(crate) error: Option<Box<dyn Fn(ErrorRequest) + Send>>,
    pub(crate) finished: Option<Box<dyn Fn(JobReport) + Send>>,
}

impl Callbacks {
    pub fn new() -> Callbacks {
        Callbacks::default()
    }

    pub fn on_progress(mut self, f: impl Fn(Progress) + Send + 'static) -> Callbacks {
        self.progress = Some(Box::new(f));
        self
    }

    pub fn on_conflict(mut self, f: impl Fn(ConflictRequest) + Send + 'static) -> Callbacks {
        self.conflict = Some(Box::new(f));
        self
    }

    pub fn on_error(mut self, f: impl Fn(ErrorRequest) + Send + 'static) -> Callbacks {
        self.error = Some(Box::new(f));
        self
    }

    pub fn on_finished(mut self, f: impl Fn(JobReport) + Send + 'static) -> Callbacks {
        self.finished = Some(Box::new(f));
        self
    }
}

/// Items created by a job, for undo titles.
pub(crate) fn items_title(verb: &str, paths: &[PathBuf]) -> String {
    match paths {
        [one] => format!("{verb} of “{}”", crate::error::display_name(one)),
        _ => format!("{verb} of {} Items", paths.len()),
    }
}

/// Name helper shared by jobs.
pub(crate) fn file_name(p: &std::path::Path) -> OsString {
    p.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| p.as_os_str().to_os_string())
}
