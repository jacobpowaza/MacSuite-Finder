//! Exclusion and privacy rules shared by the crawler, live search and full-text search.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use globset::{Glob, GlobBuilder, GlobSet, GlobSetBuilder};

use crate::config::{BUILD_DIRS, DEFAULT_EXCLUDES, DEFAULT_PRIVATE, ExcludeConfig};
use crate::paths;
use crate::sys::os;

/// Compiled exclusion/privacy rules.
#[derive(Clone, Debug)]
pub struct Rules {
    /// Patterns matched against an entry's name.
    names: GlobSet,
    /// Directory path patterns (defaults); checked for directories only.
    dir_paths: GlobSet,
    /// User path patterns; checked for every entry.
    user_paths: GlobSet,
    include_names: GlobSet,
    include_paths: GlobSet,
    private_names: GlobSet,
    private_paths: GlobSet,
    /// Skip `target` next to `Cargo.toml` and folders tagged with `CACHEDIR.TAG`.
    pub smart_defaults: bool,
    cfg: ExcludeConfig,
    roots: Vec<PathBuf>,
}

fn glob(p: &str) -> Option<Glob> {
    GlobBuilder::new(p)
        .literal_separator(true)
        .backslash_escape(true)
        .build()
        .ok()
}

/// Splits patterns into (name patterns, path patterns). Relative patterns containing `/` become
/// `**/pattern`; path patterns also match everything below them. Path patterns that cover one of
/// `roots` (or an ancestor of one) are dropped: a folder chosen explicitly is searched even when
/// it sits inside an excluded area (e.g. a root below `/tmp`).
fn split(patterns: &[String], roots: &[PathBuf]) -> (GlobSet, GlobSet) {
    let mut names = GlobSetBuilder::new();
    let mut paths_b = GlobSetBuilder::new();
    for raw in patterns {
        let p = raw.trim().trim_end_matches('/');
        if p.is_empty() {
            continue;
        }
        if !p.contains('/') && p != "~" {
            if let Some(g) = glob(p) {
                names.add(g);
            }
            continue;
        }
        let full = if p.starts_with('~') {
            paths::expand_tilde(p).to_string_lossy().into_owned()
        } else if p.starts_with('/') {
            p.to_string()
        } else {
            format!("**/{p}")
        };
        if !roots.is_empty() {
            if let Some(m) = glob(&format!("{full}/**")).map(|g| g.compile_matcher()) {
                let exact = glob(&full).map(|g| g.compile_matcher());
                let covers = roots.iter().any(|r| {
                    r.ancestors().any(|a| {
                        m.is_match(a) || exact.as_ref().map(|e| e.is_match(a)).unwrap_or(false)
                    })
                });
                if covers {
                    continue;
                }
            }
        }
        for variant in [full.clone(), format!("{full}/**")] {
            if let Some(g) = glob(&variant) {
                paths_b.add(g);
            }
        }
    }
    (
        names.build().unwrap_or_else(|_| GlobSet::empty()),
        paths_b.build().unwrap_or_else(|_| GlobSet::empty()),
    )
}

impl Rules {
    pub fn new(cfg: &ExcludeConfig) -> Rules {
        Rules::with_roots(cfg, &[])
    }

    /// Rules for crawling/searching below `roots` (see [`split`] for how roots affect path
    /// patterns).
    pub fn with_roots(cfg: &ExcludeConfig, roots: &[PathBuf]) -> Rules {
        let mut defaults: Vec<String> = Vec::new();
        if cfg.use_defaults {
            defaults.extend(DEFAULT_EXCLUDES.iter().map(|s| s.to_string()));
        }
        if cfg.exclude_build_dirs {
            defaults.extend(BUILD_DIRS.iter().map(|s| s.to_string()));
        }
        let (mut names_v, mut dir_v) = (Vec::new(), Vec::new());
        for d in defaults {
            if d.contains('/') {
                dir_v.push(d);
            } else {
                names_v.push(d);
            }
        }
        let (_, user_paths) = split(&cfg.patterns, roots);
        let (_, dir_paths) = split(&dir_v, roots);
        let user_name_patterns = cfg
            .patterns
            .iter()
            .filter(|p| !p.trim().trim_end_matches('/').contains('/'))
            .cloned();
        let (names, _) = split(
            &names_v
                .into_iter()
                .chain(user_name_patterns)
                .collect::<Vec<_>>(),
            roots,
        );
        let (include_names, include_paths) = split(&cfg.include, &[]);
        let mut private: Vec<String> = cfg.private.clone();
        if cfg.use_default_private {
            private.extend(DEFAULT_PRIVATE.iter().map(|s| s.to_string()));
        }
        let (private_names, private_paths) = split(&private, &[]);
        Rules {
            names,
            dir_paths,
            user_paths,
            include_names,
            include_paths,
            private_names,
            private_paths,
            smart_defaults: cfg.use_defaults,
            cfg: cfg.clone(),
            roots: roots.to_vec(),
        }
    }

