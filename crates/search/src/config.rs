//! Search configuration (TOML). Every field has a default, so an empty file is a valid config.
//!
//! ```toml
//! [index]
//! roots = ["~", "~/Shared"]
//! index_mounted_volumes = false
//!
//! [exclude]
//! patterns = ["*.iso", "~/VMs"]
//!
//! [content_index]
//! enabled = false
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;

/// All search knobs. See the field docs for defaults.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Config {
    pub index: IndexConfig,
    pub exclude: ExcludeConfig,
    pub query: QueryConfig,
    pub grep: GrepConfig,
    pub content_index: ContentIndexConfig,
    pub resources: ResourceConfig,
    pub storage: StorageConfig,
}

/// File-name index.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct IndexConfig {
    /// Build and maintain the file-name index at all. Default `true`. When off, every search is a
    /// live walk of the searched folder.
    pub enabled: bool,
    /// Folders to index. `~` is expanded. Empty (the default) means the home directory.
    pub roots: Vec<String>,
    /// Also index mounted removable/user volumes (`/run/media/$USER/*`, `/media/*`). Default `false`.
    pub index_mounted_volumes: bool,
    /// Descend into other filesystems mounted below a root. Default `false`.
    pub cross_filesystems: bool,
    /// Skip what `.gitignore` / `.ignore` files exclude. Default `false` (Finder shows everything).
    pub respect_gitignore: bool,
    /// Persist the index to `$XDG_CACHE_HOME/macsuite-finder/index`. Default `true`.
    pub persist: bool,
    /// Save the snapshot at most this often while changes accumulate. Default 300 s.
    pub snapshot_interval_secs: u64,
    /// Follow changes with inotify. Default `true`.
    pub watch: bool,
    /// Upper bound on inotify watches used. `0` (default) means half of
    /// `/proc/sys/fs/inotify/max_user_watches`, leaving room for other applications. Folders over
    /// the budget are polled instead.
    pub max_watches: u64,
    /// Interval for polling folders that have no inotify watch (by directory mtime). Default 120 s.
    pub poll_interval_secs: u64,
    /// Full metadata refresh of every indexed folder (catches content changes that do not touch a
    /// directory's mtime while the app was closed). Default 21600 s (6 h); `0` disables.
    pub refresh_interval_secs: u64,
    /// Stop adding entries beyond this count. Default 10,000,000.
    pub max_entries: u64,
}

impl Default for IndexConfig {
    fn default() -> Self {
        IndexConfig {
            enabled: true,
            roots: Vec::new(),
            index_mounted_volumes: false,
            cross_filesystems: false,
            respect_gitignore: false,
            persist: true,
            snapshot_interval_secs: 300,
            watch: true,
            max_watches: 0,
            poll_interval_secs: 120,
            refresh_interval_secs: 6 * 3600,
            max_entries: 10_000_000,
        }
    }
}

impl IndexConfig {
    /// Resolved, normalised roots (defaults applied, volumes added, duplicates and nested roots
    /// removed).
    pub fn resolved_roots(&self) -> Vec<PathBuf> {
        let mut roots: Vec<PathBuf> = if self.roots.is_empty() {
            vec![paths::home()]
        } else {
            self.roots
                .iter()
                .map(|r| paths::normalize(&paths::expand_tilde(r)))
                .collect()
        };
        if self.index_mounted_volumes {
            roots.extend(paths::user_volumes());
        }
        roots.retain(|r| r.is_absolute());
        roots.sort();
        roots.dedup();
        let mut out: Vec<PathBuf> = Vec::new();
        for r in roots {
            if !out.iter().any(|o| r.starts_with(o)) {
                out.push(r);
            }
        }
        out
    }
}

/// Exclusion and privacy rules.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ExcludeConfig {
    /// Apply [`DEFAULT_EXCLUDES`]. Default `true`.
    pub use_defaults: bool,
    /// Also exclude common build output folders (`build`, `dist`, `out`, `_build`, `.next`, …).
    /// Default `false`: these names are too generic to drop by default.
    pub exclude_build_dirs: bool,
    /// Extra glob patterns. A pattern without `/` matches an entry name anywhere (`*.o`,
    /// `node_modules`); a pattern with `/` matches the absolute path (`~/VMs`, `/data/**/tmp`).
    pub patterns: Vec<String>,
    /// Patterns that override exclusions (same syntax as `patterns`).
    pub include: Vec<String>,
    /// Apply [`DEFAULT_PRIVATE`]. Default `true`.
    pub use_default_private: bool,
    /// Extra private paths: indexed by name (when not hidden or excluded) but never read for
    /// full-text search or the content index unless explicitly requested.
    pub private: Vec<String>,
}

impl Default for ExcludeConfig {
    fn default() -> Self {
        ExcludeConfig {
            use_defaults: true,
            exclude_build_dirs: false,
            patterns: Vec::new(),
            include: Vec::new(),
            use_default_private: true,
            private: Vec::new(),
        }
    }
}

