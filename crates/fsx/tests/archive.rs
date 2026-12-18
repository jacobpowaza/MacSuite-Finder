//! Archives as folders: listing, the tree model, extracting chosen entries (conflicts, undo,
//! cancel, passwords). Archives are generated in temporary directories.

use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use fsx::archive::{self, ArchiveEntryKind, ArchiveTree};
use fsx::*;
use parking_lot::Mutex;

struct H {
    engine: OpsEngine,
    reports: Receiver<JobReport>,
    conflicts: Arc<Mutex<VecDeque<Resolution>>>,
    seen_conflicts: Arc<Mutex<Vec<Conflict>>>,
    seen_errors: Arc<Mutex<Vec<FsError>>>,
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

fn harness(cancel_on_bytes: bool) -> H {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(tmp.path()).expect("canon");
    let (tx, rx) = unbounded();
    let conflicts: Arc<Mutex<VecDeque<Resolution>>> = Default::default();
    let seen_conflicts: Arc<Mutex<Vec<Conflict>>> = Default::default();
    let seen_errors: Arc<Mutex<Vec<FsError>>> = Default::default();
    let slot: Arc<Mutex<Option<OpsEngine>>> = Default::default();
    let (c, sc, se, sl) = (conflicts.clone(), seen_conflicts.clone(), seen_errors.clone(), slot.clone());
    let cbs = Callbacks::new()
        .on_finished(move |r| {
            let _ = tx.send(r);
        })
        .on_conflict(move |req| {
            sc.lock().push(req.conflict.clone());
            if let Some(r) = c.lock().pop_front() {
                req.reply(r, false);
            }
        })
        .on_error(move |req| {
            se.lock().push(req.error.clone());
            req.reply(ErrorChoice::Skip, false);
        })
        .on_progress(move |p| {
            if cancel_on_bytes
                && p.phase == Phase::Running
                && let Some(e) = sl.lock().as_ref()
            {
                e.cancel(p.job_id);
            }
        });
    let engine = OpsEngine::with_config(cbs, EngineConfig { trash: Trash::new(root.join("home/.local/share/Trash"), Volumes::Only(vec![])) });
    *slot.lock() = Some(engine.clone());
    H { engine, reports: rx, conflicts, seen_conflicts, seen_errors, _tmp: tmp, root }
}

impl H {
    fn run(&self, spec: JobSpec) -> JobReport {
        let id = self.engine.submit(spec);
        self.engine.wait(id);
        self.reports.recv_timeout(Duration::from_secs(60)).expect("report")
    }

    fn dir(&self, name: &str) -> PathBuf {
        let p = self.root.join(name);
        std::fs::create_dir_all(&p).expect("mkdir");
        p
    }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).expect("read")
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).expect("readdir").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

/// The test content: docs/readme.txt, docs/sub/deep.txt, top.txt, link → top.txt.
const FILES: &[(&str, &str)] = &[("docs/readme.txt", "read me"), ("docs/sub/deep.txt", "deep"), ("top.txt", "top")];

fn make_zip(p: &Path, password: Option<&str>) {
    let f = std::fs::File::create(p).expect("create");
    let mut z = zip::ZipWriter::new(f);
    let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
    z.add_directory("docs/", opts).expect("dir");
    for (n, c) in FILES {
        let o = match password {
            Some(pw) if n.starts_with("docs/") => opts.with_aes_encryption(zip::AesMode::Aes256, pw),
            _ => opts,
        };
        z.start_file(*n, o).expect("start");
        z.write_all(c.as_bytes()).expect("write");
    }
    z.add_symlink("link", "top.txt", opts).expect("symlink");
    z.finish().expect("finish");
}

fn make_tar(p: &Path, compress: &str) {
    let mut b = tar::Builder::new(Vec::new());
    for (n, c) in FILES {
        let mut h = tar::Header::new_gnu();
        h.set_size(c.len() as u64);
        h.set_mode(0o640);
        h.set_mtime(1_600_000_000);
        h.set_entry_type(tar::EntryType::Regular);
        b.append_data(&mut h, n, c.as_bytes()).expect("append");
    }
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Symlink);
    h.set_size(0);
    h.set_mode(0o777);
    b.append_link(&mut h, "link", "top.txt").expect("link");
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Link);
    h.set_size(0);
    h.set_mode(0o644);
    b.append_link(&mut h, "docs/hard.txt", "docs/readme.txt").expect("hard");
    let data = b.into_inner().expect("tar");
    let out = match compress {
        "gz" => {
            let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            e.write_all(&data).expect("gz");
            e.finish().expect("gz")
        }
        "zst" => zstd::encode_all(&data[..], 3).expect("zst"),
        _ => data,
    };
    std::fs::write(p, out).expect("write");
}

