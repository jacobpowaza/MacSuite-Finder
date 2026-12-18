//! Action sources. Each scanner reads one format, maps it onto [`crate::Action`] and reports the
//! files whose metadata decides whether the result is still current.

pub(crate) mod custom;
pub(crate) mod dolphin;
pub(crate) mod extension;
pub(crate) mod nautilus;
pub(crate) mod thunar;

use std::path::PathBuf;

use crate::model::{Action, Problem};

/// Metadata of an installed extension (Settings ▸ Actions ▸ Extensions).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionInfo {
    /// The extension folder's name.
    pub id: String,
    pub name: String,
    pub description: String,
    pub version: String,
    pub dir: PathBuf,
}

/// The result of scanning one source.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scan {
    pub actions: Vec<Action>,
    pub problems: Vec<Problem>,
    /// Paths (existing or not) whose change invalidates this scan.
    pub watch: Vec<PathBuf>,
    pub extensions: Vec<ExtensionInfo>,
}

/// Sorted directory entries (names starting with '.' skipped); empty when unreadable.
pub(crate) fn sorted_entries(dir: &std::path::Path) -> Vec<std::fs::DirEntry> {
    let mut v: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.filter_map(Result::ok).filter(|e| !e.file_name().as_encoded_bytes().starts_with(b".")).collect(),
        Err(_) => return Vec::new(),
    };
    v.sort_by_key(|e| e.file_name());
    v
}

pub(crate) fn is_executable(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.is_file() && m.permissions().mode() & 0o111 != 0
}
