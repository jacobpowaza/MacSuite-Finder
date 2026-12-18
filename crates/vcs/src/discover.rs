//! Repository discovery without spawning `git`.
//!
//! Mirrors git's own discovery closely enough that the repository we find is the one `git -C
//! <work tree>` will use: walk up from the folder looking for a `.git` directory or a `.git` file
//! containing `gitdir: <path>` (linked worktrees, submodules, `--separate-git-dir`), stop at
//! filesystem boundaries unless `GIT_DISCOVERY_ACROSS_FILESYSTEM` is set, and honour
//! `GIT_CEILING_DIRECTORIES`.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How a work tree is attached to its git directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RepoKind {
    /// `<work tree>/.git` is the git directory itself.
    Main,
    /// A linked worktree (`git worktree add`): `.git` is a file pointing at
    /// `<common dir>/worktrees/<name>`.
    LinkedWorktree,
    /// A submodule: `.git` is a file pointing into the superproject's `.git/modules/…`.
    Submodule,
    /// `.git` is a file pointing at a git directory elsewhere (`git init --separate-git-dir`).
    SeparateGitDir,
}

/// A Git work tree found by [`repo_for`]. Cheap to clone; equality and hashing use all fields,
/// and [`RepoInfo::git_dir`] alone identifies the repository uniquely.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct RepoInfo {
    work_tree: PathBuf,
    git_dir: PathBuf,
    common_dir: PathBuf,
    kind: RepoKind,
}

/// A directory a caller should watch so that status refreshes after git commands
/// (`git add`, `commit`, `checkout`, `fetch`, …). See [`RepoInfo::watch_dirs`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchDir {
    pub path: PathBuf,
    /// Whether events in subdirectories matter (branch names with `/` create subfolders).
    pub recursive: bool,
}

impl RepoInfo {
    /// The top of the work tree (canonical path).
    pub fn work_tree(&self) -> &Path {
        &self.work_tree
    }

    /// The per-worktree git directory: holds `HEAD` and `index`.
    pub fn git_dir(&self) -> &Path {
        &self.git_dir
    }

    /// The shared git directory: holds `config`, `refs/`, `packed-refs`, `objects/`. Equal to
    /// [`git_dir`](Self::git_dir) except for linked worktrees.
    pub fn common_dir(&self) -> &Path {
        &self.common_dir
    }

    pub fn kind(&self) -> RepoKind {
        self.kind
    }

    /// The path of `folder` relative to the work tree, or `None` if it is outside it (or inside
    /// the `.git` directory). The work tree itself gives an empty path.
    pub fn relative_path(&self, folder: &Path) -> Option<PathBuf> {
        let rel = folder.strip_prefix(&self.work_tree).ok()?;
        if rel.components().next() == Some(Component::Normal(OsStr::new(".git"))) {
            return None;
        }
        if rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return None;
        }
        Some(rel.to_path_buf())
    }

    /// Directories whose changes mean "git state changed" even though nothing in the shown
    /// folder changed: the git dir (`index`, `HEAD`, `MERGE_HEAD`, …), the common dir
    /// (`packed-refs`, `FETCH_HEAD`), and `refs/heads` + `refs/remotes` (branch tips and
    /// upstreams, for ahead/behind). Filter events with [`is_relevant_change`](Self::is_relevant_change).
    ///
    /// Changes inside the work tree are covered by the caller's ordinary folder watch; edits
    /// deeper than the shown folder (which change a subfolder's aggregate badge) are not, so
    /// also refresh on window focus as the design spec says.
    pub fn watch_dirs(&self) -> Vec<WatchDir> {
        let mut dirs = vec![WatchDir {
            path: self.git_dir.clone(),
            recursive: false,
        }];
        if self.common_dir != self.git_dir {
            dirs.push(WatchDir {
                path: self.common_dir.clone(),
                recursive: false,
            });
        }
        for sub in ["refs/heads", "refs/remotes"] {
            dirs.push(WatchDir {
                path: self.common_dir.join(sub),
                recursive: true,
            });
        }
        dirs
    }

    /// Whether an fs-watch event for `path` (inside one of [`watch_dirs`](Self::watch_dirs))
    /// can change status. Lock files and object writes are ignored; the rename that publishes
    /// a lock file fires an event for the final name.
    pub fn is_relevant_change(&self, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(OsStr::to_str) else {
            return false;
        };
        if name.ends_with(".lock") {
            return false;
        }
        if path.starts_with(self.common_dir.join("refs")) {
            return true;
        }
        let parent = path.parent();
        if parent == Some(self.git_dir.as_path()) || parent == Some(self.common_dir.as_path()) {
            return matches!(
                name,
                "index"
                    | "HEAD"
                    | "ORIG_HEAD"
                    | "MERGE_HEAD"
                    | "CHERRY_PICK_HEAD"
                    | "REVERT_HEAD"
                    | "REBASE_HEAD"
                    | "FETCH_HEAD"
                    | "packed-refs"
                    | "config"
            );
        }
        false
    }
}

const CACHE_TTL: Duration = Duration::from_secs(2);
const CACHE_MAX: usize = 4096;

type Cache = Mutex<HashMap<PathBuf, (Option<RepoInfo>, Instant)>>;

fn cache() -> &'static Cache {
    static CACHE: OnceLock<Cache> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Finds the Git work tree containing `path` (a directory or file). No subprocess: a few