fn make_7z(p: &Path, password: Option<&str>) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod, Password, encoder_options::AesEncoderOptions};
    let mut w = ArchiveWriter::create(p).expect("7z");
    if let Some(pw) = password {
        w.set_content_methods(vec![AesEncoderOptions::new(Password::from(pw)).into(), EncoderMethod::LZMA2.into()]);
        w.set_encrypt_header(false);
    }
    w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory("docs"), None).expect("dir");
    for (n, c) in FILES {
        w.push_archive_entry(ArchiveEntry::new_file(n), Some(c.as_bytes())).expect("file");
    }
    let mut l = ArchiveEntry::new_file("link");
    l.has_windows_attributes = true;
    l.windows_attributes = 0x8000 | (0o120777 << 16);
    w.push_archive_entry(l, Some(&b"top.txt"[..])).expect("link");
    w.finish().expect("finish");
}

fn list_all(p: &Path, password: Option<&str>) -> Result<(Vec<archive::ArchiveEntry>, archive::ListSummary), FsError> {
    let mut v = Vec::new();
    let s = archive::list_sync(p, password, &AtomicBool::new(false), &mut |b| v.extend(b))?;
    Ok((v, s))
}

#[test]
fn detection() {
    let t = tempfile::tempdir().expect("tmp");
    let d = t.path();
    make_zip(&d.join("a.zip"), None);
    make_tar(&d.join("b.tar.gz"), "gz");
    make_7z(&d.join("c.7z"), None);
    std::fs::copy(d.join("a.zip"), d.join("report.docx")).expect("copy");
    std::fs::copy(d.join("a.zip"), d.join("noext")).expect("copy");
    std::fs::copy(d.join("b.tar.gz"), d.join("disguised.gz")).expect("copy");
    std::fs::write(d.join("plain.gz"), {
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(b"just text").expect("gz");
        e.finish().expect("gz")
    })
    .expect("write");
    assert!(is_browsable_archive(&d.join("a.zip")));
    assert!(is_browsable_archive(&d.join("b.tar.gz")));
    assert!(is_browsable_archive(&d.join("c.7z")));
    assert!(is_browsable_archive(&d.join("noext")));
    assert!(is_browsable_archive(&d.join("disguised.gz")));
    assert!(!is_browsable_archive(&d.join("plain.gz")));
    assert!(!is_browsable_archive(&d.join("report.docx")));
    assert!(is_browsable_mime("application/x-7z-compressed") && !is_browsable_mime("application/vnd.openxmlformats-officedocument.wordprocessingml.document"));
    let (a, inner) = archive::split_archive_path(&d.join("a.zip/docs/readme.txt")).expect("split");
    assert_eq!((a, inner), (d.join("a.zip"), PathBuf::from("docs/readme.txt")));
    assert!(archive::split_archive_path(&d.join("nothing/here")).is_none());
}

