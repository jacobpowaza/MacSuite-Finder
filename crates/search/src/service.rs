//! The search service: owns the indexer threads and runs queries and greps on worker threads.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::config::Config;
use crate::grep::{self, GrepBatch, GrepQuery, GrepSink};
use crate::index::engine::{Cmd, Engine, IndexStatus, Shared};
use crate::index::flags;
use crate::palette::{self, PaletteHit, PaletteItem, PaletteKind};
use crate::query::exec::{
    Compiled, Hit, ResultBatch, ResultSink, RunCtx, default_user_dirs, run_indexed, run_live,
};
use crate::query::{MatchMode, Query, QueryOptions, Scope};

/// A running query or grep. Dropping the handle cancels it.
pub struct QueryHandle {
    generation: u64,
    cancel: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl QueryHandle {
    /// Generation number, also carried by every batch of this query.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Stops the query; no further batches are delivered after it notices.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// Blocks until the query finished (for tools and tests; never call on a UI thread).
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    /// Lets the query run to completion even after the handle is gone.
    pub fn detach(mut self) {
        self.thread.take();
        self.cancel = Arc::new(AtomicBool::new(false));
    }
}

impl Drop for QueryHandle {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

/// The search engine behind Finder's search field and the command palette.
///
/// `start` returns immediately; the index loads or crawls in the background. All callbacks
/// (sinks, waker) are invoked on worker threads.
pub struct SearchService {
    shared: Arc<Shared>,
    engine: Mutex<Option<Engine>>,
    content: Mutex<Option<JoinHandle<()>>>,
    next_gen: AtomicU64,
    user_dirs: Arc<Vec<PathBuf>>,
}

impl SearchService {
    /// Starts the background indexer. `waker` is called when status changes noticeably (index
    /// loaded, crawl progress, crawl finished) so the UI can refresh.
    pub fn start(config: Config, waker: impl Fn() + Send + Sync + 'static) -> SearchService {
        let (tx, rx) = crossbeam_channel::unbounded::<Cmd>();
        let user_dirs = if config.query.boost_user_dirs {
            default_user_dirs()
        } else {
            Vec::new()
        };
        let shared = Arc::new(Shared::new(config, Box::new(waker), tx));
        let (engine, content) = if shared.cfg.index.enabled {
            let engine = Engine::start(shared.clone(), rx);
            let content = if shared.cfg.content_index.enabled {
                let s = shared.clone();
                Some(
                    std::thread::Builder::new()
                        .name("search-content".into())
                        .spawn(move || crate::content::run_builder(s))
                        .expect("spawn content indexer"),
                )
            } else {
                None
            };
            (Some(engine), content)
        } else {
            (None, None)
        };
        SearchService {
            shared,
            engine: Mutex::new(engine),
            content: Mutex::new(content),
            next_gen: AtomicU64::new(0),
            user_dirs: Arc::new(user_dirs),
        }
    }

    pub fn config(&self) -> &Config {
        &self.shared.cfg
    }

    pub fn status(&self) -> IndexStatus {
        self.shared.status()
    }

    /// Runs `query` over `scope`, delivering batches to `sink` on a worker thread.
    pub fn query(
        &self,
        query: Query,
        scope: Scope,
        sink: impl FnMut(ResultBatch) + Send + 'static,
    ) -> QueryHandle {
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let (shared, user_dirs, c, d) = (
            self.shared.clone(),
            self.user_dirs.clone(),
            cancel.clone(),
            done.clone(),
        );
        let thread = std::thread::Builder::new()
            .name("search-query".into())
            .spawn(move || {
                let sink: Mutex<ResultSink> = Mutex::new(Box::new(sink));
                execute(&shared, &query, &scope, generation, &c, &sink, &user_dirs);
                d.store(true, Ordering::SeqCst);
            })
            .expect("spawn query thread");
        QueryHandle {
            generation,
            cancel,
            done,
            thread: Some(thread),
        }
    }

    /// Parses `text` and runs it.
    pub fn query_text(
        &self,
        text: &str,
        options: QueryOptions,
        scope: Scope,
        sink: impl FnMut(ResultBatch) + Send + 'static,
    ) -> QueryHandle {
        self.query(Query::parse(text, options), scope, sink)
    }

    /// Runs a query and collects every result (blocking; for tools and tests).
    pub fn query_blocking(&self, query: Query, scope: Scope) -> Vec<Hit> {
        let out = Arc::new(Mutex::new(Vec::new()));
        let o = out.clone();
        let h = self.query(query, scope, move |b| {
            let mut v = o.lock();
            if b.replace {
                v.clear();
            }
            v.extend(b.hits);
        });
        h.wait();
        std::mem::take(&mut *out.lock())
    }