/// `stat`s per ancestor plus reading `.git` files. Results (including "not a repository") are
/// cached per path for 2 seconds, so calling this on every navigation is cheap; `git init` or
/// `rm -rf .git` shows up after at most that long (or immediately after
/// [`forget_cached_repos`]).
///
/// Returns `None` for paths inside a `.git` directory, bare repositories, and folders that do
/// not exist. Like git, stops at filesystem boundaries (unless `GIT_DISCOVERY_ACROSS_FILESYSTEM`
/// is true) and at `GIT_CEILING_DIRECTORIES`. A stalled network mount can block the stat calls,
/// so callers on such mounts should call this from a worker.
pub fn repo_for(path: &Path) -> Option<RepoInfo> {
    let now = Instant::now();
    if let Some((hit, at)) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(path)
        && now.duration_since(*at) < CACHE_TTL
    {
        return hit.clone();
    }
    let found = discover_uncached(path);
    let mut c = cache().lock().unwrap_or_else(|e| e.into_inner());
    if c.len() >= CACHE_MAX {
        c.retain(|_, (_, at)| now.duration_since(*at) < CACHE_TTL);
        if c.len() >= CACHE_MAX {
            c.clear();
        }
    }
    c.insert(path.to_path_buf(), (found.clone(), now));
    found
}

/// Drops every cached [`repo_for`] result.
pub fn forget_cached_repos() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

/// [`repo_for`] without the cache.
pub fn discover_uncached(path: &Path) -> Option<RepoInfo> {
    let start = fs::canonicalize(path).ok()?;
    let start = if fs::metadata(&start).ok()?.is_dir() {
        start
    } else {
        start.parent()?.to_path_buf()
    };
    let across_fs = env_bool("GIT_DISCOVERY_ACROSS_FILESYSTEM");
    let ceilings = ceiling_dirs();
    let start_dev = fs::metadata(&start).ok()?.dev();

    let mut dir: &Path = &start;
    let mut below: Option<&OsStr> = None; // the component of `start` directly below `dir`
    loop {
        if let Some(found) = probe(dir) {
            if below == Some(OsStr::new(".git")) {
                return None; // inside the git directory itself
            }
            return found;
        }
        // Inside a git dir reached by other means (e.g. `.git/modules/x`): git treats it as not
        // being a work tree.
        if dir.file_name() == Some(OsStr::new(".git")) {
            return None;
        }
        let parent = dir.parent()?;
        if ceilings.iter().any(|c| c == parent) {
            return None;
        }
        if !across_fs && fs::metadata(parent).ok()?.dev() != start_dev {
            return None;
        }
        below = dir.file_name();
        dir = parent;
    }
}

/// Looks for `dir/.git`. `None` = keep walking; `Some(None)` = stop (a `.git` that isn't a
/// usable repository, which git would also stop at with an error); `Some(Some(_))` = found.
fn probe(dir: &Path) -> Option<Option<RepoInfo>> {
    let dot_git = dir.join(".git");
    let meta = fs::metadata(&dot_git).ok()?;
    if meta.is_dir() {
        if !is_git_dir(&dot_git) {
            return None; // a stray `.git` folder: git keeps walking too
        }
        let common = common_dir_of(&dot_git);
        let kind = if common != dot_git {
            RepoKind::LinkedWorktree
        } else {
            RepoKind::Main
        };
        return Some(Some(RepoInfo {
            work_tree: dir.to_path_buf(),
            git_dir: dot_git,
            common_dir: common,
            kind,
        }));
    }
    if meta.is_file() {
        let git_dir = read_gitfile(&dot_git, dir)?;
        if !is_git_dir(&git_dir) {
            return Some(None);
        }
        let common = common_dir_of(&git_dir);
        let kind = if common != git_dir {
            RepoKind::LinkedWorktree
        } else if git_dir.components().any(|c| c.as_os_str() == "modules") {
            RepoKind::Submodule
        } else {
            RepoKind::SeparateGitDir
        };
        return Some(Some(RepoInfo {
            work_tree: dir.to_path_buf(),
            git_dir,
            common_dir: common,
            kind,
        }));
    }
    None
}

/// Parses a `.git` file (`gitdir: <path>`, relative paths are relative to the file's folder).
fn read_gitfile(file: &Path, dir: &Path) -> Option<PathBuf> {
    let meta = fs::metadata(file).ok()?;
    if meta.len() > 64 * 1024 {
        return None;
    }
    let text = fs::read_to_string(file).ok()?;
    let target = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if target.is_empty() {
        return None;
    }
    let p = Path::new(target);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        dir.join(p)
    };
    fs::canonicalize(joined).ok()
}

/// Same test git uses (`is_git_directory`): a `HEAD`, plus `objects/` and `refs/` either here or
/// in the common dir.
fn is_git_dir(dir: &Path) -> bool {
    if !dir.join("HEAD").is_file() {
        return false;
    }
    let common = common_dir_of(dir);
    common.join("objects").is_dir() && common.join("refs").is_dir()
}

/// `<git dir>/commondir` names the shared directory for linked worktrees.
fn common_dir_of(git_dir: &Path) -> PathBuf {
    let Ok(text) = fs::read_to_string(git_dir.join("commondir")) else {
        return git_dir.to_path_buf();
    };
    let t = text.trim_end_matches(['\n', '\r']);
    if t.is_empty() {
        return git_dir.to_path_buf();
    }
    let p = Path::new(t);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        git_dir.join(p)
    };
    fs::canonicalize(joined).unwrap_or_else(|_| git_dir.to_path_buf())
}

fn env_bool(name: &str) -> bool {
    std::env::var(name)
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

fn ceiling_dirs() -> Vec<PathBuf> {
    let Some(v) = std::env::var_os("GIT_CEILING_DIRECTORIES") else {
        return Vec::new();
    };
    std::env::split_paths(&v)
        .filter(|p| p.is_absolute())
        .map(|p| fs::canonicalize(&p).unwrap_or(p))
        .collect()
}
