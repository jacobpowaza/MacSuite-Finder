//! Timings for the power features: rename preview, archive listing, disk usage scan, folder
//! sizes. Read-only outside its own temporary folder.
//!
//! cargo run --release -p fsx --example power_bench [-- <folder to scan, default /usr>]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use fsx::*;

fn main() {
    let scan_root = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/usr"));
    let tmp = tempfile::tempdir().expect("tmp");

    // Rename preview: 10,000 items.
    let dir = PathBuf::from("/virtual");
    let items: Vec<RenameItem> = (0..10_000).map(|i| RenameItem { path: dir.join(format!("IMG_{i:05} holiday.jpeg")), is_dir: false, modified: i }).collect();
    let batch = RenameBatch::new(items);
    for (label, rule, order) in [
        ("regex", RenameRule::Regex { find: r"IMG_(\d+)".into(), replace: "Photo $1".into(), ignore_case: true, include_extension: false }, SequenceOrder::Given),
        ("format, sort by name", RenameRule::Format { format: NameFormat::NameAndNumber { digits: 5 }, custom: "Trip ".into(), position: AddPosition::AfterName, start: 1 }, SequenceOrder::Name),
        ("replace", RenameRule::Replace { find: "holiday".into(), replace: "vacation".into(), case_sensitive: false }, SequenceOrder::Given),
    ] {
        let spec = RenameSpec { rule, order, now: 0 };
        let t = Instant::now();
        let n = 20;
        for _ in 0..n {
            std::hint::black_box(rename::preview(&batch, &spec));
        }
        println!("rename preview, 10,000 items, {label}: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0 / n as f64);
    }

    // Archive listing: 20,000 entries.
    let zip_path = tmp.path().join("many.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&zip_path).expect("zip"));
        let o = zip::write::SimpleFileOptions::default();
        for i in 0..20_000 {
            z.start_file(format!("dir{}/file{i}.txt", i % 100), o).expect("start");
            z.write_all(b"hello").expect("w");
        }
        z.finish().expect("finish");
    }
    let tgz_path = tmp.path().join("many.tar.gz");
    {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&tgz_path).expect("tgz"), flate2::Compression::fast()));
        for i in 0..20_000 {
            let mut h = tar::Header::new_gnu();
            h.set_size(5);
            h.set_mode(0o644);
            b.append_data(&mut h, format!("dir{}/file{i}.txt", i % 100), &b"hello"[..]).expect("append");
        }
        b.into_inner().expect("tar").finish().expect("gz");
    }
    for p in [&zip_path, &tgz_path] {
        let t = Instant::now();
        let mut tree = archive::ArchiveTree::new();
        let mut first: Option<f64> = None;
        let s = archive::list_sync(p, None, &AtomicBool::new(false), &mut |b| {
            first.get_or_insert(t.elapsed().as_secs_f64() * 1000.0);
            tree.extend(b);
        })
        .expect("list");
        println!(
            "archive listing + tree, {} entries, {}: {:.1} ms (first batch after {:.1} ms)",
            s.entries,
            p.file_name().unwrap_or_default().to_string_lossy(),
            t.elapsed().as_secs_f64() * 1000.0,
            first.unwrap_or(0.0)
        );
    }

    // Disk usage scan (twice: the second run has a warm cache).
    for run in ["first run", "second run (warm)"] {
        let (tx, rx) = crossbeam_channel::unbounded();
        let t = Instant::now();
        let mut h = scan_tree(scan_root.clone(), ScanOptions { idle_priority: false, ..ScanOptions::default() }, move |s| {
            let _ = tx.send(s);
        });
        h.wait();
        let snaps: Vec<UsageSnapshot> = rx.try_iter().collect();
        let last = snaps.last().expect("snapshot");
        println!(
            "scan_tree {} ({run}): {:.0} ms, {} folders, {} files, {:.1} GB allocated, {} snapshots, final snapshot {} nodes",
            scan_root.display(),
            t.elapsed().as_secs_f64() * 1000.0,
            last.folders,
            last.files,
            last.root.size as f64 / 1e9,
            snaps.len(),
            last.root.node_count()
        );
    }

    // Folder sizes of every subfolder of the scan root.
    let subs: Vec<PathBuf> = std::fs::read_dir(&scan_root).map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect()).unwrap_or_default();
    let n = subs.len();
    let (tx, rx) = crossbeam_channel::unbounded();
    let svc = FolderSizeService::new(move |r| {
        let _ = tx.send(r);
    });
    let t = Instant::now();
    svc.request(1, Path::new(&scan_root), subs.clone(), vec![]);
    for _ in 0..n {
        rx.recv().expect("result");
    }
    println!("folder sizes of {n} folders in {} (warm): {:.0} ms", scan_root.display(), t.elapsed().as_secs_f64() * 1000.0);
    let t = Instant::now();
    svc.request(2, Path::new(&scan_root), subs, vec![]);
    for _ in 0..n {
        rx.recv().expect("result");
    }
    println!("same again from the cache: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
}