    /// Full-text search over `scope`, streaming per-file results to `sink`.
    pub fn grep(
        &self,
        query: GrepQuery,
        scope: Scope,
        sink: impl FnMut(GrepBatch) + Send + 'static,
    ) -> QueryHandle {
        let generation = self.next_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let cancel = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let (shared, c, d) = (self.shared.clone(), cancel.clone(), done.clone());
        let thread = std::thread::Builder::new()
            .name("search-grep".into())
            .spawn(move || {
                let sink: Mutex<GrepSink> = Mutex::new(Box::new(sink));
                grep::run(&shared, &query, &scope, generation, &c, &sink);
                d.store(true, Ordering::SeqCst);
            })
            .expect("spawn grep thread");
        QueryHandle {
            generation,
            cancel,
            done,
            thread: Some(thread),
        }
    }

    /// Runs a grep and collects all batches (blocking; for tools and tests).
    pub fn grep_blocking(
        &self,
        query: GrepQuery,
        scope: Scope,
    ) -> (Vec<grep::FileMatches>, grep::GrepStats, Option<String>) {
        let out = Arc::new(Mutex::new((Vec::new(), grep::GrepStats::default(), None)));
        let o = out.clone();
        let h = self.grep(query, scope, move |b| {
            let mut v = o.lock();
            v.0.extend(b.files);
            v.1 = b.stats;
            if b.error.is_some() {
                v.2 = b.error;
            }
        });
        h.wait();
        std::mem::take(&mut *out.lock())
    }

    /// Records that the user opened `path` (frecency ranking). Non-blocking.
    pub fn record_open(&self, path: &Path) {
        let _ = self.shared.cmd.send(Cmd::RecordOpen(path.to_path_buf()));
    }

    /// Recently opened paths, newest first.
    pub fn recent_opens(&self, limit: usize) -> Vec<PathBuf> {
        self.shared.history.lock().recent(limit)
    }

    /// Pauses background crawling and content indexing (queries keep working).
    pub fn pause(&self) {
        self.shared.set_paused(true);
        (self.shared.waker)();
    }

    pub fn resume(&self) {
        self.shared.set_paused(false);
        (self.shared.waker)();
    }

    /// Re-lists the given folders (e.g. after the app changed them itself), recursively when
    /// `deep`.
    pub fn rescan(&self, paths: Vec<PathBuf>, deep: bool) {
        let _ = self.shared.cmd.send(Cmd::Rescan { paths, deep });
    }

    /// Full metadata refresh of the whole index in the background.
    pub fn refresh(&self) {
        let _ = self.shared.cmd.send(Cmd::Refresh);
    }

    /// Writes the snapshot now (if changed).
    pub fn save_snapshot(&self) {
        let _ = self.shared.cmd.send(Cmd::Save);
    }

