# vcs: Git status for folder views

This crate backs the Git badges and the "⎇ main · 3 changes" status-bar segment (design spec §4).
- It finds repositories without starting a process.
- It runs the `git` CLI on worker threads at idle priority, with a time budget, a per-repository
  throttle and generation numbers.
- Outside repositories it costs nothing. If `git` isn't installed, every entry point returns
  `None` or `Unavailable::GitMissing` quietly.

Dependencies: `libc` and `log` (dev: `tempfile`). There's no libgit2 or gix (see "Why the git CLI").

## API

```rust
// Discovery: no subprocess. Cached per path for 2 s.
pub fn repo_for(path: &Path) -> Option<RepoInfo>;
pub fn discover_uncached(path: &Path) -> Option<RepoInfo>;
pub fn forget_cached_repos();
pub fn find_git() -> Option<PathBuf>;            // $PATH search, no subprocess

impl RepoInfo {
    pub fn work_tree(&self) -> &Path;            // canonical
    pub fn git_dir(&self) -> &Path;              // per-worktree: HEAD, index
    pub fn common_dir(&self) -> &Path;           // shared: config, refs, packed-refs
    pub fn kind(&self) -> RepoKind;              // Main | LinkedWorktree | Submodule | SeparateGitDir
    pub fn relative_path(&self, folder: &Path) -> Option<PathBuf>;
    pub fn watch_dirs(&self) -> Vec<WatchDir>;   // WatchDir { path, recursive }
    pub fn is_relevant_change(&self, path: &Path) -> bool;
}

// The service.
impl StatusService {
    pub fn new(config: StatusConfig, on_update: impl Fn(StatusUpdate) + Send + 'static) -> Self;
    pub fn is_available(&self) -> bool;          // git found?
    pub fn config(&self) -> &StatusConfig;
    pub fn subscribe(&self, repo: &RepoInfo, folder: &Path) -> Option<Subscription>;
    pub fn invalidate(&self, repo: &RepoInfo) -> Option<u64>;   // returns the generation
    pub fn invalidate_all(&self);                // e.g. on window focus
}
impl Subscription {                              // drop it to stop updates for the folder
    pub fn folder(&self) -> &Path;
    pub fn repo(&self) -> &RepoInfo;
    pub fn invalidate(&self) -> Option<u64>;
}
pub struct StatusUpdate {
    pub repo: RepoInfo,
    pub folder: PathBuf,                         // exactly as subscribed
    pub generation: u64,
    pub outcome: Result<FolderStatus, Unavailable>,
    pub elapsed: Duration,
}

// Blocking variant, for workers, tests and benchmarks.
pub fn status_blocking(repo: &RepoInfo, folder: &Path, config: &StatusConfig)
    -> Result<FolderStatus, Unavailable>;

pub struct FolderStatus {
    pub folder: PathBuf,
    pub children: HashMap<OsString, GitStatus>,  // non-clean direct children only
    pub inherited: Option<GitStatus>,            // folder lies inside an untracked/ignored dir
    pub branch: BranchInfo,                      // head: Option<Head>, upstream, ahead_behind
    pub change_count: usize,
}
impl FolderStatus {
    pub fn status_of(&self, name: &OsStr) -> GitStatus;   // use this, not `children` directly
    pub fn summary(&self) -> Option<String>;              // "main · 3 changes"
}
pub enum GitStatus { Clean, Ignored, Deleted, Untracked, Added, Renamed, Modified, Conflicted } // Ord = strength
pub enum Head { Branch(String), Unborn(String), Detached(String /* 7-hex id */) }
pub enum Unavailable { GitMissing, TimedOut { budget }, OutsideWorkTree, UnsafeConfig { detail }, Failed { detail } }
impl Unavailable { pub fn user_message(&self) -> String; }   // Finder-style sentence

pub struct StatusConfig {          // Default:
    pub time_budget: Duration,     // 2 s
    pub min_interval: Duration,    // 300 ms
    pub timeout_cooldown: Duration,// 30 s
    pub ahead_behind: bool,        // true
    pub report_ignored: bool,      // true
    pub idle_priority: bool,       // true
    pub trust_repo_config: bool,   // false
    pub git_program: Option<PathBuf>, // None = $PATH
}
```

### Typical use in the app

```rust
let svc = vcs::StatusService::new(Default::default(), move |u| waker.send(AppMsg::GitStatus(u)));
// On navigation (cheap enough for the UI thread on local disks):
pane.git = vcs::repo_for(&folder).and_then(|r| svc.subscribe(&r, &folder));  // drops the old one
// On fs-watch events for the shown folder, events in repo.watch_dirs() that pass
// repo.is_relevant_change(), and window focus:
svc.invalidate(&repo);   // or svc.invalidate_all() on focus
// In the event loop: ignore updates whose `folder` the pane no longer shows.
```

## Behaviour