    /// The same rules adjusted for searching below `folders` (only rebuilt when needed).
    pub fn scoped(&self, folders: &[PathBuf]) -> Rules {
        let excluded_scope = folders.iter().any(|f| {
            f.ancestors()
                .skip(1)
                .any(|a| self.dir_paths.is_match(a) || self.user_paths.is_match(a))
                || self.dir_paths.is_match(f)
                || self.user_paths.is_match(f)
        });
        if !excluded_scope {
            return self.clone();
        }
        let mut roots = self.roots.clone();
        roots.extend(folders.iter().cloned());
        Rules::with_roots(&self.cfg, &roots)
    }

    /// Rules that exclude nothing and mark nothing private.
    pub fn none() -> Rules {
        Rules::new(&ExcludeConfig {
            use_defaults: false,
            use_default_private: false,
            ..Default::default()
        })
    }

    /// Whether an entry is excluded. `path` is the entry's absolute path, `name` its file name.
    pub fn is_excluded(&self, path: &Path, name: &[u8], is_dir: bool) -> bool {
        let name_os = os(name);
        let hit = self.names.is_match(name_os)
            || (is_dir && !self.dir_paths.is_empty() && self.dir_paths.is_match(path))
            || (!self.user_paths.is_empty() && self.user_paths.is_match(path));
        if !hit {
            return false;
        }
        !(self.include_names.is_match(name_os)
            || (!self.include_paths.is_empty() && self.include_paths.is_match(path)))
    }

    /// Whether any component of `path` is excluded (for checking arbitrary paths, e.g. scopes).
    pub fn is_path_excluded(&self, path: &Path) -> bool {
        let mut cur = PathBuf::new();
        let comps: Vec<_> = path.components().collect();
        for (i, c) in comps.iter().enumerate() {
            cur.push(c.as_os_str());
            if i == 0 {
                continue;
            }
            use std::os::unix::ffi::OsStrExt;
            if self.is_excluded(&cur, c.as_os_str().as_bytes(), i + 1 < comps.len()) {
                return true;
            }
        }
        false
    }

    /// Whether `path` is private (inside a private folder or a private file name).
    pub fn is_private(&self, path: &Path) -> bool {
        if !self.private_paths.is_empty() && self.private_paths.is_match(path) {
            return true;
        }
        path.file_name()
            .map(|n| self.private_names.is_match(n))
            .unwrap_or(false)
    }

    /// For walks without a listing of the parent: whether directory `path` is a Rust `target`
    /// folder (next to `Cargo.toml`) or tagged with `CACHEDIR.TAG`.
    pub fn is_build_cache_dir(&self, path: &Path, name: &[u8]) -> bool {
        if !self.smart_defaults {
            return false;
        }
        (name == crate::config::CARGO_TARGET_DIR.as_bytes()
            && path
                .parent()
                .map(|p| p.join("Cargo.toml").exists())
                .unwrap_or(false))
            || path.join("CACHEDIR.TAG").exists()
    }

    /// Whether a directory listing marks the directory as a cache that should not be descended.
    pub fn is_cache_listing<'a>(&self, mut names: impl Iterator<Item = &'a [u8]>) -> bool {
        self.smart_defaults && names.any(|n| n == b"CACHEDIR.TAG")
    }
}

/// A chain of `.gitignore`/`.ignore` matchers from a root down to the current directory.
#[derive(Debug)]
pub struct IgnoreStack {
    parent: Option<Arc<IgnoreStack>>,
    matcher: ignore::gitignore::Gitignore,
}

