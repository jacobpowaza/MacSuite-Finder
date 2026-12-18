//! Filesystem backend for MacSuite Finder.
//!
//! Everything here is UI-agnostic and never blocks the caller for I/O that may be slow: long
//! work runs on worker threads and reports through callbacks.
//!
//! * [`dir`] — asynchronous directory listing and watching;
//! * [`entry`], [`mime`] — item metadata and content types;
//! * [`ops`] — the file operations engine ([`OpsEngine`]): copy, move, trash, rename,
//!   compress/expand, … with progress, conflicts, errors, cancel and pause;
//! * [`trash`] — the freedesktop.org Trash;
//! * [`undo`] — undo/redo of operations;
//! * [`tags`] — Finder tags and comments (extended attributes);
//! * [`sizes`] — recursive folder sizes;
//! * [`mod@mounts`] — mounted file systems;
//! * [`archive`] — archives as read-only folders (listing, tree, extraction cache).

pub mod archive;
pub mod dir;
pub mod entry;
pub mod error;
pub mod mime;
pub mod mounts;
pub mod ops;
pub mod sizes;
pub mod tags;
pub(crate) mod timefmt;
pub mod trash;
pub mod undo;

pub use dir::{DirEvent, DirHandle, open_dir};
pub use entry::{Entry, FileKind};
pub use error::{ErrorCode, FsError};
pub use mounts::{Mount, is_on_remote_volume, mount_for_path, mounts};
pub use ops::names;
pub use ops::{
    AddPosition, ArchiveFormat, Callbacks, Change, Conflict, ConflictAnswer, ConflictRequest, EngineConfig, ErrorAnswer, ErrorChoice, ErrorRequest, JobId,
    JobKind, JobReport, JobSpec, JobStatus, ModeChange, NameFormat, OpsEngine, Origin, Phase, Progress, RenameRule, Resolution, UndoRecord, archive_format,
    batch_rename_preview,
};
pub use ops::{PreviewRow, RenameBatch, RenameItem, RenameProblem, RenameSpec, SequenceOrder, can_apply, rename};
pub use archive::{ArchiveEntry, ArchiveEntryKind, ArchiveNode, ArchiveTree, ListEvent, ListHandle, ListSummary, is_browsable_archive, is_browsable_mime};
pub use sizes::{
    FolderSizeOutcome, FolderSizeResult, FolderSizeService, ScanHandle, ScanOptions, SizeHandle, SizeReport, SizeTotals, SkipReason, UsageKind, UsageNode,
    UsageSnapshot, calculate_sizes, calculate_sizes_sync, scan_tree,
};
pub use tags::{TagColor, add_tag, color_mask, read_comment, read_tags, remove_tag, write_comment, write_tags};
pub use trash::{Trash, TrashDir, TrashDirKind, TrashInfo, TrashItem, TrashedItem, Volumes, trash_item_count};
pub use undo::{UndoRequest, UndoStack};