**Status per child.** The service makes one `git status --porcelain=v2 -z --branch
--untracked-files=normal --ignored=matching --ignore-submodules=dirty -- <folder>…` run per
repository. Pathspecs are literal (`GIT_LITERAL_PATHSPECS=1`), so a folder named `g[x]` doesn't match
`gx`. Each entry is mapped to the folder's direct child:
- A direct entry takes its own status:
  - `A?` → Added (still Added after more edits)
  - `R` → Renamed (the old name becomes Deleted, not counted)
  - `C` → Added
  - `D` in either column → Deleted
  - any other change → Modified
  - unmerged → Conflicted
  - `?` → Untracked
  - `!` → Ignored
- A nested entry makes its child folder take the strongest status, using the order
  Conflicted > Modified > Renamed > Added > Untracked. A deleted descendant counts as Modified.
  Ignored descendants never mark a folder.
- A folder is Ignored only if it matches an ignore rule itself.
- When the shown folder lies inside an untracked or ignored directory, git reports the
  enclosing directory, which `inherited` represents.

**Branch.** A branch name, `Unborn(name)` before the first commit, or a 7-hex-digit commit id when
detached. Upstream and ahead/behind come from `--branch`. Pass `ahead_behind: false` to add
`--no-ahead-behind`.

**`change_count` scope.** It counts the changes *at or below the shown folder*. At the work-tree
root, that's the repository-wide count. Because the run is scoped by pathspec, a repo-wide count
would cost as much as a root status every time. Renames count once. Ignored files aren't counted.

**Scheduling.**
- `subscribe` and `invalidate` mark a repository dirty. At most one runner thread per repository
  exists, and only while there's work, so an idle service has no threads.
- Two runs start at least `min_interval` (300 ms) apart. The runner also waits at least as long
  as the previous run took, so a repository that changes continuously keeps git at about 50% of
  one core or less.
- The first event after a quiet period runs at once. A burst of events coalesces into one
  trailing run, which tests check: 50 invalidations produce one run.
- All subscribed folders of a repository share that one git run.

**Generations.**
- `invalidate` returns a generation `g`. The first update with `generation >= g` reflects that
  change.
- Updates for one repository arrive in increasing generation order.
- Updates for folders that were unsubscribed while git ran are dropped. That run is also
  cancelled (git is killed) once nothing in the repository is subscribed any more.
- Dropping the last `StatusService` clone kills any git that's running, and no callbacks follow.

**Time budget.**
- The config query and `git status` share one deadline (`time_budget`, 2 s).
- git runs in its own process group. On expiry the whole group gets SIGKILL, and tests verify
  that a grandchild is gone too. The result is then `Unavailable::TimedOut`.
- The repository then cools down for `timeout_cooldown` (30 s). New subscriptions get `TimedOut`
  immediately and no git runs. The first invalidation after the cooldown retries.

**Process hygiene.**
- Global options and environment:
  - `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`, so status never writes the index and our
    runs don't trigger the caller's watch.
  - `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_PAGER=cat`, and empty `GIT_ASKPASS`/`SSH_ASKPASS`.
  - stdin is `/dev/null`.
- `GIT_DIR`, `GIT_WORK_TREE`, `GIT_INDEX_FILE` and similar variables are removed, so git uses
  the repository we discovered.
- Runner threads drop to nice 19 with the idle I/O class, and git inherits both. Tests verify
  this through `/proc` and `ionice`.

**Security: repository-defined commands.** `git status` can execute commands that come from the
repository's own `.git/config`:
- `core.fsmonitor` hooks.
- `filter.<driver>.clean`/`.process`, which run on stat-dirty files matched by `.gitattributes`.

A repository unpacked from an archive or carried on a USB stick belongs to the user, so git's
`safe.directory` doesn't stop this. A test shows that a planted filter runs under plain
`git status`.

By default, before each run the crate asks
`git config --show-scope --includes --get-regexp '^(filter\..*\.(clean|process)|core\.fsmonitor)$'`
(about 0.7 ms). For every `local`/`worktree`-scoped definition it then passes
`-c filter.<d>.clean= -c filter.<d>.process= -c filter.<d>.required=false`, or
`-c core.fsmonitor=false` for hook paths. The built-in daemon (`core.fsmonitor=true`) stays
enabled.

System and global config stay trusted, so git-lfs and global filters keep working. A side effect
is that a stat-dirty file under a repo-local filter (git-crypt, for example) can show as Modified
until the user's own git refreshes the index. `trust_repo_config: true` turns this protection off.
Submodule work trees aren't scanned from the superproject (`--ignore-submodules=dirty`), which
also keeps their configs out.

## What the caller should watch

