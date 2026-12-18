//! Status values and per-folder aggregation.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::porcelain::Entry;

/// Status of one item in a folder view. The derived order is the "strength" used to aggregate
/// folders: `Conflicted > Modified > Renamed > Added > Untracked > Deleted > Ignored > Clean`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum GitStatus {
    /// Tracked and unchanged, or a folder with nothing to report.
    Clean,
    /// Matches an ignore rule (only reported for the item itself, never inherited by folders
    /// from their contents).
    Ignored,
    /// Removed from the index or the work tree. Such items are normally not on disk, so views
    /// rarely see it; inside a subfolder it makes that folder `Modified`.
    Deleted,
    Untracked,
    /// New in the index (`git add`), including copies.
    Added,
    /// Renamed in the index; the new name carries this status.
    Renamed,
    Modified,
    /// Unmerged paths during a merge/rebase/cherry-pick.
    Conflicted,
}

impl GitStatus {
    /// Whether the item should carry a badge (everything except `Clean` and `Ignored`).
    pub fn is_change(self) -> bool {
        !matches!(self, GitStatus::Clean | GitStatus::Ignored)
    }

    /// What a folder shows for a status found somewhere inside it.
    fn as_folder_content(self) -> Option<GitStatus> {
        match self {
            GitStatus::Ignored | GitStatus::Clean => None,
            GitStatus::Deleted => Some(GitStatus::Modified),
            s => Some(s),
        }
    }
}

/// What `HEAD` points at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Head {
    Branch(String),
    /// A branch with no commits yet (fresh `git init`).
    Unborn(String),
    /// Detached HEAD: the abbreviated (7 hex digits) commit id.
    Detached(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BranchInfo {
    pub head: Option<Head>,
    /// Upstream branch, e.g. `origin/main`.
    pub upstream: Option<String>,
    /// Commits (ahead, behind) relative to the upstream; `None` without an upstream, when the
    /// upstream is gone, or when ahead/behind is turned off in [`crate::StatusConfig`].
    pub ahead_behind: Option<(u32, u32)>,
}

impl BranchInfo {
    /// The text for the status bar: the branch name, or the short commit id when detached.
    pub fn label(&self) -> Option<&str> {
        match self.head.as_ref()? {
            Head::Branch(n) | Head::Unborn(n) | Head::Detached(n) => Some(n),
        }
    }
}

/// Git status of one folder's direct children.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FolderStatus {
    /// The folder as the caller passed it.
    pub folder: PathBuf,
    /// Non-clean direct children by file name. Folders carry the strongest status of their
    /// contents. Use [`status_of`](Self::status_of) rather than indexing directly.
    pub children: HashMap<OsString, GitStatus>,
    /// Set when the folder itself is untracked or ignored (it lies inside an untracked or
    /// ignored directory): every child without its own entry has this status.
    pub inherited: Option<GitStatus>,
    pub branch: BranchInfo,
    /// Changed paths at or below this folder (renames count once; ignored paths not at all).
    /// At the work-tree root this is the repository-wide count.
    pub change_count: usize,
}

impl FolderStatus {
    /// Status for the direct child `name`.
    pub fn status_of(&self, name: &OsStr) -> GitStatus {
        self.children
            .get(name)
            .copied()
            .or(self.inherited)
            .unwrap_or(GitStatus::Clean)
    }

    /// Status-bar text in the spec's format, e.g. `"main · 3 changes"` (without the branch
    /// symbol, which the UI draws). `None` when there is no branch name.
    pub fn summary(&self) -> Option<String> {
        let label = self.branch.label()?;
        Some(match self.change_count {
            0 => label.to_string(),
            1 => format!("{label} · 1 change"),
            n => format!("{label} · {n} changes"),
        })
    }

    /// Builds the folder's view from parsed entries. `rel` is the folder relative to the work
    /// tree (empty for the root).
    pub(crate) fn from_entries(
        folder: PathBuf,
        rel: &Path,
        entries: &[Entry],
        branch: BranchInfo,
    ) -> Self {
        let rel = rel.as_os_str().as_bytes();
        let mut children: HashMap<OsString, GitStatus> = HashMap::new();
        let mut inherited: Option<GitStatus> = None;
        let mut change_count = 0;
        for e in entries {
            let path = e.path.strip_suffix(b"/").unwrap_or(&e.path);
            let rest: &[u8] = if rel.is_empty() {
                path
            } else if path.len() > rel.len() && path.starts_with(rel) && path[rel.len()] == b'/' {
                &path[rel.len() + 1..]
            } else if path == rel
                || (rel.len() > path.len() && rel.starts_with(path) && rel[path.len()] == b'/')
            {
                // A collapsed directory entry covering the whole folder (`? newdir/` while
                // showing `newdir/sub`), or the folder itself being ignored.
                inherited = inherited.max(Some(e.status));
                change_count += usize::from(e.counted);
                continue;
            } else {
                continue;
            };
            if rest.is_empty() {
                continue;
            }
            change_count += usize::from(e.counted);
            let (name, nested) = match rest.iter().position(|&b| b == b'/') {
                Some(i) => (&rest[..i], true),
                None => (rest, false),
            };
            let status = if nested {
                e.status.as_folder_content()
            } else {
                Some(e.status)
            };
            if let Some(s) = status {
                let slot = children
                    .entry(OsString::from_vec(name.to_vec()))
                    .or_insert(GitStatus::Clean);
                *slot = (*slot).max(s);
            }
        }
        FolderStatus {
            folder,
            children,
            inherited,
            branch,
            change_count,
        }
    }
}

