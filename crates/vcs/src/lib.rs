//! Git status for MacSuite Finder folder views.
//!
//! - [`repo_for`] finds the work tree containing a folder without starting any process.
//! - [`StatusService`] runs `git status` on worker threads at idle priority, debounced and with
//!   a time budget, and reports per-child status of subscribed folders through a callback.
//!
//! Nothing here runs outside repositories, and nothing runs at all when `git` is not installed.
//! See the crate README for behaviour, costs and the paths a caller should watch.

mod discover;
mod git;
mod porcelain;
mod service;
mod status;

use std::path::PathBuf;
use std::time::Duration;

pub use discover::{
    RepoInfo, RepoKind, WatchDir, discover_uncached, forget_cached_repos, repo_for,
};
pub use git::find_git;
pub use service::{StatusService, StatusUpdate, Subscription, status_blocking};
pub use status::{BranchInfo, FolderStatus, GitStatus, Head, Unavailable};

/// Tuning for [`StatusService`] and [`status_blocking`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusConfig {
    /// Hard limit for one status run (config query + `git status`). On expiry the git process
    /// group is killed and the result is [`Unavailable::TimedOut`]. Default 2 s.
    pub time_budget: Duration,
    /// Minimum time between the starts of two runs for one repository. Default 300 ms.
    pub min_interval: Duration,
    /// After a timeout, the repository is not scanned again for this long; subscriptions get
    /// [`Unavailable::TimedOut`] immediately. Default 30 s.
    pub timeout_cooldown: Duration,
    /// Compute commits ahead/behind the upstream. Default `true`.
    pub ahead_behind: bool,
    /// Report ignored direct children ([`GitStatus::Ignored`]). Default `true`.
    pub report_ignored: bool,
    /// Run git at nice 19 with idle I/O priority. Default `true`.
    pub idle_priority: bool,
    /// Let git run commands defined in the repository's own config (`core.fsmonitor` hooks,
    /// `filter.<driver>.clean`/`.process`). Default `false`: browsing an untrusted repository
    /// (an unpacked archive, a USB stick) must not execute code from it. System and global git
    /// config are always honoured.
    pub trust_repo_config: bool,
    /// The git executable; `None` searches `$PATH`. A relative path is resolved against the
    /// current directory when the service is created.
    pub git_program: Option<PathBuf>,
}

impl Default for StatusConfig {
    fn default() -> Self {
        StatusConfig {
            time_budget: Duration::from_secs(2),
            min_interval: Duration::from_millis(300),
            timeout_cooldown: Duration::from_secs(30),
            ahead_behind: true,
            report_ignored: true,
            idle_priority: true,
            trust_repo_config: false,
            git_program: None,
        }
    }
}