#[test]
fn listing_all_formats() {
    let t = tempfile::tempdir().expect("tmp");
    let d = t.path();
    make_zip(&d.join("a.zip"), None);
    make_tar(&d.join("b.tar.gz"), "gz");
    make_tar(&d.join("c.tar.zst"), "zst");
    make_tar(&d.join("e.tar"), "");
    make_7z(&d.join("f.7z"), None);
    for n in ["a.zip", "b.tar.gz", "c.tar.zst", "e.tar", "f.7z"] {
        let (entries, sum) = list_all(&d.join(n), None).unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(sum.entries, entries.len());
        assert_eq!(sum.rejected, 0);
        let tree = ArchiveTree::from_entries(entries);
        let top: Vec<String> = {
            let mut v: Vec<String> = tree.children(Path::new("")).expect("root").iter().map(|n| n.name().to_string_lossy().into_owned()).collect();
            v.sort();
            v
        };
        assert_eq!(top, ["docs", "link", "top.txt"], "{n}");
        let deep = tree.node(Path::new("docs/sub/deep.txt")).expect("deep");
        assert_eq!(deep.entry.size, 4);
        assert_eq!(deep.entry.kind, ArchiveEntryKind::File);
        assert_eq!(tree.node(Path::new("link")).expect("link").entry.kind, ArchiveEntryKind::Symlink, "{n}");
        // docs/sub exists only implicitly in the tar archives.
        assert!(tree.node(Path::new("docs/sub")).expect("sub").is_dir());
        if n.contains(".tar") {
            let hard = tree.node(Path::new("docs/hard.txt")).expect("hard");
            assert_eq!((hard.entry.kind, hard.entry.size), (ArchiveEntryKind::HardLink, 7));
            assert_eq!(hard.entry.mode, Some(0o644));
        }
    }
    // Asynchronous listing streams batches and finishes once.
    let (tx, rx) = unbounded();
    let h = archive::list(d.join("b.tar.gz"), move |e| {
        let _ = tx.send(e);
    });
    h.wait();
    let ev: Vec<ListEvent> = rx.try_iter().collect();
    assert!(matches!(ev.last(), Some(ListEvent::Finished(Ok(s))) if s.entries == 5));
    let n: usize = ev.iter().map(|e| if let ListEvent::Entries(v) = e { v.len() } else { 0 }).sum();
    assert_eq!(n, 5);
    // Damaged archives report BadArchive.
    std::fs::write(d.join("bad.zip"), b"PK\x03\x04 not really").expect("write");
    assert_eq!(list_all(&d.join("bad.zip"), None).expect_err("bad").code, ErrorCode::BadArchive);
    // A cancelled listing says so.
    let err = archive::list_sync(&d.join("b.tar.gz"), None, &AtomicBool::new(true), &mut |_| {}).expect_err("cancelled");
    assert_eq!(err.code, ErrorCode::Cancelled);
}

#[test]
fn extract_entries_with_conflicts_and_undo() {
    for name in ["a.zip", "b.tar.gz", "c.tar.zst", "d.7z"] {
        let h = harness(false);
        let src = h.dir("src");
        let a = src.join(name);
        match name {
            "a.zip" => make_zip(&a, None),
            "b.tar.gz" => make_tar(&a, "gz"),
            "c.tar.zst" => make_tar(&a, "zst"),
            _ => make_7z(&a, None),
        }
        let out = h.dir("out");
        // A folder and a file from different levels.
        let r = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["docs/sub".into(), "top.txt".into()], dest_dir: out.clone(), password: None });
        assert_eq!(r.status, JobStatus::Completed, "{name}: {:?} {:?}", r.skipped, h.seen_errors.lock());
        assert_eq!(r.results, vec![out.join("sub"), out.join("top.txt")], "{name}");
        assert_eq!(read(&out.join("sub/deep.txt")), "deep");
        assert_eq!(names(&out), ["sub", "top.txt"], "{name}: no temporary folder left");
        // Again: conflicts. Keep Both for the folder, Skip for the file.
        h.conflicts.lock().extend([Resolution::KeepBoth, Resolution::Skip]);
        let r2 = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["docs/sub".into(), "top.txt".into()], dest_dir: out.clone(), password: None });
        assert_eq!(r2.status, JobStatus::Completed);
        assert_eq!(h.seen_conflicts.lock().len(), 2);
        assert_eq!(names(&out), ["sub", "sub 2", "top.txt"]);
        // Replace the file after changing it.
        std::fs::write(out.join("top.txt"), "changed").expect("write");
        h.conflicts.lock().push_back(Resolution::Replace);
        let r3 = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["top.txt".into()], dest_dir: out.clone(), password: None });
        assert_eq!(r3.status, JobStatus::Completed);
        assert_eq!(read(&out.join("top.txt")), "top");
        // Everything (empty selection) into a fresh folder; the symlink stays a symlink.
        let all = h.dir("all");
        let r4 = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec![], dest_dir: all.clone(), password: None });
        assert_eq!(r4.status, JobStatus::Completed, "{name}: {:?}", h.seen_errors.lock());
        assert_eq!(names(&all), ["docs", "link", "top.txt"]);
        assert_eq!(std::fs::read_link(all.join("link")).expect("link"), PathBuf::from("top.txt"));
        // Undo trashes what was extracted (one step).
        let mut undo = UndoStack::default();
        undo.job_finished(&r);
        assert_eq!(undo.undo_title(), "Undo Extract of 2 Items");
        let req = undo.undo().expect("entry").expect("ok");
        let id = h.engine.submit_as(req.spec, req.origin);
        h.engine.wait(id);
        let ur = h.reports.recv_timeout(Duration::from_secs(10)).expect("undo");
        assert_eq!(ur.status, JobStatus::Completed);
        assert_eq!(names(&out), ["sub 2"]);
        // Items not in the archive are reported (and skipped).
        let r5 = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["nope.txt".into()], dest_dir: out.clone(), password: None });
        assert_eq!(r5.status, JobStatus::Completed);
        assert_eq!(r5.skipped.first().map(|e| e.code), Some(ErrorCode::NotFound));
    }
}