impl IgnoreStack {
    /// Extends `parent` with the ignore files found in `dir` (given the names listed in it).
    /// Returns `parent` unchanged when `dir` has none.
    pub fn extend<'a>(
        parent: Option<Arc<IgnoreStack>>,
        dir: &Path,
        names: impl Iterator<Item = &'a [u8]>,
    ) -> Option<Arc<IgnoreStack>> {
        let mut found = Vec::new();
        for n in names {
            if n == b".gitignore" || n == b".ignore" {
                found.push(dir.join(os(n)));
            }
        }
        if found.is_empty() {
            return parent;
        }
        found.sort();
        let mut b = ignore::gitignore::GitignoreBuilder::new(dir);
        for f in &found {
            let _ = b.add(f);
        }
        match b.build() {
            Ok(m) if !m.is_empty() => Some(Arc::new(IgnoreStack { parent, matcher: m })),
            _ => parent,
        }
    }

    /// Whether `path` is ignored by the nearest matcher that has an opinion.
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        let mut cur = Some(self);
        while let Some(s) = cur {
            let m = s.matcher.matched(path, is_dir);
            if m.is_ignore() {
                return true;
            }
            if m.is_whitelist() {
                return false;
            }
            cur = s.parent.as_deref();
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(patterns: &[&str], include: &[&str]) -> ExcludeConfig {
        ExcludeConfig {
            patterns: patterns.iter().map(|s| s.to_string()).collect(),
            include: include.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn default_names_and_paths() {
        let r = Rules::new(&ExcludeConfig::default());
        assert!(r.is_excluded(Path::new("/x/proj/node_modules"), b"node_modules", true));
        assert!(r.is_excluded(Path::new("/x/.git"), b".git", true));
        assert!(r.is_excluded(Path::new("/proc"), b"proc", true));
        assert!(r.is_excluded(Path::new("/h/.cargo/registry"), b"registry", true));
        assert!(!r.is_excluded(Path::new("/x/src"), b"src", true));
        assert!(!r.is_excluded(Path::new("/x/build"), b"build", true));
        let home = paths::home();
        assert!(r.is_excluded(&home.join(".cache"), b".cache", true));
    }

    #[test]
    fn user_patterns_and_includes() {
        let r = Rules::new(&cfg(&["*.o", "/data/vm"], &["keep.o"]));
        assert!(r.is_excluded(Path::new("/a/x.o"), b"x.o", false));
        assert!(!r.is_excluded(Path::new("/a/keep.o"), b"keep.o", false));
        assert!(r.is_excluded(Path::new("/data/vm"), b"vm", true));
        assert!(r.is_excluded(Path::new("/data/vm/disk.img"), b"disk.img", false));
        assert!(r.is_path_excluded(Path::new("/a/node_modules/x/y.js")));
        assert!(!r.is_path_excluded(Path::new("/a/b/y.js")));
    }

    #[test]
    fn explicit_roots_override_path_excludes() {
        let r = Rules::with_roots(&ExcludeConfig::default(), &[PathBuf::from("/tmp/work")]);
        assert!(!r.is_excluded(Path::new("/tmp/work/a"), b"a", true));
        assert!(r.is_excluded(Path::new("/tmp/work/node_modules"), b"node_modules", true));
        let plain = Rules::new(&ExcludeConfig::default());
        assert!(plain.is_excluded(Path::new("/tmp/work/a"), b"a", true));
        let s = plain.scoped(&[PathBuf::from("/tmp/work")]);
        assert!(!s.is_excluded(Path::new("/tmp/work/a"), b"a", true));
    }

    #[test]
    fn private_paths() {
        let r = Rules::new(&ExcludeConfig::default());
        let home = paths::home();
        assert!(r.is_private(&home.join(".ssh")));
        assert!(r.is_private(&home.join(".ssh/config")));
        assert!(r.is_private(Path::new("/x/vault.kdbx")));
        assert!(!r.is_private(&home.join("notes.txt")));
    }

    #[test]
    fn gitignore_stack() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join(".gitignore"), "*.log\n!keep.log\nout/\n").unwrap();
        let s = IgnoreStack::extend(None, t.path(), [&b".gitignore"[..]].into_iter()).unwrap();
        assert!(s.is_ignored(&t.path().join("a.log"), false));
        assert!(!s.is_ignored(&t.path().join("keep.log"), false));
        assert!(s.is_ignored(&t.path().join("out"), true));
        assert!(!s.is_ignored(&t.path().join("out"), false));
    }
}