/// Names and paths excluded from the index by default.
pub const DEFAULT_EXCLUDES: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".bzr",
    "_darcs",
    ".jj",
    "node_modules",
    "bower_components",
    ".pnpm-store",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    ".venv",
    ".gradle",
    ".cargo/registry",
    ".rustup",
    ".snapshots",
    ".zfs",
    "lost+found",
    ".Trash-*",
    "~/.cache",
    "~/.local/share/Trash",
    "~/.local/share/Steam",
    "~/.steam",
    "~/.var/app/*/cache",
    "~/.local/share/containers",
    "~/.local/share/docker",
    "~/.local/share/flatpak",
    "~/.npm/_cacache",
    "~/.ccache",
    "~/.android/avd",
    "~/.wine/drive_c/windows",
    "~/snap/*/*/.cache",
    "/proc",
    "/sys",
    "/dev",
    "/run",
    "/tmp",
    "/var/tmp",
    "/var/cache",
    "/var/lib/docker",
    "/var/lib/containers",
];

/// Rust `target` folders are excluded only when they sit next to a `Cargo.toml`, which the crawler
/// checks; this is the name it looks for.
pub const CARGO_TARGET_DIR: &str = "target";

/// Build output folder names excluded when `exclude_build_dirs` is on.
pub const BUILD_DIRS: &[&str] = &[
    "build",
    "dist",
    "out",
    "_build",
    ".next",
    ".nuxt",
    ".parcel-cache",
    "cmake-build-*",
    ".zig-cache",
    "zig-out",
];

/// Paths that are private by default: indexed by name only, never read for content search.
pub const DEFAULT_PRIVATE: &[&str] = &[
    "~/.ssh",
    "~/.gnupg",
    "~/.password-store",
    "~/.local/share/keyrings",
    "~/.pki",
    "~/.mozilla",
    "~/.librewolf",
    "~/.thunderbird",
    "~/.config/google-chrome",
    "~/.config/chromium",
    "~/.config/BraveSoftware",
    "~/.config/vivaldi",
    "~/.config/microsoft-edge",
    "~/.config/opera",
    "~/.config/Signal",
    "~/.config/Element",
    "~/.config/discord",
    "~/.var/app/*/.mozilla",
    "~/.var/app/*/config/*/Default",
    "~/.aws",
    "~/.azure",
    "~/.kube",
    "~/.docker/config.json",
    "~/.netrc",
    "~/.git-credentials",
    "~/.config/gh/hosts.yml",
    "~/.local/share/kwalletd",
    "*.kdbx",
    "*.pem",
    "*.key",
    "id_rsa*",
    "id_ed25519*",
    "id_ecdsa*",
];

/// Query defaults.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct QueryConfig {
    /// Maximum ranked results delivered per query. Default 2000.
    pub max_results: usize,
    /// Hits per delivered batch. Default 250.
    pub batch_size: usize,
    /// Include hidden files (and files inside hidden folders) unless the query asks otherwise.
    /// Default `false`.
    pub include_hidden: bool,
    /// Boost results by how often and how recently they were opened. Default `true`.
    pub frecency: bool,
    /// Entries kept in the open-history file. Default 2000.
    pub history_size: usize,
    /// Extended attribute holding comma-separated tags. Default `user.xdg.tags`.
    pub tags_xattr: String,
    /// Rank items inside the standard user folders (Desktop, Documents, Downloads, …) a little
    /// higher. Default `true`.
    pub boost_user_dirs: bool,
}

impl Default for QueryConfig {
    fn default() -> Self {
        QueryConfig {
            max_results: 2000,
            batch_size: 250,
            include_hidden: false,
            frecency: true,
            history_size: 2000,
            tags_xattr: "user.xdg.tags".into(),
            boost_user_dirs: true,
        }
    }
}

/// Full-text / line search defaults.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct GrepConfig {
    /// Skip files larger than this. Default 64 MiB.
    pub max_file_size: u64,
    /// Context lines before and after each match. Default 2.
    pub context_lines: usize,
    /// Worker threads; `0` (default) picks the number of CPUs (capped at 12).
    pub threads: usize,
    /// Honour `.gitignore` / `.ignore` files. Default `true`.
    pub respect_gitignore: bool,
    /// Search hidden files and folders. Default `false`.
    pub search_hidden: bool,
    /// Extract and search text inside PDF and office documents. Default `true`.
    pub documents: bool,
    /// Matches reported per file. Default 200.
    pub max_matches_per_file: usize,
    /// Matches reported per search before stopping. Default 20,000.
    pub max_total_matches: usize,
    /// Long lines are trimmed around the first match to this many bytes. Default 240.
    pub max_line_len: usize,
    /// Memory budget for the in-memory extracted-text cache. Default 64 MiB.
    pub text_cache_bytes: usize,
}