#[test]
fn extract_all_groups_items_and_undoes_only_the_new_folder() {
    for name in ["a.zip", "b.tar.gz", "c.tar.zst", "d.7z"] {
        let h = harness(false);
        let archive = h.dir("src").join(name);
        match name {
            "a.zip" => make_zip(&archive, None),
            "b.tar.gz" => make_tar(&archive, "gz"),
            "c.tar.zst" => make_tar(&archive, "zst"),
            _ => make_7z(&archive, None),
        }
        let out = h.dir("out");
        let stem = &name[..1];
        std::fs::create_dir(out.join(stem)).expect("existing folder");
        std::fs::write(out.join(stem).join("keep.txt"), "keep").expect("existing item");
        let grouped = out.join(format!("{stem} 2"));
        let report = h.run(JobSpec::ExtractAll { archive, dest_dir: out.clone(), password: None });
        assert_eq!(report.status, JobStatus::Completed, "{name}: {:?}", h.seen_errors.lock());
        assert_eq!(report.results.as_slice(), std::slice::from_ref(&grouped));
        assert_eq!(names(&grouped), ["docs", "link", "top.txt"]);
        assert_eq!(read(&grouped.join("docs/sub/deep.txt")), "deep");
        assert_eq!(read(&grouped.join("link")), "top");
        assert_eq!(read(&out.join(stem).join("keep.txt")), "keep");
        assert!(h.seen_conflicts.lock().is_empty());
        let mut undo = UndoStack::default();
        undo.job_finished(&report);
        let request = undo.undo().expect("entry").expect("undo");
        let id = h.engine.submit_as(request.spec, request.origin);
        h.engine.wait(id);
        assert_eq!(h.reports.recv_timeout(Duration::from_secs(10)).expect("undo").status, JobStatus::Completed);
        assert_eq!(names(&out), [stem]);
        assert_eq!(read(&out.join(stem).join("keep.txt")), "keep");
    }
}

#[test]
fn extract_all_keeps_single_item_layout() {
    let h = harness(false);
    let archive = h.dir("src").join("packed.zip");
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&archive).expect("create"));
    zip.start_file("only.txt", zip::write::SimpleFileOptions::default()).expect("start");
    zip.write_all(b"new").expect("write");
    zip.finish().expect("finish");
    let out = h.dir("out");
    std::fs::write(out.join("only.txt"), "existing").expect("write");
    let report = h.run(JobSpec::ExtractAll { archive, dest_dir: out.clone(), password: None });
    assert_eq!(report.status, JobStatus::Completed);
    assert_eq!(report.results, [out.join("only 2.txt")]);
    assert_eq!(names(&out), ["only 2.txt", "only.txt"]);
    assert_eq!(read(&out.join("only 2.txt")), "new");
    assert_eq!(read(&out.join("only.txt")), "existing");
}

