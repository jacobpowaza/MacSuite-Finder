//! End-to-end tests of the search service over synthetic temporary trees.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

use search::{
    CaseMode, Config, GrepMode, GrepQuery, MatchMode, PaletteItem, PaletteKind, Query,
    QueryOptions, ResultSource, Scope, SearchService, SortOrder, WatchMode,
};

const WAIT: Duration = Duration::from_secs(20);

fn tempdir() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("msf-test-")
        .tempdir()
        .unwrap()
}

fn write(p: &Path, body: &[u8]) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, body).unwrap();
}

fn set_mtime(p: &Path, secs_ago: u64) {
    let f = std::fs::File::options().write(true).open(p).unwrap();
    f.set_modified(SystemTime::now() - Duration::from_secs(secs_ago))
        .unwrap();
}

fn make_zip(path: &Path, parts: &[(&str, &str)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let f = std::fs::File::create(path).unwrap();
    let mut z = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in parts {
        z.start_file(*name, opts).unwrap();
        z.write_all(body.as_bytes()).unwrap();
    }
    z.finish().unwrap();
}

/// A small tree exercising most filters.
fn build_tree(root: &Path) {
    write(
        &root.join("Documents/Annual Report 2024.pdf"),
        b"%PDF-1.4 not really",
    );
    set_mtime(
        &root.join("Documents/Annual Report 2024.pdf"),
        6 * 365 * 86400,
    );
    make_zip(
        &root.join("Documents/report-draft.docx"),
        &[(
            "word/document.xml",
            "<w:document><w:body><w:p><w:r><w:t>Quarterly budget figures</w:t></w:r></w:p><w:p><w:r><w:t>Second paragraph</w:t></w:r></w:p></w:body></w:document>",
        )],
    );
    make_zip(
        &root.join("Documents/notes.odt"),
        &[(
            "content.xml",
            "<office:text><text:p>Meeting notes about the budget</text:p></office:text>",
        )],
    );
    write(
        &root.join("Projects/app/src/main.rs"),
        b"// entry point\nfn main() {\n    println!(\"hello world\");\n}\n",
    );
    write(
        &root.join("Projects/app/src/config.rs"),
        b"pub struct Config {\n    pub verbose: bool,\n}\n// Println is not println\n",
    );
    write(
        &root.join("Projects/app/Cargo.toml"),
        b"[package]\nname = \"app\"\n",
    );
    write(
        &root.join("Projects/app/target/debug/app"),
        b"\x7fELF binary println",
    );
    write(
        &root.join("Projects/app/node_modules/dep/index.js"),
        b"module.exports = 1; println",
    );
    write(&root.join(".hidden/secret.txt"), b"hidden println");
    write(&root.join("Pictures/IMG_0001.JPG"), b"\xff\xd8\xff");
    write(&root.join("Pictures/holiday.png"), b"\x89PNG");
    write(&root.join("Music/song.mp3"), b"ID3");
    write(&root.join("binary.dat"), b"println\0\0\0binary");
    let utf16: Vec<u8> = [0xFF, 0xFE]
        .into_iter()
        .chain(
            "wide println text\n"
                .encode_utf16()
                .flat_map(|u| u.to_le_bytes()),
        )
        .collect();
    write(&root.join("wide.txt"), &utf16);
    let big = std::fs::File::create(root.join("big.bin")).unwrap();
    big.set_len(20_000_000).unwrap();
    write(&root.join("script.sh"), b"#!/bin/sh\necho hi\n");
    std::fs::set_permissions(
        root.join("script.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::os::unix::fs::symlink(root.join("Documents"), root.join("docs-link")).unwrap();
}

fn config(root: &Path, state: &Path) -> Config {
    let mut c = Config::default();
    c.index.roots = vec![root.to_string_lossy().into_owned()];
    c.storage.cache_dir = Some(state.join("cache"));
    c.storage.data_dir = Some(state.join("data"));
    c.resources.low_priority = false;
    c.query.boost_user_dirs = false;
    c.content_index.enabled = false;
    c.index.poll_interval_secs = 1;
    c
}

fn names(svc: &SearchService, q: &str) -> Vec<String> {
    names_with(svc, q, QueryOptions::default(), Scope::Everywhere)
}

fn names_with(svc: &SearchService, q: &str, o: QueryOptions, scope: Scope) -> Vec<String> {
    svc.query_blocking(Query::parse(q, o), scope)
        .into_iter()
        .map(|h| h.name)
        .collect()
}

fn sorted(mut v: Vec<String>) -> Vec<String> {
    v.sort();
    v
}

/// Polls `f` until it is true (filesystem events are asynchronous).
fn eventually(f: impl Fn() -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < WAIT {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

#[test]
fn crawl_filters_and_ranking() {
    let t = tempdir();
    let state = tempdir();
    build_tree(t.path());
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    let st = svc.status();
    assert!(st.indexed >= 15, "{st:?}");
    assert_eq!(st.roots, vec![t.path().to_path_buf()]);

    // Ranking: prefix beats word start; exact stem first.
    assert_eq!(
        names(&svc, "report"),
        vec!["report-draft.docx", "Annual Report 2024.pdf"]
    );
    assert_eq!(names(&svc, "main")[0], "main.rs");
    // Filters.
    assert_eq!(names(&svc, "kind:pdf"), vec!["Annual Report 2024.pdf"]);
    assert_eq!(
        sorted(names(&svc, "kind:image")),
        vec!["IMG_0001.JPG", "holiday.png"]
    );
    assert_eq!(sorted(names(&svc, "ext:rs")), vec!["config.rs", "main.rs"]);
    assert_eq!(
        sorted(names(&svc, "ext:docx,odt")),
        vec!["notes.odt", "report-draft.docx"]
    );
    assert_eq!(names(&svc, "size:>10mb"), vec!["big.bin"]);
    assert_eq!(names(&svc, "perm:x type:file"), vec!["script.sh"]);
    assert_eq!(names(&svc, "type:dir app"), vec!["app"]);
    assert_eq!(names(&svc, "type:symlink"), vec!["docs-link"]);
    assert_eq!(
        names(&svc, "modified:<2022-01-01"),
        vec!["Annual Report 2024.pdf"]
    );
    assert!(names(&svc, "modified:today").contains(&"main.rs".to_string()));
    assert!(!names(&svc, "modified:today").contains(&"Annual Report 2024.pdf".to_string()));
    assert_eq!(
        sorted(names(&svc, "in:Projects ext:rs")),
        vec!["config.rs", "main.rs"]
    );
    let docs = t.path().join("Documents");
    assert_eq!(
        sorted(names(&svc, &format!("in:\"{}\"", docs.display()))),
        vec!["Annual Report 2024.pdf", "notes.odt", "report-draft.docx"]
    );
    assert_eq!(
        sorted(names(&svc, "song | holiday")),
        vec!["holiday.png", "song.mp3"]
    );
    assert_eq!(names(&svc, "img -kind:image"), Vec::<String>::new());
    assert_eq!(
        names(&svc, "\"annual report\""),
        vec!["Annual Report 2024.pdf"]
    );
    assert_eq!(sorted(names(&svc, "*.rs")), vec!["config.rs", "main.rs"]);
    assert_eq!(names(&svc, r"/^img_\d+/"), vec!["IMG_0001.JPG"]);
    assert_eq!(names(&svc, "src/main"), vec!["main.rs"]);
    // Case and whole word.
    let cs = QueryOptions {
        case: CaseMode::Sensitive,
        ..Default::default()
    };
    assert_eq!(
        names_with(&svc, "img", cs.clone(), Scope::Everywhere),
        Vec::<String>::new()
    );
    assert_eq!(
        names_with(&svc, "IMG", cs, Scope::Everywhere),
        vec!["IMG_0001.JPG"]
    );
    let ww = QueryOptions {
        whole_word: true,
        ..Default::default()
    };
    assert_eq!(
        names_with(&svc, "draft", ww.clone(), Scope::Everywhere),
        vec!["report-draft.docx"]
    );
    assert_eq!(
        names_with(&svc, "raft", ww, Scope::Everywhere),
        Vec::<String>::new()
    );
    // Fuzzy mode with highlight positions.
    let fz = QueryOptions {
        mode: MatchMode::Fuzzy,
        ..Default::default()
    };
    let hits = svc.query_blocking(Query::parse("mnrs", fz), Scope::Everywhere);
    assert_eq!(hits[0].name, "main.rs");
    assert_eq!(hits[0].name_ranges, vec![0..1, 3..4, 5..7]);
    let hits = svc.query_blocking(
        Query::parse("report", QueryOptions::default()),
        Scope::Everywhere,
    );
    assert_eq!(hits[1].name_ranges, vec![7..13]);
    // Exclusions: VCS/dependency/build folders are not indexed; hidden items are filtered.
    assert!(names(&svc, "index.js").is_empty());
    assert!(names(&svc, "debug").is_empty());
    assert!(names(&svc, "secret").is_empty());
    assert_eq!(names(&svc, "secret hidden:yes"), vec!["secret.txt"]);
    // Sorting.
    let by_size = QueryOptions {
        sort: SortOrder::Size,
        ..Default::default()
    };
    assert_eq!(
        names_with(&svc, "type:file", by_size, Scope::Everywhere)[0],
        "big.bin"
    );
    let by_name = QueryOptions {
        sort: SortOrder::Name,
        limit: 2,
        ..Default::default()
    };
    assert_eq!(
        names_with(&svc, "ext:rs,toml", by_name, Scope::Everywhere),
        vec!["Cargo.toml", "config.rs"]
    );
    // Folder scope.
    let scoped = names_with(
        &svc,
        "type:file",
        QueryOptions::default(),
        Scope::folder(t.path().join("Pictures")),
    );
    assert_eq!(sorted(scoped), vec!["IMG_0001.JPG", "holiday.png"]);
    // Warnings for bad filters.
    let mut warn = Vec::new();
    let (tx, rx) = std::sync::mpsc::channel();
    svc.query(
        Query::parse("size:huge main", QueryOptions::default()),
        Scope::Everywhere,
        move |b| {
            let _ = tx.send(b);
        },
    )
    .wait();
    for b in rx.try_iter() {
        warn.extend(b.warnings);
    }
    assert_eq!(warn.len(), 1);
}

#[test]
fn incremental_updates() {
    let t = tempdir();
    let state = tempdir();
    write(&t.path().join("a/b/existing.txt"), b"x");
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    assert_eq!(svc.status().watch_mode, WatchMode::Inotify);
    // Create.
    write(&t.path().join("a/b/fresh-file.txt"), b"new");
    assert!(eventually(
        || names(&svc, "fresh-file") == vec!["fresh-file.txt"]
    ));
    // Rename.
    std::fs::rename(
        t.path().join("a/b/fresh-file.txt"),
        t.path().join("a/b/renamed-file.txt"),
    )
    .unwrap();
    assert!(eventually(|| names(&svc, "fresh-file").is_empty()
        && names(&svc, "renamed-file") == vec!["renamed-file.txt"]));
    // Modify (size).
    std::fs::write(t.path().join("a/b/renamed-file.txt"), vec![b'x'; 5000]).unwrap();
    assert!(eventually(
        || names(&svc, "renamed-file size:>4kb") == vec!["renamed-file.txt"]
    ));
    // Delete.
    std::fs::remove_file(t.path().join("a/b/renamed-file.txt")).unwrap();
    assert!(eventually(|| names(&svc, "renamed-file").is_empty()));
    // New nested folders.
    write(&t.path().join("a/new1/new2/deep-file.md"), b"deep");
    assert!(eventually(|| names(&svc, "deep-file").len() == 1));
    // Renaming a folder moves its contents.
    std::fs::rename(t.path().join("a/new1"), t.path().join("a/moved")).unwrap();
    assert!(eventually(|| {
        let h = svc.query_blocking(
            Query::parse("deep-file", QueryOptions::default()),
            Scope::Everywhere,
        );
        h.len() == 1 && h[0].path == t.path().join("a/moved/new2/deep-file.md")
    }));
    // Changes inside the renamed folder are still seen.
    write(&t.path().join("a/moved/new2/after-move.md"), b"x");
    assert!(eventually(|| names(&svc, "after-move").len() == 1));
    // Removing a folder removes its subtree.
    std::fs::remove_dir_all(t.path().join("a/moved")).unwrap();
    assert!(eventually(
        || names(&svc, "deep-file").is_empty() && names(&svc, "after-move").is_empty()
    ));
}

#[test]
fn polling_fallback_when_watches_exhausted() {
    let t = tempdir();
    let state = tempdir();
    for i in 0..5 {
        write(&t.path().join(format!("d{i}/sub/file{i}.txt")), b"x");
    }
    let mut c = config(t.path(), state.path());
    c.index.max_watches = 2;
    let svc = SearchService::start(c, || {});
    assert!(svc.wait_idle(WAIT));
    assert!(eventually(|| svc.status().watch_mode == WatchMode::Mixed));
    assert_eq!(svc.status().watched_folders, 2);
    write(&t.path().join("d4/sub/polled-file.txt"), b"x");
    assert!(eventually(|| names(&svc, "polled-file").len() == 1));
}

#[test]
fn snapshot_restart_and_reconcile() {
    let t = tempdir();
    let state = tempdir();
    build_tree(t.path());
    {
        let svc = SearchService::start(config(t.path(), state.path()), || {});
        assert!(svc.wait_idle(WAIT));
        svc.shutdown();
    }
    assert!(state.path().join("cache/index").exists());
    // Changes while the app is not running.
    write(
        &t.path().join("Projects/app/src/offline.rs"),
        b"// added offline",
    );
    std::fs::remove_file(t.path().join("Music/song.mp3")).unwrap();
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    assert!(svc.status().last_saved.is_some());
    assert_eq!(names(&svc, "main"), vec!["main.rs"]);
    assert_eq!(names(&svc, "offline"), vec!["offline.rs"]);
    assert!(names(&svc, "song").is_empty());
    // A changed configuration invalidates the snapshot.
    drop(svc);
    let mut c = config(t.path(), state.path());
    c.exclude.patterns = vec!["*.rs".into()];
    let svc = SearchService::start(c, || {});
    assert!(svc.wait_idle(WAIT));
    assert!(names(&svc, "main").is_empty());
}

#[test]
fn live_search_outside_index() {
    let indexed = tempdir();
    let other = tempdir();
    let state = tempdir();
    write(&indexed.path().join("x.txt"), b"x");
    write(&other.path().join("deep/er/outside-hit.log"), b"x");
    write(&other.path().join("outside-miss.txt"), b"x");
    write(&other.path().join(".git/outside-hit-in-git"), b"x");
    let svc = SearchService::start(config(indexed.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    let (tx, rx) = std::sync::mpsc::channel();
    svc.query(
        Query::parse("outside-hit", QueryOptions::default()),
        Scope::folder(other.path()),
        move |b| {
            let _ = tx.send(b);
        },
    )
    .wait();
    let batches: Vec<_> = rx.try_iter().collect();
    assert!(batches.iter().all(|b| b.source == ResultSource::Live));
    let last = batches.last().unwrap();
    assert!(last.done);
    let final_hits: Vec<String> = batches
        .iter()
        .filter(|b| !b.provisional)
        .flat_map(|b| b.hits.iter().map(|h| h.name.clone()))
        .collect();
    assert_eq!(final_hits, vec!["outside-hit.log"]);
}

#[test]
fn index_disabled_searches_live() {
    let t = tempdir();
    let state = tempdir();
    write(&t.path().join("p/q/target-name.txt"), b"x");
    let mut c = config(t.path(), state.path());
    c.index.enabled = false;
    let svc = SearchService::start(c, || {});
    let h = svc.query_blocking(
        Query::parse("target-name", QueryOptions::default()),
        Scope::Everywhere,
    );
    assert_eq!(h.len(), 1);
}

#[test]
fn grep_lines_context_documents() {
    let t = tempdir();
    let state = tempdir();
    build_tree(t.path());
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    let scope = Scope::folder(t.path());
    let (files, stats, err) = svc.grep_blocking(
        GrepQuery {
            context: Some(1),
            case: CaseMode::Sensitive,
            ..GrepQuery::literal("println")
        },
        scope.clone(),
    );
    assert!(err.is_none());
    let mut paths: Vec<String> = files
        .iter()
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    paths.sort();
    // Binary, excluded (target, node_modules) and hidden files are skipped; UTF-16 is decoded.
    assert_eq!(paths, vec!["config.rs", "main.rs", "wide.txt"]);
    let main = files.iter().find(|f| f.path.ends_with("main.rs")).unwrap();
    let m = &main.matches[0];
    assert_eq!(m.line_number, 3);
    assert_eq!(m.column, 5);
    assert_eq!(m.line, "println!(\"hello world\");");
    assert_eq!(m.ranges, vec![0..7]);
    assert_eq!(m.before.len(), 1);
    assert_eq!(m.before[0].line_number, 2);
    assert_eq!(m.before[0].text, "fn main() {");
    assert_eq!(m.after[0].text, "}");
    assert!(stats.files_searched >= 3);
    // Case-insensitive finds "Println" too; whole word excludes partial words.
    let (files, _, _) = svc.grep_blocking(GrepQuery::literal("println"), scope.clone());
    let cfg_file = files
        .iter()
        .find(|f| f.path.ends_with("config.rs"))
        .unwrap();
    assert_eq!(cfg_file.matches[0].ranges.len(), 2);
    let (files, _, _) = svc.grep_blocking(
        GrepQuery {
            whole_word: true,
            ..GrepQuery::literal("verb")
        },
        scope.clone(),
    );
    assert!(files.is_empty());
    // Regex.
    let (files, _, _) = svc.grep_blocking(GrepQuery::regex(r"pub \w+: bool"), scope.clone());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].matches[0].line, "pub verbose: bool,");
    // Fuzzy words.
    let (files, _, _) = svc.grep_blocking(
        GrepQuery {
            mode: GrepMode::Fuzzy,
            ..GrepQuery::literal("hello world")
        },
        scope.clone(),
    );
    assert_eq!(files.len(), 1);
    // Documents.
    let (files, _, _) = svc.grep_blocking(GrepQuery::literal("budget"), scope.clone());
    let mut docs: Vec<String> = files
        .iter()
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    docs.sort();
    assert_eq!(docs, vec!["notes.odt", "report-draft.docx"]);
    assert!(files.iter().all(|f| f.document));
    // Include globs and hidden.
    let (files, _, _) = svc.grep_blocking(
        GrepQuery {
            include: vec!["*.txt".into()],
            hidden: Some(true),
            ..GrepQuery::literal("println")
        },
        scope.clone(),
    );
    let mut n: Vec<String> = files
        .iter()
        .map(|f| f.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    n.sort();
    assert_eq!(n, vec!["secret.txt", "wide.txt"]);
    // Invalid regex is reported.
    let (_, _, err) = svc.grep_blocking(GrepQuery::regex("("), scope);
    assert!(err.is_some());
}

#[test]
fn content_index_answers_grep() {
    let t = tempdir();
    let state = tempdir();
    build_tree(t.path());
    for i in 0..50 {
        write(
            &t.path().join(format!("notes/n{i}.txt")),
            format!("note number {i}\nnothing to see\n").as_bytes(),
        );
    }
    write(
        &t.path().join("notes/special.txt"),
        b"line one\nthe zanzibar keyword\n",
    );
    let mut c = config(t.path(), state.path());
    c.content_index.enabled = true;
    let svc = SearchService::start(c, || {});
    assert!(svc.wait_idle(WAIT));
    assert!(svc.wait_content_ready(WAIT));
    let st = svc.status().content;
    assert!(st.files >= 50, "{st:?}");
    let (files, stats, _) = svc.grep_blocking(GrepQuery::literal("Zanzibar"), Scope::Everywhere);
    assert!(stats.used_content_index);
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].matches[0].line_number, 2);
    assert!(stats.files_searched < 5, "{stats:?}");
    let (files, stats, _) = svc.grep_blocking(GrepQuery::literal("budget"), Scope::Everywhere);
    assert!(stats.used_content_index);
    assert_eq!(files.len(), 2);
    // A file changed after indexing is still found (stale files are scanned directly).
    write(
        &t.path().join("notes/n3.txt"),
        b"now mentions zanzibar too\n",
    );
    assert!(eventually(|| svc
        .grep_blocking(GrepQuery::literal("zanzibar"), Scope::Everywhere)
        .0
        .len()
        == 2));
}

#[test]
fn frecency_and_palette() {
    let t = tempdir();
    let state = tempdir();
    write(&t.path().join("alpha_one.txt"), b"x");
    write(&t.path().join("alpha_two.txt"), b"x");
    write(&t.path().join("Reports/q1.txt"), b"x");
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    assert_eq!(names(&svc, "alpha")[0], "alpha_one.txt");
    svc.record_open(&t.path().join("alpha_two.txt"));
    svc.record_open(&t.path().join("alpha_two.txt"));
    assert!(eventually(|| names(&svc, "alpha")
        .first()
        .map(|s| s.as_str())
        == Some("alpha_two.txt")));
    assert!(state.path().join("data/open-history").exists());
    assert_eq!(svc.recent_opens(5), vec![t.path().join("alpha_two.txt")]);

    let actions = vec![
        PaletteItem::action("new-folder", "New Folder", &["mkdir"]),
        PaletteItem::action("go-reports", "Go to Recents", &[]),
    ];
    let hits = svc.palette("rep", &actions, 10);
    assert!(
        hits.iter()
            .any(|h| h.title == "Reports" && h.kind == PaletteKind::Folder)
    );
    let hits = svc.palette(">new", &actions, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, "new-folder");
    let hits = svc.palette("alpha", &actions, 10);
    assert_eq!(hits[0].kind, PaletteKind::Recent);
    assert_eq!(
        hits[0].path.as_deref(),
        Some(t.path().join("alpha_two.txt").as_path())
    );
}

#[test]
fn cancel_stops_delivery() {
    let t = tempdir();
    let state = tempdir();
    for i in 0..200 {
        write(&t.path().join(format!("f/{i}/file{i}.txt")), b"x");
    }
    let svc = SearchService::start(config(t.path(), state.path()), || {});
    assert!(svc.wait_idle(WAIT));
    let got = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let g = got.clone();
    let h = svc.query(
        Query::parse("file", QueryOptions::default()),
        Scope::Everywhere,
        move |_| {
            g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        },
    );
    let generation = h.generation();
    drop(h);
    std::thread::sleep(Duration::from_millis(200));
    assert!(generation > 0);
    assert!(got.load(std::sync::atomic::Ordering::SeqCst) <= 1);
}
