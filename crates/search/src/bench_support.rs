//! Helpers for the `bench` example: synthetic in-memory indexes and synchronous query runs.
//! Not part of the stable API.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use parking_lot::Mutex;

use crate::config::Config;
use crate::exclude::Rules;
use crate::index::{BuildCtx, Index, snapshot};
use crate::query::Query;
use crate::query::exec::{Compiled, Hit, ResultBatch, ResultSink, RunCtx, run_indexed};
use crate::sys::{Creds, FileType, RawEntry};

/// Deterministic xorshift PRNG.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n.max(1)
    }
    pub fn pick<'a, T>(&mut self, v: &'a [T]) -> &'a T {
        &v[self.below(v.len() as u64) as usize]
    }
}

pub const WORDS: &[&str] = &[
    "report",
    "budget",
    "main",
    "config",
    "server",
    "client",
    "image",
    "photo",
    "holiday",
    "invoice",
    "notes",
    "draft",
    "final",
    "test",
    "utils",
    "index",
    "readme",
    "data",
    "model",
    "view",
    "controller",
    "service",
    "handler",
    "parser",
    "lexer",
    "render",
    "theme",
    "icon",
    "backup",
    "archive",
    "music",
    "song",
    "video",
    "movie",
    "meeting",
    "project",
    "design",
    "sketch",
    "summary",
    "plan",
    "list",
    "todo",
    "letter",
    "resume",
    "thesis",
    "chapter",
    "scan",
    "receipt",
    "contract",
    "schedule",
    "travel",
    "family",
    "garden",
    "recipe",
    "kernel",
    "driver",
    "network",
    "socket",
    "buffer",
    "cache",
    "query",
    "search",
    "finder",
    "window",
    "layout",
    "widget",
    "button",
    "label",
    "table",
    "chart",
];
pub const EXTS: &[&str] = &[
    "txt", "md", "rs", "py", "js", "ts", "c", "h", "json", "toml", "yaml", "pdf", "docx", "odt",
    "xlsx", "png", "jpg", "jpeg", "svg", "mp3", "flac", "mp4", "mkv", "zip", "tar.gz", "html",
    "css", "log", "csv", "sh",
];

/// A random file name such as `budget_report-3.pdf` or `ParserTest.rs`.
pub fn file_name(r: &mut Rng) -> String {
    let a = r.pick(WORDS);
    let b = r.pick(WORDS);
    let ext = r.pick(EXTS);
    match r.below(6) {
        0 => format!("{a}_{b}.{ext}"),
        1 => format!("{a}-{b}-{}.{ext}", r.below(100)),
        2 => {
            let cap = |s: &str| s[..1].to_uppercase() + &s[1..];
            format!("{}{}.{ext}", cap(a), cap(b))
        }
        3 => format!("IMG_{:04}.{ext}", r.below(10000)),
        4 => format!("{a} {b} {}.{ext}", 2000 + r.below(26)),
        _ => format!("{a}.{ext}"),
    }
}

/// A random folder name.
pub fn dir_name(r: &mut Rng) -> String {
    let a = r.pick(WORDS);
    match r.below(4) {
        0 => a.to_string(),
        1 => format!("{a}-{}", r.below(50)),
        2 => format!("{}{}", a[..1].to_uppercase(), &a[1..]),
        _ => format!("{a}_{}", r.pick(WORDS)),
    }
}

/// Builds an in-memory index of roughly `files` entries under the fake root `/bench`, with
/// ~1 folder per 12 files spread over a realistic depth distribution.
pub fn synthetic_index(files: usize, seed: u64) -> Index {
    let rules = Rules::none();
    let creds = Creds::current();
    let ctx = BuildCtx {
        rules: &rules,
        creds: &creds,
    };
    let mut r = Rng::new(seed);
    let now = crate::sys::now();
    let raw = |name: String, dir: bool, size: u64, age: i64| RawEntry {
        name: name.into_bytes(),
        ftype: if dir { FileType::Dir } else { FileType::File },
        size,
        mtime: (now - age) * 1_000_000_000,
        btime: now - age - 1000,
        mode: if dir { 0o755 } else { 0o644 },
        uid: creds.uid,
        gid: 0,
        dev: 1,
    };
    let mut ix = Index::new();
    ix.begin_bulk();
    let root = ix.add_root(Path::new("/bench"), &raw("bench".into(), true, 0, 0));
    let mut dirs = vec![root];
    let mut n = 0;
    while n < files {
        // Pick a parent biased towards recent (deeper) folders.
        let parent = if dirs.len() > 1 && r.below(3) > 0 {
            dirs[dirs.len() - 1 - r.below((dirs.len() as u64).min(40)) as usize]
        } else {
            *r.pick(&dirs)
        };
        let depth = ix.node(parent).depth;
        if depth < 12 && r.below(12) == 0 {
            let d = ix.insert(
                parent,
                &raw(dir_name(&mut r), true, 0, r.below(3 * 365 * 86400) as i64),
                &ctx,
                false,
                false,
            );
            dirs.push(d);
        } else {
            let size = if r.below(10) == 0 {
                r.below(50_000_000)
            } else {
                r.below(200_000)
            };
            ix.insert(
                parent,
                &raw(
                    file_name(&mut r),
                    false,
                    size,
                    r.below(5 * 365 * 86400) as i64,
                ),
                &ctx,
                false,
                false,
            );
        }
        n += 1;
    }
    ix.end_bulk();
    ix
}

/// Timing of one synchronous query.
pub struct QueryTiming {
    pub first_batch: Option<Duration>,
    pub total: Duration,
    pub matches: usize,
    pub hits: Vec<Hit>,
}

/// Runs `q` over `ix` on the calling thread (parallel scan inside).
pub fn run_query(ix: &Index, q: &Query, cfg: &Config) -> QueryTiming {
    let comp = Compiled::new(q, cfg);
    let started = Instant::now();
    let state = std::sync::Arc::new(Mutex::new((None::<Duration>, 0usize, Vec::<Hit>::new())));
    let s2 = state.clone();
    let sink: Mutex<ResultSink> = Mutex::new(Box::new(move |b: ResultBatch| {
        let mut g = s2.lock();
        if g.0.is_none() && !b.hits.is_empty() {
            g.0 = Some(started.elapsed());
        }
        g.1 = b.total;
        if b.replace {
            g.2.clear();
        }
        g.2.extend(b.hits);
    }));
    let cancel = AtomicBool::new(false);
    let fre = std::collections::HashMap::new();
    let ctx = RunCtx {
        generation: 1,
        cancel: &cancel,
        sink: &sink,
        started,
        limit: if q.options.limit > 0 {
            q.options.limit
        } else {
            cfg.query.max_results
        },
        batch: cfg.query.batch_size,
        now: crate::sys::now(),
        frecency: &fre,
        user_dirs: &[],
        index_complete: true,
        warnings: &[],
    };
    run_indexed(ix, &comp, None, &ctx);
    let total = started.elapsed();
    let mut g = state.lock();
    QueryTiming {
        first_batch: g.0,
        total,
        matches: g.1,
        hits: std::mem::take(&mut g.2),
    }
}

/// Saves `ix` as a snapshot.
pub fn save_snapshot(ix: &Index, path: &Path) -> std::io::Result<()> {
    snapshot::save(path, &ix.snapshot_data(), 7)
}

/// Loads a snapshot saved by [`save_snapshot`].
pub fn load_snapshot(path: &Path) -> Option<Index> {
    snapshot::load(path, 7).ok().map(|(ix, _)| ix)
}