#[test]
fn extract_all_password_retry_keeps_grouped_layout() {
    for name in ["protected.zip", "protected.7z"] {
        let h = harness(false);
        let archive = h.dir("src").join(name);
        if name.ends_with(".zip") {
            make_zip(&archive, Some("sesame"));
        } else {
            make_7z(&archive, Some("sesame"));
        }
        let out = h.dir("out");
        let spec = |pw: Option<&str>| JobSpec::ExtractAll { archive: archive.clone(), dest_dir: out.clone(), password: pw.map(String::from) };
        let report = h.run(spec(None));
        assert!(matches!(&report.status, JobStatus::Failed(e) if e.code == ErrorCode::PasswordRequired), "{name}: {:?}", report.status);
        assert!(names(&out).is_empty());
        let report = h.run(spec(Some("wrong")));
        assert!(matches!(&report.status, JobStatus::Failed(e) if e.code == ErrorCode::WrongPassword), "{name}: {:?}", report.status);
        assert!(names(&out).is_empty());
        let report = h.run(spec(Some("sesame")));
        assert_eq!(report.status, JobStatus::Completed, "{name}");
        assert_eq!(report.results, [out.join("protected")]);
        assert_eq!(names(&out), ["protected"]);
        assert_eq!(read(&out.join("protected/docs/readme.txt")), "read me");
    }
}

#[test]
fn hostile_entries_are_not_browsable_or_extracted() {
    let h = harness(false);
    let d = h.dir("d");
    let a = d.join("evil.zip");
    let f = std::fs::File::create(&a).expect("create");
    let mut z = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default();
    z.start_file("../escape.txt", o).expect("start");
    z.write_all(b"x").expect("w");
    z.start_file("ok.txt", o).expect("start");
    z.write_all(b"ok").expect("w");
    z.add_symlink("out", "../../etc", o).expect("link");
    z.finish().expect("finish");
    let (entries, sum) = list_all(&a, None).expect("list");
    assert_eq!(sum.rejected, 1);
    assert!(entries.iter().all(|e| !e.path.to_string_lossy().contains("..")));
    let out = h.dir("out");
    let r = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["out".into(), "ok.txt".into()], dest_dir: out.clone(), password: None });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(names(&out), ["ok.txt"]);
    assert!(h.seen_errors.lock().iter().any(|e| e.code == ErrorCode::UnsafeArchive));
    assert!(!h.root.join("escape.txt").exists());
}

#[test]
fn passwords() {
    for name in ["enc.zip", "enc.7z"] {
        let h = harness(false);
        let d = h.dir("d");
        let a = d.join(name);
        if name.ends_with(".zip") {
            make_zip(&a, Some("sesame"));
        } else {
            make_7z(&a, Some("sesame"));
        }
        let (entries, sum) = list_all(&a, None).expect("list");
        assert!(sum.encrypted >= 2, "{name}: {sum:?}");
        let tree = ArchiveTree::from_entries(entries);
        assert!(tree.any_encrypted(Path::new("docs")), "{name}");
        let out = h.dir("out");
        let spec = |pw: Option<&str>| JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["docs".into()], dest_dir: out.clone(), password: pw.map(String::from) };
        let r = h.run(spec(None));
        assert!(matches!(&r.status, JobStatus::Failed(e) if e.code == ErrorCode::PasswordRequired), "{name}: {:?}", r.status);
        let r = h.run(spec(Some("wrong")));
        assert!(matches!(&r.status, JobStatus::Failed(e) if e.code == ErrorCode::WrongPassword), "{name}: {:?}", r.status);
        assert!(names(&out).is_empty(), "{name}: nothing left behind");
        let r = h.run(spec(Some("sesame")));
        assert_eq!(r.status, JobStatus::Completed, "{name}");
        assert_eq!(read(&out.join("docs/readme.txt")), "read me");
        // Unencrypted entries of the same archive need no password (ZIP mixes them).
        if name.ends_with(".zip") {
            let r = h.run(JobSpec::ExtractEntries { archive: a.clone(), entries: vec!["top.txt".into()], dest_dir: out.clone(), password: None });
            assert_eq!(r.status, JobStatus::Completed);
        }
    }
    // 7z with encrypted headers can't be listed without the password.
    let t = tempfile::tempdir().expect("tmp");
    let a = t.path().join("hdr.7z");
    {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod, Password, encoder_options::AesEncoderOptions};
        let mut w = ArchiveWriter::create(&a).expect("7z");
        w.set_content_methods(vec![AesEncoderOptions::new(Password::from("pw")).into(), EncoderMethod::LZMA2.into()]);
        w.push_archive_entry(ArchiveEntry::new_file("secret.txt"), Some(&b"s"[..])).expect("file");
        w.finish().expect("finish");
    }
    assert_eq!(list_all(&a, None).expect_err("needs pw").code, ErrorCode::PasswordRequired);
    assert_eq!(list_all(&a, Some("nope")).expect_err("wrong").code, ErrorCode::WrongPassword);
    assert_eq!(list_all(&a, Some("pw")).expect("listed").0.len(), 1);
}