    /// Waits until the indexer has no queued work (for tools and tests). Returns false on
    /// timeout.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        let mut stable = 0;
        while start.elapsed() < timeout {
            let idle = self.shared.idle.load(Ordering::SeqCst)
                && self.shared.pending.load(Ordering::SeqCst) == 0
                && !self.shared.scanning.load(Ordering::SeqCst)
                && self.shared.complete.load(Ordering::SeqCst);
            stable = if idle { stable + 1 } else { 0 };
            if stable >= 3 {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    /// Waits until the content index finished a sync pass (for tools and tests).
    pub fn wait_content_ready(&self, timeout: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < timeout {
            let st = self.shared.content.status();
            if st.ready && !st.building {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// Command palette: ranks `items` (app actions, locations…) together with matching files
    /// and folders from the index and recently opened items. A leading `>` restricts to actions.
    /// Runs synchronously; with a large index it takes a few milliseconds.
    pub fn palette(&self, text: &str, items: &[PaletteItem], limit: usize) -> Vec<PaletteHit> {
        let (actions_only, text) = match text.trim_start().strip_prefix('>') {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        let mut hits: Vec<PaletteHit> = palette::rank(text, items, limit)
            .into_iter()
            .map(|mut h| {
                if h.kind == PaletteKind::Action {
                    h.score += 50;
                }
                h
            })
            .collect();
        if actions_only || text.trim().is_empty() {
            return hits;
        }
        let home = crate::paths::home();
        let detail = |p: &Path| -> Option<String> {
            let parent = p.parent()?;
            Some(match parent.strip_prefix(&home) {
                Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => parent.display().to_string(),
            })
        };
        // Recently opened items.
        let recents: Vec<PaletteItem> = self
            .recent_opens(100)
            .into_iter()
            .map(|p| PaletteItem {
                id: p.to_string_lossy().into_owned(),
                title: p
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                keywords: Vec::new(),
                detail: detail(&p),
                kind: PaletteKind::Recent,
                boost: 120,
                path: Some(p),
            })
            .collect();
        hits.extend(palette::rank(text, &recents, limit));
        // Files and folders from the index.
        if self.shared.cfg.index.enabled {
            let q = Query::parse(
                text,
                QueryOptions {
                    mode: MatchMode::Fuzzy,
                    limit,
                    ..Default::default()
                },
            );
            let comp = Compiled::new(&q, &self.shared.cfg);
            let collected = Arc::new(Mutex::new(Vec::<Hit>::new()));
            let c2 = collected.clone();
            let sink: Mutex<ResultSink> = Mutex::new(Box::new(move |b: ResultBatch| {
                let mut v = c2.lock();
                if b.replace {
                    v.clear();
                }
                v.extend(b.hits);
            }));
            let cancel = AtomicBool::new(false);
            let frecency = self.shared.frecency.read().clone();
            let ctx = RunCtx {
                generation: 0,
                cancel: &cancel,
                sink: &sink,
                started: Instant::now(),
                limit,
                batch: limit.max(1),
                now: crate::sys::now(),
                frecency: &frecency,
                user_dirs: &self.user_dirs,
                index_complete: true,
                warnings: &[],
            };
            {
                let ix = self.shared.index.read();
                run_indexed(&ix, &comp, None, &ctx);
            }
            let files = std::mem::take(&mut *collected.lock());
            for h in files {
                let id = h.path.to_string_lossy().into_owned();
                if hits.iter().any(|x| x.id == id) {
                    continue;
                }
                hits.push(PaletteHit {
                    detail: detail(&h.path),
                    id,
                    title: h.name,
                    kind: if h.is_dir {
                        PaletteKind::Folder
                    } else {
                        PaletteKind::File
                    },
                    path: Some(h.path),
                    score: h.score,
                    title_ranges: h.name_ranges,
                });
            }
        }
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then(a.title.len().cmp(&b.title.len()))
        });
        hits.truncate(limit);
        hits
    }

    /// Stops all background threads and saves the index. Called automatically on drop.
    pub fn shutdown(&self) {
        if let Some(mut e) = self.engine.lock().take() {
            e.stop(&self.shared);
        }
        self.shared.stop.store(true, Ordering::SeqCst);
        self.shared.wake_all();
        if let Some(c) = self.content.lock().take() {
            let _ = c.join();
        }
    }
}

impl Drop for SearchService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn execute(
    shared: &Shared,
    q: &Query,
    scope: &Scope,
    generation: u64,
    cancel: &AtomicBool,
    sink: &Mutex<ResultSink>,
    user_dirs: &[PathBuf],
) {
    let cfg = &shared.cfg;
    let comp = Compiled::new(q, cfg);
    let limit = if q.options.limit > 0 {
        q.options.limit
    } else {
        cfg.query.max_results
    };
    let frecency = shared.frecency.read().clone();
    let complete = shared.complete.load(Ordering::SeqCst);
    let mut ctx = RunCtx {
        generation,
        cancel,
        sink,
        started: Instant::now(),
        limit,
        batch: cfg.query.batch_size.max(1),
        now: crate::sys::now(),
        frecency: &frecency,
        user_dirs,
        index_complete: complete,
        warnings: &q.warnings,
    };
    let use_index = cfg.index.enabled && !shared.index.read().roots().is_empty();
    match scope {
        Scope::Everywhere => {
            if use_index {
                let ix = shared.index.read();
                run_indexed(&ix, &comp, None, &ctx);
            } else {
                ctx.index_complete = true;
                run_live(
                    cfg,
                    &shared.rules,
                    &shared.creds,
                    &comp,
                    &cfg.index.resolved_roots(),
                    &ctx,
                );
            }
        }
        Scope::Folders(folders) => {
            let folders: Vec<PathBuf> =
                folders.iter().map(|f| crate::paths::normalize(f)).collect();
            if use_index && complete {
                let ix = shared.index.read();
                let ids: Option<Vec<u32>> = folders
                    .iter()
                    .map(|f| {
                        ix.lookup(f).filter(|&id| {
                            let n = ix.node(id);
                            n.is_dir() && !n.has(flags::MOUNT) && !n.has(flags::UNREADABLE)
                        })
                    })
                    .collect();
                if let Some(ids) = ids {
                    run_indexed(&ix, &comp, Some(&ids), &ctx);
                    return;
                }
            }
            ctx.index_complete = true;
            run_live(cfg, &shared.rules, &shared.creds, &comp, &folders, &ctx);
        }
    }
}
