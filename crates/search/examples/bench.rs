//! Search benchmarks on synthetic data.
//!
//! ```sh
//! cargo run --release -p search --example bench -- [--files 100000] [--sim 1000000]
//!     [--text-mb 256] [--dir /path/on/disk] [--full] [--iters 40]
//! ```
//!
//! * `--sim N`: in-memory index of N simulated entries (query latency, memory, snapshot).
//! * `--files N`: real files written below `--dir` (default: the system temp dir) and crawled.
//! * `--full`: also crawl a 1,000,000-file tree on disk (needs ~4 GB of inodes/space).
//! * `--text-mb N`: size of the synthetic text corpus for full-text throughput.
//!
//! Everything is generated in a fresh temporary directory and deleted afterwards.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use search::bench_support::{self, Rng};
use search::{CaseMode, Config, GrepQuery, MatchMode, Query, QueryOptions, Scope, SearchService};

struct Args {
    files: usize,
    sim: usize,
    text_mb: usize,
    dir: PathBuf,
    full: bool,
    iters: usize,
}

fn args() -> Args {
    let mut a = Args {
        files: 100_000,
        sim: 1_000_000,
        text_mb: 256,
        dir: std::env::temp_dir(),
        full: false,
        iters: 40,
    };
    let v: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < v.len() {
        let next = |i: usize| v.get(i + 1).cloned().unwrap_or_default();
        match v[i].as_str() {
            "--files" => a.files = next(i).parse().unwrap_or(a.files),
            "--sim" => a.sim = next(i).parse().unwrap_or(a.sim),
            "--text-mb" => a.text_mb = next(i).parse().unwrap_or(a.text_mb),
            "--dir" => a.dir = PathBuf::from(next(i)),
            "--iters" => a.iters = next(i).parse().unwrap_or(a.iters),
            "--full" => {
                a.full = true;
                i += 1;
                continue;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
        i += 2;
    }
    a
}

fn ms(d: Duration) -> String {
    let m = d.as_secs_f64() * 1000.0;
    if m < 10.0 {
        format!("{m:.2} ms")
    } else {
        format!("{m:.1} ms")
    }
}

fn pct(v: &mut [Duration], p: f64) -> Duration {
    v.sort();
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i.min(v.len() - 1)]
}

fn machine() -> (String, usize) {
    let model = std::fs::read_to_string("/proc/cpuinfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("model name"))
                .map(|l| l.split(':').nth(1).unwrap_or("").trim().to_string())
        })
        .unwrap_or_else(|| "unknown".into());
    (
        model,
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1),
    )
}

fn fs_type(p: &Path) -> String {
    let mounts = std::fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let mut best = (0usize, String::from("?"));
    for l in mounts.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() > 2 && p.starts_with(f[1]) && f[1].len() >= best.0 {
            best = (f[1].len(), f[2].to_string());
        }
    }
    best.1
}

fn which(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
        .unwrap_or(false)
}

fn time_cmd(cmd: &mut Command) -> Option<Duration> {
    let t = Instant::now();
    let out = cmd.output().ok()?;
    let _ = out;
    Some(t.elapsed())
}

fn query_cases() -> Vec<(&'static str, &'static str, MatchMode)> {
    vec![
        ("substring, 2 chars", "re", MatchMode::Substring),
        ("substring word", "report", MatchMode::Substring),
        ("two words", "budget report", MatchMode::Substring),
        ("exact-ish name", "main.rs", MatchMode::Substring),
        ("fuzzy", "bdgrpt", MatchMode::Fuzzy),
        ("glob", "*.rs", MatchMode::Substring),
        ("regex", r"/^img_\d{3}5/", MatchMode::Substring),
        ("path term", "project/report", MatchMode::Substring),
        ("kind + size", "kind:image size:>1mb", MatchMode::Substring),
        (
            "ext + date",
            "ext:pdf modified:thisyear",
            MatchMode::Substring,
        ),
        ("in: folder name", "in:project notes", MatchMode::Substring),
        (
            "OR + negation",
            "invoice | receipt -ext:pdf",
            MatchMode::Substring,
        ),
        ("no match", "zzqqxxjj", MatchMode::Substring),
    ]
}