#[test]
fn cancel_leaves_nothing() {
    let h = harness(true);
    let d = h.dir("d");
    let a = d.join("big.zip");
    {
        let f = std::fs::File::create(&a).expect("create");
        let mut z = zip::ZipWriter::new(f);
        let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        z.start_file("big.bin", o).expect("start");
        let chunk = vec![7u8; 1 << 20];
        for _ in 0..16 {
            z.write_all(&chunk).expect("w");
        }
        z.finish().expect("finish");
    }
    let out = h.dir("out");
    let r = h.run(JobSpec::ExtractEntries { archive: a, entries: vec!["big.bin".into()], dest_dir: out.clone(), password: None });
    assert_eq!(r.status, JobStatus::Cancelled);
    assert!(names(&out).is_empty(), "{:?}", names(&out));
    assert!(r.undo.is_none());
    // Tar streams too (cancellation inside the decompressor must not spin).
    let t = d.join("big.tar.gz");
    {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(std::fs::File::create(&t).expect("create"), flate2::Compression::fast()));
        let data = vec![3u8; 8 << 20];
        let mut hd = tar::Header::new_gnu();
        hd.set_size(data.len() as u64);
        hd.set_mode(0o644);
        b.append_data(&mut hd, "big.bin", &data[..]).expect("append");
        b.into_inner().expect("tar").finish().expect("gz");
    }
    for spec in [
        JobSpec::ExtractEntries { archive: t.clone(), entries: vec![], dest_dir: out.clone(), password: None },
        JobSpec::Extract { archive: t.clone(), dest_dir: Some(out.clone()) },
        JobSpec::ExtractAll { archive: t.clone(), dest_dir: out.clone(), password: None },
    ] {
        let r = h.run(spec);
        assert_eq!(r.status, JobStatus::Cancelled);
        assert!(names(&out).is_empty(), "{:?}", names(&out));
    }
}

#[test]
fn expand_7z_whole_archive() {
    let h = harness(false);
    let d = h.dir("d");
    make_7z(&d.join("pack.7z"), None);
    let r = h.run(JobSpec::Extract { archive: d.join("pack.7z"), dest_dir: None });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", h.seen_errors.lock());
    assert_eq!(r.results, vec![d.join("pack")]);
    assert_eq!(read(&d.join("pack/docs/sub/deep.txt")), "deep");
}

// ---------------------------------------------------------------------------------------------
// Root "./" entries and synthesized folder times

/// Names as written by `tar -C dir .`: a root entry and `./`-prefixed items (no `docs/` entry).
const DOT_ITEMS: &[(&str, &str)] = &[("./docs/readme.txt", "read me"), ("./docs/sub/deep.txt", "deep"), ("./top.txt", "top")];

fn dot_tar_bytes() -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Directory);
    h.set_size(0);
    h.set_mode(0o755);
    h.set_mtime(1_500_000_000);
    h.set_path("./").expect("path");
    h.set_cksum();
    b.append(&h, std::io::empty()).expect("root");
    for (n, c) in DOT_ITEMS {
        let mut h = tar::Header::new_gnu();
        h.set_size(c.len() as u64);
        h.set_mode(0o644);
        h.set_mtime(1_600_000_000);
        h.set_entry_type(tar::EntryType::Regular);
        b.append_data(&mut h, n, c.as_bytes()).expect("append");
    }
    b.into_inner().expect("tar")
}

fn make_dot_7z(p: &Path) {
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
    let mut w = ArchiveWriter::create(p).expect("7z");
    w.push_archive_entry::<&[u8]>(ArchiveEntry::new_directory("./"), None).expect("root");
    for (n, c) in DOT_ITEMS {
        w.push_archive_entry(ArchiveEntry::new_file(n), Some(c.as_bytes())).expect("file");
    }
    w.finish().expect("finish");
}