| Watch | Why |
|---|---|
| The shown folder (the app's normal directory watch) | edits, new and deleted files, `.gitignore` in that folder |
| `repo.git_dir()`, non-recursive | `index` (add, commit, checkout, stash), `HEAD` (branch switch), `MERGE_HEAD` and other `*_HEAD` (merge or rebase state) |
| `repo.common_dir()`, non-recursive (if different) | `packed-refs`, `FETCH_HEAD`, `config` |
| `common_dir/refs/heads` and `common_dir/refs/remotes`, recursive | branch tips and upstreams (ahead/behind) |

`repo.watch_dirs()` returns exactly this list. Filter events with `repo.is_relevant_change(path)`:
it skips `*.lock` and object writes, because git publishes the final name with a rename.

Three kinds of change aren't covered by these watches:
- Edits deeper than the shown folder, which change a subfolder's aggregate badge.
- Edits to parent `.gitignore` files.
- Edits to `info/exclude`.

Also call `invalidate_all()` on window focus, as the spec says.

## Measured cost

Measurement setup:
- Command: `cargo run --release -p vcs --example vcs_bench -- <tracked files> <scratch dir>`.
- Machine: Intel Core Ultra 5 235 (14 cores), git 2.56.1, Linux 7.3.
- Disks: ext4 on NVMe, and tmpfs.
- Cache: warm only. A cold cache needs root to drop it.
- git runs with system/global config disabled.
- Other builds were running on the machine at the same time, so p90 values are noisy.

The generated repository:
- Tracked files spread over 400 folders, three levels deep.
- 50 modified, 20 untracked and 10 staged files.
- 5,000 in-tree ignored `*.o` files.
- An ignored `target/` holding 40,000 files.

**Discovery** (`repo_for`, folder 4 levels deep, ext4):

| | Median |
|---|---|
| uncached | 9.0 µs |
| cached | 0.1 µs |
| not a repository | 1.2 µs |

**Status, 20,001 tracked files** (`status_blocking`, median and p90). All rows include the
safety config query except the "no safety query" row.

| Folder | ext4 NVMe | tmpfs |
|---|---|---|
| work-tree root | 14.6 / 16.2 ms | 17.7 / 19.0 ms |
| `src/m1` (¼ of the tree) | 7.2 / 8.3 ms | 10.6 / 11.7 ms |
| leaf folder | 5.5 / 6.8 ms | 6.0 / 6.8 ms |
| root, `report_ignored: false` | 12.4 / 13.3 ms | 17.3 / 18.5 ms |
| root, no safety query (`trust_repo_config: true`) | 12.8 / 13.9 ms | 16.9 / 19.3 ms |
| root, all 20,000 files stat-dirty | 61 / 68 ms | 61 / 64 ms |
| leaf, all files stat-dirty | 5.7 / 7.0 ms | 6.0 / 6.5 ms |

**Status, 100,001 tracked files** (ext4, median):

| Folder | Median |
|---|---|
| root | 43 ms |
| `src/m1` | 23 ms |
| leaf | 13 ms |
| root, all files stat-dirty | 257 ms |
| leaf, all files stat-dirty | 38 ms |

**Raw `git status` at the root by `--ignored` mode** (20,001 files, ext4, median):

| Mode | Median |
|---|---|
| none | 11.1 ms |
| `--ignored=matching` | 12.7 ms |
| `-uall --ignored=matching` | 13.3 ms |
| `--ignored=traditional` | 23.9 ms |

Conclusions:
- **`--ignored=matching` is cheap.** It lists an ignored directory such as `target/` as a single
  entry without descending into it, and costs +1.6 ms for 5,000 individually ignored files. It's
  kept in the single status run. The other option was a second process
  (`git check-ignore --stdin`), measured at about 3 ms on its own.
- **Avoid `traditional`.** It walks ignored directories and roughly doubles the cost.
- **Pathspec scoping matters.** A leaf folder costs about a third of the root. When every file is
  stat-dirty, a leaf costs 10× less than the root, because git hashes only the files inside the
  pathspec.
- **Stat-dirty files are the worst case.** With optional locks off, git can't save a refreshed
  index, so every run re-hashes stat-dirty files until the user's own git command refreshes it.
  That's 61 ms for 20k files and 257 ms for 100k files at the root.
- **The 2 s budget leaves margin.** By extrapolation, the root of a repository with about 750k
  stat-dirty files would exceed it.

## Why the git CLI (not libgit2/gix)

- One `git status` matches the user's git exactly: ignore rules, `core.untrackedCache`, the
  fsmonitor daemon, sparse checkout, split index, and new index versions.
- It costs about 5–15 ms per run on a 20k-file repository, which is negligible against the
  300 ms throttle.
- It can be killed with a hard deadline. An in-process library scan can't be stopped mid-call.
- It adds no binary size. Both libgit2 (C, with OpenSSL/zlib) and gix with its status features
  add megabytes.
- These alternatives weren't measured, because the CLI already meets the budget by two orders of
  magnitude.

## Known limits

- A subfolder's badge reflects changes deep inside it only after a refresh. The app's watch
  covers the shown folder only (see "What the caller should watch").
- Uncommitted changes inside a submodule don't badge the submodule folder in the superproject.
  Only a moved submodule commit does. Inside the submodule, its own status is shown.
- These aren't handled: `core.worktree` or `GIT_WORK_TREE`-style setups whose work tree isn't the
  folder holding `.git`, and bare-repository "dotfiles" setups without a `.git` entry.
- `safe.directory`: a repository owned by another user gives `Unavailable::Failed` ("dubious
  ownership"). It is deliberately not overridden.
- On a stalled network mount, the `stat` calls in `repo_for` can block. Call it from a worker on
  such mounts.
- Cold-cache cost wasn't measured (it needs root to drop caches). Network filesystems weren't
  measured either.