fn bench_queries(ix: &search::index::Index, cfg: &Config, iters: usize) {
    println!("| query | mode | matches | first batch p50 | p50 | p95 | p99 |");
    println!("|---|---|---:|---:|---:|---:|---:|");
    for (label, text, mode) in query_cases() {
        let q = Query::parse(
            text,
            QueryOptions {
                mode,
                ..Default::default()
            },
        );
        // Warm-up.
        let _ = bench_support::run_query(ix, &q, cfg);
        let mut totals = Vec::new();
        let mut firsts = Vec::new();
        let mut matches = 0;
        for _ in 0..iters {
            let t = bench_support::run_query(ix, &q, cfg);
            totals.push(t.total);
            firsts.push(t.first_batch.unwrap_or(t.total));
            matches = t.matches;
        }
        println!(
            "| {label} `{text}` | {:?} | {matches} | {} | {} | {} | {} |",
            mode,
            ms(pct(&mut firsts, 0.5)),
            ms(pct(&mut totals, 0.5)),
            ms(pct(&mut totals, 0.95)),
            ms(pct(&mut totals, 0.99))
        );
    }
}

fn simulated(a: &Args) {
    println!("\n## Simulated in-memory index ({} entries)\n", a.sim);
    let t = Instant::now();
    let ix = bench_support::synthetic_index(a.sim, 42);
    println!("- build (single thread, in memory): {}", ms(t.elapsed()));
    println!("- entries: {}, folders: {}", ix.len(), ix.dir_count());
    println!(
        "- index memory: {:.1} MB, **{:.1} bytes/entry**",
        ix.memory_bytes() as f64 / 1e6,
        ix.memory_bytes() as f64 / ix.len() as f64
    );
    let tmp = tempfile::Builder::new()
        .prefix("msf-bench-snap")
        .tempdir_in(&a.dir)
        .unwrap();
    let p = tmp.path().join("index");
    let t = Instant::now();
    bench_support::save_snapshot(&ix, &p).unwrap();
    let save = t.elapsed();
    let size = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
    let mut loads = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let back = bench_support::load_snapshot(&p).expect("load");
        loads.push(t.elapsed());
        assert_eq!(back.len(), ix.len());
    }
    println!(
        "- snapshot: {:.1} MB, save {}, load (warm page cache) p50 {} / max {}",
        size as f64 / 1e6,
        ms(save),
        ms(pct(&mut loads.clone(), 0.5)),
        ms(*loads.iter().max().unwrap())
    );
    println!();
    let cfg = Config::default();
    bench_queries(&ix, &cfg, a.iters);
}

/// Writes `n` empty/sparse files with synthetic names; returns the root.
fn make_tree(base: &Path, n: usize, seed: u64) -> PathBuf {
    let root = base.join("tree");
    let mut r = Rng::new(seed);
    let mut dirs = vec![root.clone()];
    std::fs::create_dir_all(&root).unwrap();
    let mut made = 0;
    while made < n {
        let parent = if dirs.len() > 1 && r.below(3) > 0 {
            dirs[dirs.len() - 1 - r.below((dirs.len() as u64).min(40)) as usize].clone()
        } else {
            r.pick(&dirs).clone()
        };
        if parent.components().count() < root.components().count() + 10 && r.below(12) == 0 {
            let d = parent.join(bench_support::dir_name(&mut r));
            if std::fs::create_dir(&d).is_ok() {
                dirs.push(d);
                made += 1;
            }
        } else {
            let f = parent.join(bench_support::file_name(&mut r));
            if let Ok(file) = std::fs::File::create_new(&f) {
                if r.below(10) == 0 {
                    let _ = file.set_len(r.below(5_000_000));
                }
                made += 1;
            }
        }
    }
    root
}