fn make_dot_zip(p: &Path) {
    let mut z = zip::ZipWriter::new(std::fs::File::create(p).expect("create"));
    let o = zip::write::SimpleFileOptions::default();
    z.add_directory("./", o).expect("root");
    for (n, c) in DOT_ITEMS {
        z.start_file(*n, o).expect("start");
        z.write_all(c.as_bytes()).expect("w");
    }
    z.finish().expect("finish");
}

fn check_dot_listing(a: &Path) {
    let (entries, sum) = list_all(a, None).expect("list");
    assert_eq!(sum.rejected, 0, "{a:?}: {entries:?}");
    assert!(entries.iter().all(|e| !e.path.starts_with(".") && !e.path.as_os_str().is_empty()), "{a:?}: {entries:?}");
    let t = ArchiveTree::from_entries(entries);
    let mut top: Vec<_> = t.children(Path::new("")).expect("root").iter().map(|n| n.name().to_string_lossy().into_owned()).collect();
    top.sort();
    assert_eq!(top, ["docs", "top.txt"], "{a:?}");
    assert!(t.node(Path::new("docs/sub/deep.txt")).is_some(), "{a:?}");
    // Synthesized (or explicit) folders never show 1970.
    assert!(t.node(Path::new("docs")).expect("docs").to_entry(a).modified > 0, "{a:?}");
}

fn extract_dot_and_check(h: &H, a: &Path) {
    let out = h.dir(&format!("out-{}", a.file_name().unwrap().to_string_lossy()));
    let r = h.run(JobSpec::ExtractEntries { archive: a.to_path_buf(), entries: vec!["docs".into(), "top.txt".into()], dest_dir: out.clone(), password: None });
    assert_eq!(r.status, JobStatus::Completed, "{a:?}: {:?}", h.seen_errors.lock());
    assert_eq!(read(&out.join("docs/sub/deep.txt")), "deep");
    assert_eq!(read(&out.join("top.txt")), "top");
    let out = h.dir(&format!("all-{}", a.file_name().unwrap().to_string_lossy()));
    let r = h.run(JobSpec::Extract { archive: a.to_path_buf(), dest_dir: Some(out.clone()) });
    assert_eq!(r.status, JobStatus::Completed, "{a:?}: {:?}", h.seen_errors.lock());
    let found = walk(&out);
    assert!(found.iter().any(|f| f.ends_with("docs/sub/deep.txt")), "{a:?}: {found:?}");
}

fn walk(d: &Path) -> Vec<String> {
    let mut v = Vec::new();
    let mut stack = vec![d.to_path_buf()];
    while let Some(p) = stack.pop() {
        for e in std::fs::read_dir(&p).expect("readdir").flatten() {
            let q = e.path();
            if q.is_dir() { stack.push(q) } else { v.push(q.to_string_lossy().into_owned()) }
        }
    }
    v.sort();
    v
}

#[test]
fn root_dot_entries_are_not_rejected() {
    let h = harness(false);
    let d = h.dir("dot");
    let tar = dot_tar_bytes();
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    e.write_all(&tar).expect("gz");
    std::fs::write(d.join("a.tar.gz"), e.finish().expect("gz")).expect("write");
    std::fs::write(d.join("b.tar.zst"), zstd::encode_all(&tar[..], 3).expect("zst")).expect("write");
    std::fs::write(d.join("c.tar"), &tar).expect("write");
    make_dot_7z(&d.join("d.7z"));
    make_dot_zip(&d.join("e.zip"));
    for n in ["a.tar.gz", "b.tar.zst", "c.tar", "d.7z", "e.zip"] {
        check_dot_listing(&d.join(n));
        extract_dot_and_check(&h, &d.join(n));
    }
}