impl Default for GrepConfig {
    fn default() -> Self {
        GrepConfig {
            max_file_size: 64 << 20,
            context_lines: 2,
            threads: 0,
            respect_gitignore: true,
            search_hidden: false,
            documents: true,
            max_matches_per_file: 200,
            max_total_matches: 20_000,
            max_line_len: 240,
            text_cache_bytes: 64 << 20,
        }
    }
}

/// Trigram content index for instant full-text search on indexed roots.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ContentIndexConfig {
    /// Build the content index in the background. Default `true`.
    pub enabled: bool,
    /// Index files up to this size. Default 1 MiB.
    pub max_file_size: u64,
    /// Stop after reading this many bytes of text in total. Default 2 GiB.
    pub max_total_bytes: u64,
    /// Stop growing when posting lists exceed this many bytes. Default 256 MiB.
    pub max_memory_bytes: u64,
    /// Include extracted text of PDF and office documents. Default `true`.
    pub documents: bool,
}

impl Default for ContentIndexConfig {
    fn default() -> Self {
        ContentIndexConfig {
            enabled: true,
            max_file_size: 1 << 20,
            max_total_bytes: 2 << 30,
            max_memory_bytes: 256 << 20,
            documents: true,
        }
    }
}

/// CPU and I/O budget for background work.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ResourceConfig {
    /// Crawler threads; `0` (default) uses half the CPUs, between 2 and 8.
    pub threads: usize,
    /// Run background threads at nice 19 with idle I/O priority. Default `true`.
    pub low_priority: bool,
    /// Sleep this long after listing each directory while crawling (throttling). Default 0.
    pub throttle_us: u64,
}

impl Default for ResourceConfig {
    fn default() -> Self {
        ResourceConfig {
            threads: 0,
            low_priority: true,
            throttle_us: 0,
        }
    }
}

impl ResourceConfig {
    pub fn crawl_threads(&self) -> usize {
        if self.threads > 0 {
            return self.threads;
        }
        let n = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (n / 2).clamp(2, 8)
    }
}

/// Where state lives. Empty paths mean the XDG defaults.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct StorageConfig {
    /// Cache directory (index snapshot, extracted text). Default `$XDG_CACHE_HOME/macsuite-finder`.
    pub cache_dir: Option<PathBuf>,
    /// Data directory (saved searches, open history). Default `$XDG_DATA_HOME/macsuite-finder`.
    pub data_dir: Option<PathBuf>,
}

impl StorageConfig {
    pub fn cache_dir(&self) -> PathBuf {
        self.cache_dir.clone().unwrap_or_else(paths::cache_dir)
    }
    pub fn data_dir(&self) -> PathBuf {
        self.data_dir.clone().unwrap_or_else(paths::data_dir)
    }
    pub fn snapshot_path(&self) -> PathBuf {
        self.cache_dir().join("index")
    }
    pub fn content_index_path(&self) -> PathBuf {
        self.cache_dir().join("content-index")
    }
    pub fn text_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("text-cache")
    }
    pub fn history_path(&self) -> PathBuf {
        self.data_dir().join("open-history")
    }
    pub fn saved_searches_dir(&self) -> PathBuf {
        self.data_dir().join("Saved Searches")
    }
}

impl Config {
    /// Parses a TOML document.
    pub fn from_toml(s: &str) -> Result<Config, toml::de::Error> {
        toml::from_str(s)
    }

    /// Serialises to TOML (all fields, so the file documents the available knobs).
    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Loads `path`; a missing file gives the defaults.
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(s) => Config::from_toml(&s)
                .map_err(|e| format!("“{}” could not be read: {e}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("“{}” could not be opened: {e}", path.display())),
        }
    }

    /// Default location: `$XDG_CONFIG_HOME/macsuite-finder/search.toml`.
    pub fn default_path() -> PathBuf {
        paths::config_dir().join("search.toml")
    }

    /// Saves atomically.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        paths::write_atomic(path, self.to_toml().as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_round_trip_and_partial() {
        let c = Config::default();
        let s = c.to_toml();
        assert_eq!(Config::from_toml(&s).unwrap(), c);
        let p =
            Config::from_toml("[index]\nroots = [\"/srv\"]\n[grep]\ncontext_lines = 5\n").unwrap();
        assert_eq!(p.index.roots, vec!["/srv".to_string()]);
        assert_eq!(p.grep.context_lines, 5);
        assert!(p.index.watch);
    }

    #[test]
    fn nested_roots_collapse() {
        let c = IndexConfig {
            roots: vec!["/a/b".into(), "/a".into(), "/c/".into(), "relative".into()],
            ..Default::default()
        };
        assert_eq!(
            c.resolved_roots(),
            vec![PathBuf::from("/a"), PathBuf::from("/c")]
        );
    }
}