fn crawl(a: &Args, n: usize) {
    println!(
        "\n## Crawl of {n} real entries on {} ({})\n",
        a.dir.display(),
        fs_type(&a.dir)
    );
    let base = tempfile::Builder::new()
        .prefix("msf-bench-tree")
        .tempdir_in(&a.dir)
        .unwrap();
    let state = tempfile::Builder::new()
        .prefix("msf-bench-state")
        .tempdir_in(&a.dir)
        .unwrap();
    let t = Instant::now();
    let root = make_tree(base.path(), n, 7);
    println!("- tree generation: {}", ms(t.elapsed()));
    let mut cfg = Config::default();
    cfg.index.roots = vec![root.to_string_lossy().into_owned()];
    cfg.storage.cache_dir = Some(state.path().join("cache"));
    cfg.storage.data_dir = Some(state.path().join("data"));
    cfg.content_index.enabled = false;
    cfg.query.boost_user_dirs = false;
    // Warm the dentry cache once so runs are comparable, then measure.
    let _ = Command::new("find")
        .arg(&root)
        .arg("-name")
        .arg("*.nothing")
        .output();
    for (label, low) in [
        ("normal priority", false),
        ("idle priority (default)", true),
    ] {
        let mut c = cfg.clone();
        c.resources.low_priority = low;
        c.index.persist = false;
        let t = Instant::now();
        let svc = SearchService::start(c, || {});
        assert!(svc.wait_idle(Duration::from_secs(600)));
        let el = t.elapsed();
        let st = svc.status();
        println!(
            "- crawl, {label}, {} threads: **{}** ({} entries, {:.0} entries/s, index {:.1} bytes/entry)",
            cfg.resources.crawl_threads(),
            ms(el),
            st.indexed,
            st.indexed as f64 / el.as_secs_f64(),
            st.memory_bytes as f64 / st.indexed.max(1) as f64
        );
    }
    // Snapshot restart.
    {
        let svc = SearchService::start(cfg.clone(), || {});
        assert!(svc.wait_idle(Duration::from_secs(600)));
        svc.shutdown();
    }
    let size = std::fs::metadata(state.path().join("cache/index"))
        .map(|m| m.len())
        .unwrap_or(0);
    let t = Instant::now();
    let svc = SearchService::start(cfg.clone(), || {});
    while svc.status().indexed == 0 {
        std::thread::sleep(Duration::from_micros(200));
    }
    let loaded = t.elapsed();
    assert!(svc.wait_idle(Duration::from_secs(600)));
    let reconciled = t.elapsed();
    println!(
        "- restart from snapshot ({:.1} MB): searchable after {}, reconciliation (stat of every folder) done after {}",
        size as f64 / 1e6,
        ms(loaded),
        ms(reconciled)
    );
    // Query latency through the service (includes thread spawn and path building).
    let mut lat = Vec::new();
    let mut count = 0;
    for _ in 0..a.iters {
        let t = Instant::now();
        let h = svc.query_blocking(
            Query::parse("report", QueryOptions::default()),
            Scope::Everywhere,
        );
        lat.push(t.elapsed());
        count = h.len();
    }
    println!(
        "- service query `report` ({count} hits delivered): p50 {}, p95 {}",
        ms(pct(&mut lat, 0.5)),
        ms(pct(&mut lat, 0.95))
    );
    let best = |cmd: &str, args: &[&str]| {
        (0..3)
            .filter_map(|_| time_cmd(Command::new(cmd).args(args).arg(&root)))
            .min()
    };
    if let Some(d) = (0..3)
        .filter_map(|_| time_cmd(Command::new("find").arg(&root).args(["-iname", "*report*"])))
        .min()
    {
        println!(
            "- for comparison, `find <tree> -iname '*report*'` (warm cache, best of 3): {}",
            ms(d)
        );
    }
    if which("fd") {
        if let Some(d) = best("fd", &["-uu", "report"]) {
            println!(
                "- for comparison, `fd -uu report <tree>` (best of 3): {}",
                ms(d)
            );
        }
    } else {
        println!("- `fd` not installed — not compared");
    }
    // Live search (no index) over the same tree.
    drop(svc);
    let mut c = cfg.clone();
    c.index.enabled = false;
    let live = SearchService::start(c, || {});
    let t = Instant::now();
    let h = live.query_blocking(
        Query::parse("report", QueryOptions::default()),
        Scope::folder(&root),
    );
    println!(
        "- live (non-indexed) search `report` over the tree: {} ({} hits)",
        ms(t.elapsed()),
        h.len()
    );
}

