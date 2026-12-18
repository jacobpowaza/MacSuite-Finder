//! The action registry: lazy discovery, the mtime cache, enable switches, menu matching and
//! asynchronous `test` commands.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::model::{Action, Context, Problem};
use crate::sources::{self, ExtensionInfo, Scan};
use crate::xdg::XdgDirs;

/// How long a `test` command may run before the action is left out.
pub const TEST_BUDGET: Duration = Duration::from_millis(150);

/// Cached test results kept before the cache is cleared (bounds memory).
const TEST_CACHE_MAX: usize = 4096;

/// (dev, ino, mtime s, mtime ns, ctime s, ctime ns, size, mode)
type Stamp = (u64, u64, i64, i64, i64, i64, u64, u32);

fn stamp(p: &std::path::Path) -> Option<Stamp> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino(), m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec(), m.size(), m.mode()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Extensions,
    Nautilus,
    Thunar,
    Dolphin,
}

const KINDS: [Kind; 4] = [Kind::Extensions, Kind::Nautilus, Kind::Thunar, Kind::Dolphin];

#[derive(Clone, Debug, Default)]
struct Cached {
    scanned: bool,
    stamps: Vec<(PathBuf, Option<Stamp>)>,
    scan: Scan,
}

type TestCache = Arc<Mutex<HashMap<(String, u64), bool>>>;

/// Every Quick Action the user has, with the matching and caching around them.
///
/// Nothing is read from disk until [`Registry::refresh`] is called. `refresh` does blocking file
/// I/O (a `stat` per watched path; a full parse of a source only when one of its paths changed),
/// so call it on a worker — e.g. `let mut r = shared.clone(); r.refresh(); swap it in` — or
/// accept its measured cost (see `README.md`). Everything else is pure and in-memory.
#[derive(Clone, Debug)]
pub struct Registry {
    dirs: XdgDirs,
    locales: Vec<String>,
    own: Vec<Action>,
    own_problems: Vec<Problem>,
    sources: [Cached; 4],
    enabled: HashMap<String, bool>,
    tests: TestCache,
    generation: u64,
}

impl Default for Registry {
    fn default() -> Self {
        Registry::new()
    }
}

impl Registry {
    /// A registry for the environment's XDG directories and locale.
    pub fn new() -> Registry {
        Registry::with_dirs(XdgDirs::from_env(), crate::xdg::locale_from_env())
    }

    /// A registry for explicit directories and locale candidates (tests, sandboxes).
    pub fn with_dirs(dirs: XdgDirs, locales: Vec<String>) -> Registry {
        Registry { dirs, locales, own: Vec::new(), own_problems: Vec::new(), sources: Default::default(), enabled: HashMap::new(), tests: Arc::default(), generation: 0 }
    }

    pub fn dirs(&self) -> &XdgDirs {
        &self.dirs
    }

    /// Replace the Settings ▸ Actions items (index `n` gets id `own:<n>`). Items that can't run
    /// are skipped and reported by [`Registry::problems`].
    pub fn set_own(&mut self, defs: &[crate::CustomActionDef]) {
        self.own.clear();
        self.own_problems.clear();
        for (i, d) in defs.iter().enumerate() {
            match crate::from_custom(i, d) {
                Ok(a) => self.own.push(a),
                Err(r) => self.own_problems.push(Problem::new(crate::Source::Own, std::path::Path::new(""), Some(&d.name), r)),
            }
        }
        self.generation += 1;
    }

    /// Re-read every source whose watched files changed (first call: discover everything).
    /// Returns whether anything changed. Clears cached test results when it did.
    pub fn refresh(&mut self) -> bool {
        let mut changed = false;
        for (k, kind) in KINDS.iter().enumerate() {
            let c = &self.sources[k];
            if c.scanned && c.stamps.iter().all(|(p, s)| stamp(p) == *s) {
                continue;
            }
            let started = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
            let scan = match kind {
                Kind::Extensions => sources::extension::scan(&self.dirs.extensions_dir()),
                Kind::Nautilus => sources::nautilus::scan(&self.dirs.nautilus_scripts_dir()),
                Kind::Thunar => sources::thunar::scan(&self.dirs.thunar_uca_file(), &self.locales),
                Kind::Dolphin => sources::dolphin::scan(&self.dirs.dolphin_dirs(), &self.locales),
            };
            // A path changed within a second of the scan may have changed during it (timestamps
            // can be coarse): record it as unknown so the next refresh parses again ("racy
            // clean", as git does).
            let stamps = scan.watch.iter().map(|p| (p.clone(), stamp(p).filter(|s| s.2.max(s.4) < started - 1))).collect();
            self.sources[k] = Cached { scanned: true, stamps, scan };
            changed = true;
        }
        if changed {
            self.generation += 1;
            self.tests.lock().unwrap_or_else(|e| e.into_inner()).clear();
        }
        changed
    }