fn have(cmd: &str) -> bool {
    std::process::Command::new(cmd).arg("--version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

fn dot_source(h: &H, name: &str) -> PathBuf {
    let src = h.dir(name);
    for (n, c) in FILES {
        let p = src.join(n);
        std::fs::create_dir_all(p.parent().unwrap()).expect("mkdir");
        std::fs::write(p, c).expect("write");
    }
    src
}

#[test]
fn real_tools_root_dot_archives() {
    let h = harness(false);
    let d = h.dir("cli");
    let src = dot_source(&h, "src");
    let run = |cmd: &str, args: &[&str]| {
        let o = std::process::Command::new(cmd).args(args).output().expect("spawn");
        o.status.success()
    };
    let mut tested = 0;
    if have("tar") {
        let a = d.join("gnu.tar.gz");
        if run("tar", &["czf", a.to_str().unwrap(), "-C", src.to_str().unwrap(), "."]) {
            check_cli(&h, &a);
            tested += 1;
        }
        let z = d.join("gnu.tar.zst");
        if run("tar", &["--zstd", "-cf", z.to_str().unwrap(), "-C", src.to_str().unwrap(), "."]) {
            check_cli(&h, &z);
            tested += 1;
        }
    }
    if have("bsdtar") {
        let a = d.join("bsd.tar.gz");
        if run("bsdtar", &["czf", a.to_str().unwrap(), "-C", src.to_str().unwrap(), "."]) {
            check_cli(&h, &a);
            tested += 1;
        }
        let z = d.join("bsd.7z");
        if run("bsdtar", &["--format", "7zip", "-cf", z.to_str().unwrap(), "-C", src.to_str().unwrap(), "."]) {
            check_cli(&h, &z);
            tested += 1;
        }
    }
    eprintln!("real_tools_root_dot_archives: {tested} CLI archives checked");
}

fn check_cli(h: &H, a: &Path) {
    let (entries, sum) = list_all(a, None).expect("list");
    assert_eq!(sum.rejected, 0, "{a:?}: {entries:?}");
    let t = ArchiveTree::from_entries(entries);
    let mut top: Vec<_> = t.children(Path::new("")).expect("root").iter().map(|n| n.name().to_string_lossy().into_owned()).collect();
    top.sort();
    assert_eq!(top, ["docs", "top.txt"], "{a:?}");
    let docs = t.node(Path::new("docs")).expect("docs");
    assert!(docs.entry.modified.is_some_and(|m| m > 1_000_000_000), "{a:?}: {:?}", docs.entry.modified);
    extract_dot_and_check(h, a);
}

#[test]
fn escapes_after_dot_are_still_rejected() {
    let h = harness(false);
    let d = h.dir("esc");
    let mut b = tar::Builder::new(Vec::new());
    for (n, c) in [("./", ""), ("./a/../../escape", "x"), ("./ok.txt", "ok"), ("/abs", "x")] {
        let mut hd = tar::Header::new_gnu();
        hd.set_size(c.len() as u64);
        hd.set_mode(0o644);
        hd.set_entry_type(if n == "./" { tar::EntryType::Directory } else { tar::EntryType::Regular });
        // Write the name bytes directly: Builder::append_data would refuse the hostile ones.
        let raw = hd.as_old_mut();
        raw.name[..n.len()].copy_from_slice(n.as_bytes());
        hd.set_cksum();
        b.append(&hd, c.as_bytes()).expect("append");
    }
    let tarb = b.into_inner().expect("tar");
    std::fs::write(d.join("e.tar"), tarb).expect("write");
    let (entries, sum) = list_all(&d.join("e.tar"), None).expect("list");
    assert_eq!(sum.rejected, 2, "{entries:?}");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].path, Path::new("ok.txt"));
    // zip: same, with a root entry.
    let mut z = zip::ZipWriter::new(std::fs::File::create(d.join("e.zip")).expect("create"));
    let o = zip::write::SimpleFileOptions::default();
    z.add_directory("./", o).expect("root");
    z.start_file("./a/../../escape", o).expect("s");
    z.start_file("./ok.txt", o).expect("s");
    z.finish().expect("finish");
    let (entries, sum) = list_all(&d.join("e.zip"), None).expect("list");
    assert_eq!((sum.rejected, entries.len()), (1, 1), "{entries:?}");
}

#[test]
fn synthesized_folders_get_descendant_mtime() {
    let h = harness(false);
    let d = h.dir("mt");
    let a = d.join("m.tar");
    std::fs::write(&a, dot_tar_bytes()).expect("write");
    let (entries, _) = list_all(&a, None).expect("list");
    let t = ArchiveTree::from_entries(entries);
    for p in ["docs", "docs/sub"] {
        let n = t.node(Path::new(p)).expect("dir");
        assert!(n.synthesized);
        assert_eq!(n.entry.modified, Some(1_600_000_000), "{p}");
        assert_eq!(n.to_entry(&a).modified, 1_600_000_000 * 1_000_000_000, "{p}");
    }
}