fn make_corpus(base: &Path, mb: usize) -> (PathBuf, u64) {
    let root = base.join("corpus");
    let mut r = Rng::new(99);
    let mut total = 0u64;
    let file_size = 64 * 1024;
    let files = (mb * 1024 * 1024) / file_size;
    for i in 0..files {
        let dir = root.join(format!("d{}", i % 64));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = String::with_capacity(file_size + 100);
        let mut line = 0;
        while s.len() < file_size {
            line += 1;
            let words = 6 + r.below(10);
            for w in 0..words {
                if w > 0 {
                    s.push(' ');
                }
                s.push_str(r.pick(bench_support::WORDS));
            }
            if r.below(20000) == 0 {
                s.push_str(" zanzibar_needle");
            }
            s.push('\n');
        }
        let _ = line;
        total += s.len() as u64;
        std::fs::write(dir.join(format!("f{i}.txt")), s).unwrap();
    }
    (root, total)
}

fn fulltext(a: &Args) {
    println!(
        "\n## Full-text search over a {} MB synthetic text corpus on {} ({})\n",
        a.text_mb,
        a.dir.display(),
        fs_type(&a.dir)
    );
    let base = tempfile::Builder::new()
        .prefix("msf-bench-text")
        .tempdir_in(&a.dir)
        .unwrap();
    let state = tempfile::Builder::new()
        .prefix("msf-bench-tstate")
        .tempdir_in(&a.dir)
        .unwrap();
    let (root, bytes) = make_corpus(base.path(), a.text_mb);
    let mut cfg = Config::default();
    cfg.index.roots = vec![root.to_string_lossy().into_owned()];
    cfg.storage.cache_dir = Some(state.path().join("cache"));
    cfg.storage.data_dir = Some(state.path().join("data"));
    cfg.content_index.enabled = false;
    cfg.resources.low_priority = false;
    cfg.query.boost_user_dirs = false;
    cfg.grep.max_total_matches = 1_000_000;
    let svc = SearchService::start(cfg.clone(), || {});
    assert!(svc.wait_idle(Duration::from_secs(600)));
    let scope = Scope::folder(&root);
    // Warm the page cache.
    let _ = svc.grep_blocking(GrepQuery::literal("warmup_nothing"), scope.clone());
    println!("| search | matches | files / MB read | time (best of 3) | throughput |");
    println!("|---|---:|---:|---:|---:|");
    let cases: Vec<(&str, GrepQuery)> = vec![
        (
            "literal, rare (`zanzibar_needle`)",
            GrepQuery {
                case: CaseMode::Sensitive,
                ..GrepQuery::literal("zanzibar_needle")
            },
        ),
        (
            "literal, case-insensitive (`Zanzibar_Needle`)",
            GrepQuery::literal("Zanzibar_Needle"),
        ),
        (
            "literal, common (`budget report`)",
            GrepQuery {
                case: CaseMode::Sensitive,
                ..GrepQuery::literal("budget report")
            },
        ),
        (
            "regex (`\\bcache\\w*\\s+query\\b`)",
            GrepQuery {
                case: CaseMode::Sensitive,
                ..GrepQuery::regex(r"\bcache\w*\s+query\b")
            },
        ),
        (
            "whole word (`plan`)",
            GrepQuery {
                whole_word: true,
                case: CaseMode::Sensitive,
                ..GrepQuery::literal("plan")
            },
        ),
    ];
    for (label, q) in cases {
        let mut best = Duration::MAX;
        let mut n = 0;
        let mut read = (0, 0);
        for _ in 0..3 {
            let t = Instant::now();
            let (files, stats, _) = svc.grep_blocking(q.clone(), scope.clone());
            best = best.min(t.elapsed());
            n = stats
                .matches
                .max(files.iter().map(|f| f.matches.len() as u64).sum());
            read = (stats.files_searched, stats.bytes_searched);
        }
        println!(
            "| {label} | {n} | {} / {:.0} | {} | {:.0} MB/s |",
            read.0,
            read.1 as f64 / 1e6,
            ms(best),
            read.1 as f64 / 1e6 / best.as_secs_f64()
        );
    }
    for (name, args) in [
        ("grep", vec!["-rF", "zanzibar_needle"]),
        ("rg", vec!["-uuu", "-F", "zanzibar_needle"]),
    ] {
        if which(name) {
            let mut best = Duration::MAX;
            for _ in 0..3 {
                let mut c = Command::new(name);
                c.args(&args).arg(&root);
                if let Some(d) = time_cmd(&mut c) {
                    best = best.min(d);
                }
            }
            println!(
                "| for comparison: `{name} {}` | | | {} | {:.0} MB/s |",
                args.join(" "),
                ms(best),
                bytes as f64 / 1e6 / best.as_secs_f64()
            );
        } else {
            println!("| `{name}` not installed — not compared | | | | |");
        }
    }
    if which("grep") {
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let mut c = Command::new("grep");
            c.args(["-riF", "Zanzibar_Needle"]).arg(&root);
            if let Some(d) = time_cmd(&mut c) {
                best = best.min(d);
            }
        }
        println!(
            "| for comparison: `grep -riF Zanzibar_Needle` | | | {} | {:.0} MB/s |",
            ms(best),
            bytes as f64 / 1e6 / best.as_secs_f64()
        );
    }
    drop(svc);
    // Content index.
    let mut c = cfg.clone();
    c.content_index.enabled = true;
    let svc = SearchService::start(c, || {});
    assert!(svc.wait_idle(Duration::from_secs(600)));
    let t = Instant::now();
    assert!(svc.wait_content_ready(Duration::from_secs(1800)));
    let build = t.elapsed();
    let st = svc.status().content;
    println!(
        "\n- content index build (normal priority): {} for {} files ({:.0} MB/s), index memory {:.1} MB",
        ms(build),
        st.files,
        st.bytes_indexed as f64 / 1e6 / build.as_secs_f64(),
        st.memory_bytes as f64 / 1e6
    );
    for (label, q) in [
        (
            "rare literal `zanzibar_needle`",
            GrepQuery::literal("zanzibar_needle"),
        ),
        (
            "common literal `budget report`",
            GrepQuery::literal("budget report"),
        ),
    ] {
        let mut lat = Vec::new();
        let mut used = false;
        let mut files_searched = 0;
        for _ in 0..10 {
            let t = Instant::now();
            let (_, stats, _) = svc.grep_blocking(q.clone(), Scope::Everywhere);
            lat.push(t.elapsed());
            used = stats.used_content_index;
            files_searched = stats.files_searched;
        }
        println!(
            "- grep with content index, {label}: p50 {} (index used: {used}, files verified: {files_searched})",
            ms(pct(&mut lat, 0.5))
        );
    }
}

fn main() {
    let a = args();
    let (model, n) = machine();
    println!("# MacSuite Finder search benchmark\n");
    println!("- CPU: {model}");
    println!("- nproc: {n}");
    simulated(&a);
    crawl(&a, a.files);
    if a.full {
        crawl(&a, 1_000_000);
    }
    fulltext(&a);
}
