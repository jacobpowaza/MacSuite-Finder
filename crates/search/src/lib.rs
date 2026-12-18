//! Search engine for MacSuite Finder.
//!
//! * A compact in-memory **file-name index** of configurable roots, crawled in parallel at low
//!   priority, persisted to a checksummed snapshot, kept current with inotify (polling folders
//!   beyond the watch budget) and reconciled at startup by directory mtimes.
//! * A **query language** with Finder-style text plus filters (`kind:`, `ext:`, `size:`,
//!   `modified:`, `created:`, `tag:`, `in:`, `perm:`, `type:`, …), boolean operators and
//!   substring / fuzzy / glob / regex matching, ranked with recency, depth and frecency, with
//!   highlight ranges.
//! * **Live search** for folders outside the index.
//! * **Full-text search** built on ripgrep's searcher, with document text extraction and an
//!   optional trigram **content index**.
//! * **Saved searches**, a **command palette** ranker and an **open at line** helper.
//!
//! The entry point is [`SearchService`].

// Nested `if let` blocks are kept where they read more clearly than let-chains.
#![allow(clippy::collapsible_if)]
// Highlight ranges are naturally `Vec<Range<usize>>`, often with a single element.
#![allow(clippy::single_range_in_vec_init)]

#[doc(hidden)]
pub mod bench_support;
pub mod config;
pub mod content;
pub mod editor;
pub mod exclude;
pub mod extract;
pub mod fuzzy;
pub mod grep;
pub mod history;
pub mod index;
pub mod kind;
pub mod palette;
pub mod paths;
pub mod query;
pub mod saved;
mod service;
pub mod sys;

pub use config::Config;
pub use content::ContentStatus;
pub use editor::{EditorCommand, open_at_line};
pub use grep::{ContextLine, FileMatches, GrepBatch, GrepMode, GrepQuery, GrepStats, LineMatch};
pub use index::engine::{IndexState, IndexStatus, WatchMode};
pub use kind::Kind;
pub use palette::{PaletteHit, PaletteItem, PaletteKind};
pub use query::exec::{Hit, ResultBatch, ResultSource};
pub use query::{CaseMode, MatchMode, Query, QueryOptions, Scope, SortOrder};
pub use saved::{SavedError, SavedSearch, SavedSearches};
pub use service::{QueryHandle, SearchService};