/// Why status isn't shown. The UI shows nothing (or "status unavailable" for `TimedOut`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// No `git` executable was found.
    GitMissing,
    /// `git status` did not finish within the time budget and was stopped. While the repository
    /// is cooling down after a timeout, new requests get this immediately.
    TimedOut { budget: Duration },
    /// The folder is not inside the repository's work tree.
    OutsideWorkTree,
    /// The repository's own configuration names a command we refuse to neutralise safely.
    UnsafeConfig { detail: String },
    /// `git` failed (dubious ownership, corrupt index, …). `detail` is git's message.
    Failed { detail: String },
}

impl Unavailable {
    /// A Finder-style sentence for the UI.
    pub fn user_message(&self) -> String {
        match self {
            Unavailable::GitMissing => "Git status isn’t shown because Git isn’t installed.".into(),
            Unavailable::TimedOut { budget } => format!(
                "Git status is unavailable because the repository took longer than {:.1} seconds to check.",
                budget.as_secs_f32()
            ),
            Unavailable::OutsideWorkTree => "Git status isn’t shown because this folder isn’t part of the repository’s working tree.".into(),
            Unavailable::UnsafeConfig { .. } => "Git status isn’t shown because the repository’s configuration runs commands that can’t be disabled safely.".into(),
            Unavailable::Failed { .. } => "Git status is unavailable because Git couldn’t read the repository.".into(),
        }
    }
}

impl fmt::Display for Unavailable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.user_message())?;
        match self {
            Unavailable::UnsafeConfig { detail } | Unavailable::Failed { detail }
                if !detail.is_empty() =>
            {
                write!(f, " ({detail})")
            }
            _ => Ok(()),
        }
    }
}

impl std::error::Error for Unavailable {}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(path: &str, status: GitStatus) -> Entry {
        Entry {
            path: path.as_bytes().to_vec(),
            status,
            counted: status != GitStatus::Ignored,
        }
    }

    #[test]
    fn aggregates_by_priority() {
        let entries = vec![
            e("a/x", GitStatus::Untracked),
            e("a/y/z", GitStatus::Modified),
            e("a/w", GitStatus::Added),
            e("b/old", GitStatus::Deleted),
            e("c/deep/ign.o", GitStatus::Ignored),
            e("d", GitStatus::Ignored),
            e("e/", GitStatus::Untracked),
            e("f/r", GitStatus::Renamed),
            e("f/c", GitStatus::Conflicted),
            e("g", GitStatus::Deleted),
            e("g", GitStatus::Untracked),
        ];
        let fs = FolderStatus::from_entries(
            PathBuf::from("/r"),
            Path::new(""),
            &entries,
            BranchInfo::default(),
        );
        let s = |n: &str| fs.status_of(OsStr::new(n));
        assert_eq!(s("a"), GitStatus::Modified);
        assert_eq!(s("b"), GitStatus::Modified);
        assert_eq!(s("c"), GitStatus::Clean);
        assert_eq!(s("d"), GitStatus::Ignored);
        assert_eq!(s("e"), GitStatus::Untracked);
        assert_eq!(s("f"), GitStatus::Conflicted);
        assert_eq!(s("g"), GitStatus::Untracked);
        assert_eq!(s("zzz"), GitStatus::Clean);
        assert_eq!(fs.change_count, 9);
    }

    #[test]
    fn subfolder_scoping_and_inheritance() {
        let entries = vec![
            e("src/a.rs", GitStatus::Modified),
            e("srcx/b.rs", GitStatus::Modified),
            e("newdir/", GitStatus::Untracked),
            e("target/", GitStatus::Ignored),
        ];
        let fs = FolderStatus::from_entries(
            "/r/src".into(),
            Path::new("src"),
            &entries,
            BranchInfo::default(),
        );
        assert_eq!(fs.status_of(OsStr::new("a.rs")), GitStatus::Modified);
        assert_eq!(fs.status_of(OsStr::new("b.rs")), GitStatus::Clean);
        assert_eq!(fs.change_count, 1);
        assert_eq!(fs.inherited, None);

        let fs = FolderStatus::from_entries(
            "/r/newdir/sub".into(),
            Path::new("newdir/sub"),
            &entries,
            BranchInfo::default(),
        );
        assert_eq!(fs.status_of(OsStr::new("anything")), GitStatus::Untracked);
        assert_eq!(fs.change_count, 1);

        let fs = FolderStatus::from_entries(
            "/r/target".into(),
            Path::new("target"),
            &entries,
            BranchInfo::default(),
        );
        assert_eq!(fs.status_of(OsStr::new("debug")), GitStatus::Ignored);
        assert_eq!(fs.change_count, 0);
    }

    #[test]
    fn summary_text() {
        let mut fs =
            FolderStatus::from_entries("/r".into(), Path::new(""), &[], BranchInfo::default());
        assert_eq!(fs.summary(), None);
        fs.branch.head = Some(Head::Branch("main".into()));
        assert_eq!(fs.summary().as_deref(), Some("main"));
        fs.change_count = 3;
        assert_eq!(fs.summary().as_deref(), Some("main · 3 changes"));
    }
}