    /// Increases whenever the set of actions changes (refresh, `set_own`, `set_enabled`).
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Every action, enabled or not, in menu order: My Actions, Extensions, Nautilus, Thunar,
    /// Dolphin (each in its source's order).
    pub fn actions(&self) -> impl Iterator<Item = &Action> {
        self.own.iter().chain(self.sources.iter().flat_map(|c| c.scan.actions.iter()))
    }

    pub fn action(&self, id: &str) -> Option<&Action> {
        self.actions().find(|a| a.id == id)
    }

    /// Installed extensions (including ones whose actions all failed to load).
    pub fn extensions(&self) -> &[ExtensionInfo] {
        &self.sources[0].scan.extensions
    }

    /// Items that were skipped, with reasons (for Settings).
    pub fn problems(&self) -> impl Iterator<Item = &Problem> {
        self.own_problems.iter().chain(self.sources.iter().flat_map(|c| c.scan.problems.iter()))
    }

    /// Settings' enable switch. Persists across refreshes; the default is the action's own
    /// `enabled` (true for everything but disabled Settings ▸ Actions items).
    pub fn set_enabled(&mut self, id: &str, on: bool) {
        self.enabled.insert(id.to_string(), on);
        self.generation += 1;
    }

    pub fn is_enabled(&self, a: &Action) -> bool {
        self.enabled.get(&a.id).copied().unwrap_or(a.enabled)
    }

    fn candidates<'a, 'c>(&'a self, ctx: &'c Context) -> impl Iterator<Item = &'a Action> + use<'a, 'c> {
        self.actions().filter(move |a| self.is_enabled(a) && a.conditions.matches_static(ctx))
    }

    /// The actions to show for `ctx`, in menu order. Pure and in-memory; actions with a `test`
    /// command are included only once their test has passed for this exact context (see
    /// [`Registry::run_tests`]).
    pub fn actions_for(&self, ctx: &Context) -> Vec<&Action> {
        let mut hash = None;
        let mut cache = None;
        self.candidates(ctx)
            .filter(|a| {
                if a.conditions.test.is_none() {
                    return true;
                }
                let h = *hash.get_or_insert_with(|| ctx.selection_hash());
                let c = cache.get_or_insert_with(|| self.tests.lock().unwrap_or_else(|e| e.into_inner()));
                c.get(&(a.id.clone(), h)).copied().unwrap_or(false)
            })
            .collect()
    }

    /// Actions that match `ctx` except for a `test` command that hasn't run for it yet.
    pub fn pending_tests(&self, ctx: &Context) -> Vec<&Action> {
        let h = ctx.selection_hash();
        let cache = self.tests.lock().unwrap_or_else(|e| e.into_inner());
        self.candidates(ctx).filter(|a| a.conditions.test.is_some() && !cache.contains_key(&(a.id.clone(), h))).collect()
    }

    /// Run the pending `test` commands for `ctx` on a worker thread, all at once within
    /// [`TEST_BUDGET`]. Results are cached per (action, selection); `on_done` gets the ids of
    /// the actions that passed — call [`Registry::actions_for`] again to include them. Returns
    /// false (and never calls `on_done`) when no test is pending.
    pub fn run_tests(&self, ctx: &Context, on_done: impl FnOnce(Vec<String>) + Send + 'static) -> bool {
        let pending = self.pending_tests(ctx);
        if pending.is_empty() {
            return false;
        }
        let jobs: Vec<(String, Vec<crate::Invocation>)> = pending.iter().map(|a| (a.id.clone(), a.conditions.test.as_ref().and_then(|t| t.invocations(ctx).ok()).unwrap_or_default())).collect();
        let h = ctx.selection_hash();
        let cache = self.tests.clone();
        std::thread::Builder::new()
            .name("quick-action-tests".into())
            .spawn(move || {
                let res = crate::exec::run_tests(jobs, TEST_BUDGET);
                let mut c = cache.lock().unwrap_or_else(|e| e.into_inner());
                if c.len() + res.len() > TEST_CACHE_MAX {
                    c.clear();
                }
                let mut passed = Vec::new();
                for (id, ok) in res {
                    if ok {
                        passed.push(id.clone());
                    }
                    c.insert((id, h), ok);
                }
                drop(c);
                on_done(passed);
            })
            .is_ok()
    }
}
