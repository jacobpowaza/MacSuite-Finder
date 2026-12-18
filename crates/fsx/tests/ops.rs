//! Integration tests for the operations engine. Everything happens in temporary directories,
//! with a private Trash inside them.

use std::collections::VecDeque;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use fsx::*;
use parking_lot::Mutex;

type Script<T> = Arc<Mutex<VecDeque<T>>>;

struct H {
    engine: OpsEngine,
    reports: Receiver<JobReport>,
    conflicts: Script<(Resolution, bool)>,
    errors: Script<(ErrorChoice, bool)>,
    seen_conflicts: Arc<Mutex<Vec<Conflict>>>,
    seen_errors: Arc<Mutex<Vec<FsError>>>,
    progress: Arc<Mutex<Vec<Progress>>>,
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

#[derive(Clone, Copy, PartialEq)]
enum OnBytes {
    Nothing,
    Cancel,
    Pause,
}

fn harness_with(on_bytes: OnBytes, home_trash: Option<PathBuf>) -> H {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = std::fs::canonicalize(tmp.path()).expect("canon");
    let (tx, rx) = unbounded();
    let conflicts: Script<(Resolution, bool)> = Default::default();
    let errors: Script<(ErrorChoice, bool)> = Default::default();
    let seen_conflicts: Arc<Mutex<Vec<Conflict>>> = Default::default();
    let seen_errors: Arc<Mutex<Vec<FsError>>> = Default::default();
    let progress: Arc<Mutex<Vec<Progress>>> = Default::default();
    let engine_slot: Arc<Mutex<Option<OpsEngine>>> = Default::default();
    let (c, sc) = (conflicts.clone(), seen_conflicts.clone());
    let (e, se) = (errors.clone(), seen_errors.clone());
    let (p, slot) = (progress.clone(), engine_slot.clone());
    let acted = Arc::new(Mutex::new(false));
    let cbs = Callbacks::new()
        .on_finished(move |r| {
            let _ = tx.send(r);
        })
        .on_conflict(move |req| {
            sc.lock().push(req.conflict.clone());
            // Unscripted conflicts are answered Stop (by dropping the request).
            if let Some((r, all)) = c.lock().pop_front() {
                req.reply(r, all);
            }
        })
        .on_error(move |req| {
            se.lock().push(req.error.clone());
            if let Some((ch, all)) = e.lock().pop_front() {
                req.reply(ch, all);
            }
        })
        .on_progress(move |pr| {
            if (pr.done_bytes > 0 || pr.done_items > 0) && pr.phase == Phase::Running {
                let mut a = acted.lock();
                if !*a {
                    if let Some(eng) = slot.lock().as_ref() {
                        match on_bytes {
                            OnBytes::Cancel => eng.cancel(pr.job_id),
                            OnBytes::Pause => eng.pause(pr.job_id),
                            OnBytes::Nothing => {}
                        }
                    }
                    *a = true;
                }
            }
            p.lock().push(pr);
        });
    let home = home_trash.unwrap_or_else(|| root.join("home/.local/share/Trash"));
    let engine = OpsEngine::with_config(cbs, EngineConfig { trash: Trash::new(home, Volumes::Only(vec![])) });
    if on_bytes != OnBytes::Nothing {
        *engine_slot.lock() = Some(engine.clone());
    }
    H { engine, reports: rx, conflicts, errors, seen_conflicts, seen_errors, progress, _tmp: tmp, root }
}

fn harness() -> H {
    harness_with(OnBytes::Nothing, None)
}

impl H {
    fn run(&self, spec: JobSpec) -> JobReport {
        let id = self.engine.submit(spec);
        self.engine.wait(id);
        self.reports.recv_timeout(Duration::from_secs(30)).expect("report")
    }

    fn run_as(&self, spec: JobSpec, origin: Origin) -> JobReport {
        let id = self.engine.submit_as(spec, origin);
        self.engine.wait(id);
        self.reports.recv_timeout(Duration::from_secs(30)).expect("report")
    }

    fn dir(&self, name: &str) -> PathBuf {
        let p = self.root.join(name);
        std::fs::create_dir_all(&p).expect("mkdir");
        p
    }

    fn conflict(&self, r: Resolution, all: bool) {
        self.conflicts.lock().push_back((r, all));
    }

    fn error(&self, c: ErrorChoice, all: bool) {
        self.errors.lock().push_back((c, all));
    }
}

fn write(p: &Path, s: &str) {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).expect("mkdir");
    }
    std::fs::write(p, s).expect("write");
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).expect("read")
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).expect("readdir").flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

fn no_partials(dir: &Path) {
    for e in std::fs::read_dir(dir).expect("readdir").flatten() {
        assert!(!names::is_partial_name(&e.file_name()), "partial left: {:?}", e.path());
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            no_partials(&e.path());
        }
    }
}

fn xattrs_supported(p: &Path) -> bool {
    xattr::set(p, "user.fsx-probe", b"1").is_ok() && xattr::remove(p, "user.fsx-probe").is_ok()
}

fn set_mtime(p: &Path, secs: i64) {
    let f = std::fs::File::options().write(true).open(p).expect("open");
    f.set_modified(std::time::UNIX_EPOCH + Duration::from_secs(secs as u64)).expect("mtime");
}

#[test]
fn copy_preserves_metadata_symlinks_and_sparse() {
    let h = harness();
    let src = h.dir("src/tree");
    write(&src.join("a.txt"), "alpha");
    write(&src.join("sub/b.txt"), "beta");
    std::fs::set_permissions(src.join("a.txt"), std::fs::Permissions::from_mode(0o640)).expect("chmod");
    set_mtime(&src.join("a.txt"), 1_500_000_000);
    std::os::unix::fs::symlink("a.txt", src.join("link")).expect("symlink");
    let sparse = src.join("sparse.bin");
    {
        let f = std::fs::File::create(&sparse).expect("create");
        f.set_len(64 << 20).expect("len");
        use std::os::unix::fs::FileExt;
        f.write_all_at(b"data", 32 << 20).expect("write");
    }
    let tagged = xattrs_supported(&src.join("a.txt"));
    if tagged {
        write_tags(&src.join("a.txt"), &["Red".into(), "Work".into()]).expect("tags");
        write_comment(&src.join("a.txt"), "note").expect("comment");
    }
    let dst = h.dir("dst");
    let r = h.run(JobSpec::Copy { sources: vec![src.clone()], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    assert_eq!(r.results, vec![dst.join("tree")]);
    let c = dst.join("tree");
    assert_eq!(read(&c.join("a.txt")), "alpha");
    assert_eq!(read(&c.join("sub/b.txt")), "beta");
    let m = std::fs::metadata(c.join("a.txt")).expect("meta");
    assert_eq!(m.mode() & 0o777, 0o640);
    assert_eq!(m.mtime(), 1_500_000_000);
    assert_eq!(std::fs::read_link(c.join("link")).expect("link"), PathBuf::from("a.txt"));
    let sm = std::fs::metadata(c.join("sparse.bin")).expect("sparse");
    assert_eq!(sm.len(), 64 << 20);
    assert!(sm.blocks() * 512 < 8 << 20, "sparse copy is not sparse: {} blocks", sm.blocks());
    let data = std::fs::read(c.join("sparse.bin")).expect("read");
    assert_eq!(&data[32 << 20..(32 << 20) + 4], b"data");
    if tagged {
        assert_eq!(read_tags(&c.join("a.txt")).expect("tags"), vec!["Red".to_string(), "Work".into()]);
        assert_eq!(read_comment(&c.join("a.txt")).expect("comment"), "note");
    }
    no_partials(&dst);
    // Progress was reported and reached the total.
    let p = h.progress.lock();
    let last = p.iter().rev().find(|p| p.phase == Phase::Done).expect("done progress");
    assert_eq!(last.done_bytes, last.total_bytes);
    assert_eq!(last.done_items, last.total_items);
    assert!(last.total_items >= 6);
    // Undo title.
    assert_eq!(r.undo.expect("undo").title, "Copy of “tree”");
}

#[test]
fn same_folder_copy_and_duplicate_naming() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("file.txt"), "x");
    std::fs::create_dir(d.join("folder")).expect("mkdir");
    let r = h.run(JobSpec::Copy { sources: vec![d.join("file.txt")], dest_dir: d.clone() });
    assert_eq!(r.results, vec![d.join("file copy.txt")]);
    let r = h.run(JobSpec::Copy { sources: vec![d.join("file.txt")], dest_dir: d.clone() });
    assert_eq!(r.results, vec![d.join("file copy 2.txt")]);
    let r = h.run(JobSpec::Duplicate { sources: vec![d.join("file.txt"), d.join("folder")] });
    assert_eq!(r.results, vec![d.join("file copy 3.txt"), d.join("folder copy")]);
    assert_eq!(r.undo.expect("undo").title, "Duplicate of 2 Items");
    assert!(h.seen_conflicts.lock().is_empty());
}

#[test]
fn conflicts_keep_both_replace_skip_stop() {
    let h = harness();
    let src = h.dir("src");
    let dst = h.dir("dst");
    write(&src.join("a.txt"), "new a");
    write(&src.join("b.txt"), "new b");
    write(&src.join("c.txt"), "new c");
    write(&dst.join("a.txt"), "old a");
    write(&dst.join("b.txt"), "old b");
    write(&dst.join("c.txt"), "old c");
    let sources = vec![src.join("a.txt"), src.join("b.txt"), src.join("c.txt")];

    // No answer → Stop; nothing is overwritten.
    let r = h.run(JobSpec::Copy { sources: sources.clone(), dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Stopped);
    assert_eq!(read(&dst.join("a.txt")), "old a");
    {
        let c = h.seen_conflicts.lock();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].dst, dst.join("a.txt"));
        assert!(!c[0].is_dir);
        assert_eq!(c[0].src_meta.size, 5);
    }

    h.conflict(Resolution::KeepBoth, false);
    h.conflict(Resolution::Replace, false);
    h.conflict(Resolution::Skip, false);
    let r = h.run(JobSpec::Copy { sources: sources.clone(), dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&dst.join("a.txt")), "old a");
    assert_eq!(read(&dst.join("a 2.txt")), "new a");
    assert_eq!(read(&dst.join("b.txt")), "new b");
    assert_eq!(read(&dst.join("c.txt")), "old c");
    assert_eq!(r.results, vec![dst.join("a 2.txt"), dst.join("b.txt")]);

    // Apply to all.
    h.conflict(Resolution::Replace, true);
    let r = h.run(JobSpec::Copy { sources: sources.clone(), dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&dst.join("a.txt")), "new a");
    assert_eq!(read(&dst.join("c.txt")), "new c");
    assert_eq!(h.seen_conflicts.lock().len(), 5);
    no_partials(&dst);

    // Explicit Stop.
    h.conflict(Resolution::Stop, false);
    let r = h.run(JobSpec::Move { sources: sources.clone(), dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Stopped);
    assert!(src.join("a.txt").exists());
}

#[test]
fn folder_replace_and_merge() {
    let h = harness();
    let src = h.dir("src");
    let dst = h.dir("dst");
    write(&src.join("F/one.txt"), "src one");
    write(&src.join("F/two.txt"), "src two");
    write(&dst.join("F/two.txt"), "dst two");
    write(&dst.join("F/three.txt"), "dst three");

    // Merge, answering Keep Both for the clashing file.
    h.conflict(Resolution::Merge, false);
    h.conflict(Resolution::KeepBoth, false);
    let r = h.run(JobSpec::Copy { sources: vec![src.join("F")], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(names(&dst.join("F")), ["one.txt", "three.txt", "two 2.txt", "two.txt"]);
    assert_eq!(read(&dst.join("F/two 2.txt")), "src two");
    assert!(h.seen_conflicts.lock()[0].is_dir);

    // Replace swaps the whole folder.
    h.conflict(Resolution::Replace, false);
    let r = h.run(JobSpec::Copy { sources: vec![src.join("F")], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(names(&dst.join("F")), ["one.txt", "two.txt"]);
    assert_eq!(read(&dst.join("F/two.txt")), "src two");
    no_partials(&dst);

    // Merge move: source folder disappears when everything moved.
    write(&src.join("G/x.txt"), "x");
    write(&dst.join("G/y.txt"), "y");
    h.conflict(Resolution::Merge, false);
    let r = h.run(JobSpec::Move { sources: vec![src.join("G")], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert!(!src.join("G").exists());
    assert_eq!(names(&dst.join("G")), ["x.txt", "y.txt"]);
    // Undo the merge move: x.txt goes back (its folder is recreated).
    let rec = r.undo.expect("undo");
    let mut stack = UndoStack::default();
    stack.push(rec);
    let req = stack.undo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&src.join("G/x.txt")), "x");
}

#[test]
fn move_into_itself_is_refused() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("A/B/f"), "f");
    h.error(ErrorChoice::Skip, false);
    let r = h.run(JobSpec::Move { sources: vec![d.join("A")], dest_dir: d.join("A/B") });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.skipped[0].code, ErrorCode::IntoItself);
    assert_eq!(r.skipped[0].message, "The operation can’t be completed because the folder “A” can’t be moved into itself.");
    assert!(d.join("A/B/f").exists());
    // Without an error handler answer the job stops.
    let r = h.run(JobSpec::Copy { sources: vec![d.join("A")], dest_dir: d.join("A") });
    assert_eq!(r.status, JobStatus::Stopped);
    // Moving into the folder it is already in does nothing.
    let r = h.run(JobSpec::Move { sources: vec![d.join("A")], dest_dir: d.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert!(r.undo.is_none());
}

/// 60 folders × 500 small files: enough work that the job is still running when the first
/// throttled progress report arrives.
fn many_files(dir: &Path) {
    let data = vec![b'z'; 4096];
    // (20 folders finished before the first 66 ms report on a fast SSD.)
    for i in 0..60 {
        let d = dir.join(format!("d{i}"));
        std::fs::create_dir_all(&d).expect("mkdir");
        for j in 0..500 {
            std::fs::write(d.join(format!("f{j}")), &data).expect("write");
        }
    }
}

#[test]
fn cancel_removes_partial_copy() {
    let h = harness_with(OnBytes::Cancel, None);
    let src = h.dir("src/big");
    many_files(&src);
    let dst = h.dir("dst");
    let r = h.run(JobSpec::Copy { sources: vec![src.clone()], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Cancelled);
    assert!(names(&dst).is_empty(), "left behind: {:?}", names(&dst));
    assert!(r.undo.is_none());
    assert!(h.progress.lock().iter().any(|p| p.phase == Phase::Cancelling));
}

#[test]
fn pause_and_resume() {
    let h = harness_with(OnBytes::Pause, None);
    let src = h.dir("src/many");
    many_files(&src);
    let dst = h.dir("dst");
    let id = h.engine.submit(JobSpec::Copy { sources: vec![src.clone()], dest_dir: dst.clone() });
    let mut paused = false;
    for _ in 0..200 {
        if h.engine.is_paused(id) && h.progress.lock().iter().any(|p| p.phase == Phase::Paused) {
            paused = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !paused {
        // A very fast machine may finish before the first throttled progress report.
        eprintln!("note: job finished before it could be paused");
        h.engine.wait(id);
        let r = h.reports.recv().expect("report");
        assert_eq!(r.status, JobStatus::Completed);
        return;
    }
    assert!(h.engine.active_jobs().iter().any(|(j, k)| *j == id && *k == JobKind::Copy));
    std::thread::sleep(Duration::from_millis(100));
    assert!(h.reports.try_recv().is_err(), "job finished while paused");
    h.engine.resume(id);
    h.engine.wait(id);
    let r = h.reports.recv().expect("report");
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(names(&dst.join("many")).len(), 60);
    assert_eq!(names(&dst.join("many/d7")).len(), 500);
    no_partials(&dst);
}

fn other_device_tempdir(than: &Path) -> Option<tempfile::TempDir> {
    let shm = Path::new("/dev/shm");
    let dev_shm = std::fs::metadata(shm).ok()?.dev();
    let dev = std::fs::metadata(than).ok()?.dev();
    if dev_shm == dev {
        return None;
    }
    tempfile::tempdir_in(shm).ok()
}

#[test]
fn cross_device_move() {
    let h = harness();
    let Some(other) = other_device_tempdir(&h.root) else {
        eprintln!("skipping: /dev/shm and the temp dir are on the same device");
        return;
    };
    let src = h.dir("src");
    write(&src.join("D/a.txt"), "a");
    write(&src.join("D/sub/b.txt"), "b");
    std::os::unix::fs::symlink("a.txt", src.join("D/l")).expect("symlink");
    set_mtime(&src.join("D/a.txt"), 1_400_000_000);
    write(&src.join("single.txt"), "single");
    let dst = std::fs::canonicalize(other.path()).expect("canon");
    let r = h.run(JobSpec::Move { sources: vec![src.join("D"), src.join("single.txt")], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    assert!(!src.join("D").exists() && !src.join("single.txt").exists());
    assert_eq!(read(&dst.join("D/sub/b.txt")), "b");
    assert_eq!(read(&dst.join("single.txt")), "single");
    assert_eq!(std::fs::metadata(dst.join("D/a.txt")).expect("meta").mtime(), 1_400_000_000);
    assert!(std::fs::symlink_metadata(dst.join("D/l")).expect("l").file_type().is_symlink());
    no_partials(&dst);
    let last = h.progress.lock().iter().rev().find(|p| p.phase == Phase::Done).cloned().expect("done");
    assert_eq!(last.done_bytes, last.total_bytes);
    assert!(last.total_bytes >= 8);
    // Undo moves it back across devices.
    let mut stack = UndoStack::default();
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo Move of 2 Items");
    let req = stack.undo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&src.join("D/a.txt")), "a");
    assert!(!dst.join("D").exists());
}

#[test]
fn trash_put_back_and_empty() {
    let h = harness();
    let d = h.dir("docs");
    write(&d.join("a.txt"), "A");
    write(&d.join("F/x"), "X");
    let r = h.run(JobSpec::Trash { items: vec![d.join("a.txt"), d.join("F")] });
    assert_eq!(r.status, JobStatus::Completed);
    let undo = r.undo.clone().expect("undo");
    assert_eq!(undo.title, "Move of 2 Items");
    let Change::Trashed { items } = &undo.change else { panic!("expected Trashed") };
    assert_eq!(items.len(), 2);
    let info = read(&items[0].info_path);
    assert!(info.starts_with("[Trash Info]\nPath="));
    assert!(info.contains(&format!("{}/docs/a.txt", h.root.display())));
    assert!(info.contains("DeletionDate="));
    let trash = h.engine.trash().clone();
    assert_eq!(trash.item_count(), 2);
    let listed = trash.list();
    assert!(listed.iter().any(|i| i.original_path.as_deref() == Some(d.join("F").as_path()) && i.is_dir));

    // Put back via undo.
    let mut stack = UndoStack::default();
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo Move of 2 Items");
    let req = stack.undo().expect("entry").expect("ok");
    assert!(matches!(req.spec, JobSpec::PutBack { .. }));
    let r2 = h.run_as(req.spec, req.origin);
    assert_eq!(r2.status, JobStatus::Completed);
    stack.job_finished(&r2);
    assert_eq!(read(&d.join("a.txt")), "A");
    assert_eq!(read(&d.join("F/x")), "X");
    assert!(trash.is_empty());
    assert_eq!(stack.redo_title(), "Redo Move of 2 Items");

    // Redo trashes again.
    let req = stack.redo().expect("entry").expect("ok");
    let r3 = h.run_as(req.spec, req.origin);
    assert_eq!(r3.status, JobStatus::Completed);
    stack.job_finished(&r3);
    assert!(!d.join("a.txt").exists());
    assert_eq!(stack.undo_title(), "Undo Move of 2 Items");

    // Put back into a recreated original: conflict → Keep Both. Parent folders are recreated.
    write(&d.join("a.txt"), "replacement");
    std::fs::remove_dir_all(&d).expect("rm");
    write(&d.join("a.txt"), "replacement");
    let item = trash.list().into_iter().find(|i| i.original_name() == "a.txt").expect("in trash");
    h.conflict(Resolution::KeepBoth, false);
    let r4 = h.run(JobSpec::PutBack { items: vec![item.files_path.clone()] });
    assert_eq!(r4.status, JobStatus::Completed);
    assert_eq!(r4.results, vec![d.join("a 2.txt")]);
    assert_eq!(read(&d.join("a 2.txt")), "A");
    assert!(!item.info_path.exists());

    // Empty the trash (holds F).
    assert_eq!(trash.item_count(), 1);
    let r5 = h.run(JobSpec::EmptyTrash);
    assert_eq!(r5.status, JobStatus::Completed);
    assert!(trash.is_empty());
    let home = trash.home_trash();
    assert!(names(&home.info()).is_empty());
    assert!(!home.path.join("directorysizes").exists());
    assert!(r5.undo.is_none());
}

#[test]
fn trash_unavailable_offers_delete() {
    // A home trash on another device and no volume trash: items here can't be trashed.
    let shm = tempfile::tempdir_in("/dev/shm").ok();
    let probe = tempfile::tempdir().expect("tempdir");
    let Some(shm) = shm.filter(|s| std::fs::metadata(s.path()).map(|m| m.dev()).ok() != std::fs::metadata(probe.path()).map(|m| m.dev()).ok()) else {
        eprintln!("skipping: no second device available");
        return;
    };
    let h = harness_with(OnBytes::Nothing, Some(shm.path().join("Trash")));
    let d = h.dir("d");
    write(&d.join("a.txt"), "a");
    write(&d.join("b.txt"), "b");
    h.error(ErrorChoice::DeleteImmediately, false);
    h.error(ErrorChoice::Skip, false);
    let r = h.run(JobSpec::Trash { items: vec![d.join("a.txt"), d.join("b.txt")] });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(h.seen_errors.lock()[0].code, ErrorCode::TrashUnavailable);
    assert!(!d.join("a.txt").exists());
    assert!(d.join("b.txt").exists());
    assert_eq!(r.skipped.len(), 1);
}

#[test]
fn delete_immediately() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("T/a/b/c.txt"), "c");
    std::fs::set_permissions(d.join("T/a/b"), std::fs::Permissions::from_mode(0o555)).expect("chmod");
    let r = h.run(JobSpec::DeleteImmediately { items: vec![d.join("T")] });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    assert!(!d.join("T").exists());
    assert!(r.undo.is_none());
}

#[test]
fn compress_and_extract_roundtrip() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("a.txt"), "alpha");
    write(&d.join("dir/b.txt"), "beta");
    std::os::unix::fs::symlink("b.txt", d.join("dir/l")).expect("symlink");
    std::fs::set_permissions(d.join("a.txt"), std::fs::Permissions::from_mode(0o751)).expect("chmod");

    let r = h.run(JobSpec::Compress { items: vec![d.join("a.txt")] });
    assert_eq!(r.results, vec![d.join("a.txt.zip")]);
    assert_eq!(r.undo.expect("undo").title, "Compress");
    let r = h.run(JobSpec::Compress { items: vec![d.join("a.txt"), d.join("dir")] });
    assert_eq!(r.results, vec![d.join("Archive.zip")]);
    let r = h.run(JobSpec::Compress { items: vec![d.join("a.txt"), d.join("dir")] });
    assert_eq!(r.results, vec![d.join("Archive 2.zip")]);
    no_partials(&d);

    let out = h.dir("out");
    let r = h.run(JobSpec::Extract { archive: d.join("Archive.zip"), dest_dir: Some(out.clone()) });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    assert_eq!(r.results, vec![out.join("Archive")]);
    assert_eq!(read(&out.join("Archive/a.txt")), "alpha");
    assert_eq!(read(&out.join("Archive/dir/b.txt")), "beta");
    assert_eq!(std::fs::read_link(out.join("Archive/dir/l")).expect("link"), PathBuf::from("b.txt"));
    assert_eq!(std::fs::metadata(out.join("Archive/a.txt")).expect("m").mode() & 0o777, 0o751);

    // One top-level item is placed directly, with Keep Both naming.
    write(&out.join("a.txt"), "existing");
    let r = h.run(JobSpec::Extract { archive: d.join("a.txt.zip"), dest_dir: Some(out.clone()) });
    assert_eq!(r.results, vec![out.join("a 2.txt")]);
    assert_eq!(read(&out.join("a 2.txt")), "alpha");
    no_partials(&out);
}

/// (name, type, data, link target)
type TarEntry<'a> = (&'a [u8], tar::EntryType, &'a [u8], Option<&'a [u8]>);

fn tar_bytes(entries: &[TarEntry<'_>]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    for (name, ty, data, link) in entries {
        let mut hd = tar::Header::new_gnu();
        {
            let raw = hd.as_mut_bytes();
            raw[..name.len()].copy_from_slice(name);
        }
        hd.set_entry_type(*ty);
        hd.set_mode(if *ty == tar::EntryType::Directory { 0o755 } else { 0o644 });
        hd.set_size(data.len() as u64);
        hd.set_mtime(1_600_000_000);
        if let Some(l) = link {
            hd.set_link_name_literal(l).expect("link");
        }
        hd.set_cksum();
        b.append(&hd, *data).expect("append");
    }
    b.into_inner().expect("tar")
}

#[test]
fn extract_tar_formats() {
    let h = harness();
    let d = h.dir("d");
    let tar = tar_bytes(&[
        (b"proj/", tar::EntryType::Directory, b"", None),
        (b"proj/readme.txt", tar::EntryType::Regular, b"hello", None),
        (b"proj/docs/guide.txt", tar::EntryType::Regular, b"guide", None),
        (b"proj/hard", tar::EntryType::Link, b"", Some(b"proj/readme.txt")),
        (b"proj/rl", tar::EntryType::Symlink, b"", Some(b"readme.txt")),
    ]);
    std::fs::write(d.join("p.tar"), &tar).expect("w");
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(&tar).expect("gz");
    std::fs::write(d.join("p.tar.gz"), gz.finish().expect("gz")).expect("w");
    let mut bz = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::default());
    bz.write_all(&tar).expect("bz");
    std::fs::write(d.join("p.tbz2"), bz.finish().expect("bz")).expect("w");
    let mut xz = liblzma::write::XzEncoder::new(Vec::new(), 6);
    xz.write_all(&tar).expect("xz");
    std::fs::write(d.join("p.tar.xz"), xz.finish().expect("xz")).expect("w");
    std::fs::write(d.join("p.tar.zst"), zstd::encode_all(&tar[..], 3).expect("zst")).expect("w");
    let mut g1 = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    g1.write_all(b"single file").expect("gz");
    std::fs::write(d.join("note.txt.gz"), g1.finish().expect("gz")).expect("w");
    std::fs::write(d.join("note2.txt.zst"), zstd::encode_all(&b"zst single"[..], 3).expect("zst")).expect("w");

    for (i, a) in ["p.tar", "p.tar.gz", "p.tbz2", "p.tar.xz", "p.tar.zst"].iter().enumerate() {
        let out = h.dir(&format!("out{i}"));
        let r = h.run(JobSpec::Extract { archive: d.join(a), dest_dir: Some(out.clone()) });
        assert_eq!(r.status, JobStatus::Completed, "{a}: {:?}", r.skipped);
        assert_eq!(r.results, vec![out.join("proj")], "{a}");
        assert_eq!(read(&out.join("proj/readme.txt")), "hello");
        assert_eq!(read(&out.join("proj/docs/guide.txt")), "guide");
        assert_eq!(read(&out.join("proj/hard")), "hello");
        assert_eq!(read(&out.join("proj/rl")), "hello");
        assert_eq!(std::fs::metadata(out.join("proj/readme.txt")).expect("m").mtime(), 1_600_000_000);
        no_partials(&out);
    }
    let r = h.run(JobSpec::Extract { archive: d.join("note.txt.gz"), dest_dir: None });
    assert_eq!(r.results, vec![d.join("note.txt")]);
    assert_eq!(read(&d.join("note.txt")), "single file");
    let r = h.run(JobSpec::Extract { archive: d.join("note2.txt.zst"), dest_dir: None });
    assert_eq!(read(&r.results[0]), "zst single");
    // Garbage fails cleanly.
    std::fs::write(d.join("bad.zip"), b"PK\x03\x04 not really").expect("w");
    let r = h.run(JobSpec::Extract { archive: d.join("bad.zip"), dest_dir: None });
    assert!(matches!(r.status, JobStatus::Failed(ref e) if e.code == ErrorCode::BadArchive), "{:?}", r.status);
    no_partials(&d);
}

#[test]
fn archive_traversal_attacks_are_blocked() {
    let h = harness();
    let d = h.dir("d");
    let out = h.dir("d/out");
    // tar: "..", absolute path, symlink escape, symlink-chain escape, write through symlink,
    // hard link escape.
    let tar = tar_bytes(&[
        (b"../evil.txt", tar::EntryType::Regular, b"evil", None),
        (b"/tmp/fsx-abs-evil.txt", tar::EntryType::Regular, b"evil", None),
        (b"pkg/ok.txt", tar::EntryType::Regular, b"ok", None),
        (b"pkg/up", tar::EntryType::Symlink, b"", Some(b"../../..")),
        (b"pkg/abs", tar::EntryType::Symlink, b"", Some(b"/etc")),
        (b"pkg/self", tar::EntryType::Symlink, b"", Some(b".")),
        (b"pkg/chain", tar::EntryType::Symlink, b"", Some(b"self/../..")),
        (b"pkg/good", tar::EntryType::Symlink, b"", Some(b"ok.txt")),
        (b"pkg/abs/passwd-pwn", tar::EntryType::Regular, b"evil", None),
        (b"pkg/hl", tar::EntryType::Link, b"", Some(b"../../outside.txt")),
        (b"pkg/sub/../../../evil2.txt", tar::EntryType::Regular, b"evil", None),
    ]);
    std::fs::write(d.join("attack.tar"), &tar).expect("w");
    write(&d.join("outside.txt"), "outside");
    h.error(ErrorChoice::Skip, true);
    let r = h.run(JobSpec::Extract { archive: d.join("attack.tar"), dest_dir: Some(out.clone()) });
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.status);
    assert!(r.skipped.iter().all(|e| e.code == ErrorCode::UnsafeArchive), "{:?}", r.skipped);
    assert!(r.skipped.len() >= 7, "{:?}", r.skipped);
    assert!(!d.join("evil.txt").exists() && !h.root.join("evil.txt").exists() && !d.join("evil2.txt").exists());
    assert!(!Path::new("/tmp/fsx-abs-evil.txt").exists());
    let pkg = out.join("pkg");
    assert_eq!(read(&pkg.join("ok.txt")), "ok");
    assert_eq!(read(&pkg.join("good")), "ok");
    for gone in ["up", "abs", "chain", "hl"] {
        let m = std::fs::symlink_metadata(pkg.join(gone));
        assert!(m.is_err() || !m.expect("m").file_type().is_symlink(), "{gone} survived");
    }
    // "pkg/abs/passwd-pwn" created a real folder, never wrote through /etc.
    assert!(pkg.join("abs").is_dir() && !std::fs::symlink_metadata(pkg.join("abs")).expect("m").file_type().is_symlink());
    assert_eq!(read(&d.join("outside.txt")), "outside");

    // zip: ".." and absolute names, and a symlink pointing out.
    let zpath = d.join("attack.zip");
    {
        let mut zw = zip::ZipWriter::new(std::fs::File::create(&zpath).expect("create"));
        let o = zip::write::SimpleFileOptions::default();
        zw.start_file("../zip-evil.txt", o).expect("f");
        zw.write_all(b"evil").expect("w");
        zw.start_file("/zip-abs.txt", o).expect("f");
        zw.write_all(b"evil").expect("w");
        zw.start_file("z/fine.txt", o).expect("f");
        zw.write_all(b"fine").expect("w");
        zw.add_symlink("z/out", "../../../../", o).expect("s");
        zw.finish().expect("finish");
    }
    let out2 = h.dir("d/out2");
    h.error(ErrorChoice::Skip, true);
    let r = h.run(JobSpec::Extract { archive: zpath, dest_dir: Some(out2.clone()) });
    assert_eq!(r.status, JobStatus::Completed);
    assert!(!d.join("zip-evil.txt").exists());
    assert_eq!(read(&out2.join("z/fine.txt")), "fine");
    assert!(std::fs::symlink_metadata(out2.join("z/out")).is_err());
    no_partials(&d);
}

#[test]
fn undo_copy_rename_and_checks() {
    let h = harness();
    let d = h.dir("d");
    let dst = h.dir("dst");
    for n in ["a", "b", "c"] {
        write(&d.join(n), n);
    }
    let mut stack = UndoStack::default();
    assert_eq!(stack.undo_title(), "Undo");
    let r = h.run(JobSpec::Copy { sources: vec![d.join("a"), d.join("b"), d.join("c")], dest_dir: dst.clone() });
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo Copy of 3 Items");

    let r = h.run(JobSpec::Rename { path: d.join("a"), new_name: "renamed".into() });
    assert_eq!(r.results, vec![d.join("renamed")]);
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo Rename");

    let req = stack.undo().expect("entry").expect("ok");
    assert_eq!(req.title, "Undo Rename");
    let r = h.run_as(req.spec, req.origin);
    stack.job_finished(&r);
    assert!(d.join("a").exists() && !d.join("renamed").exists());
    assert_eq!(stack.redo_title(), "Redo Rename");
    assert_eq!(stack.undo_title(), "Undo Copy of 3 Items");

    // Undo the copy: the copies go to the Trash.
    let req = stack.undo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    stack.job_finished(&r);
    assert!(names(&dst).is_empty());
    assert_eq!(h.engine.trash().item_count(), 3);
    assert_eq!(stack.redo_title(), "Redo Copy of 3 Items");
    // Redo puts them back.
    let req = stack.redo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    stack.job_finished(&r);
    assert_eq!(names(&dst), ["a", "b", "c"]);

    // A new user action clears redo.
    let r = h.run(JobSpec::Move { sources: vec![d.join("b")], dest_dir: dst.join("..").join("dst2") });
    assert!(matches!(r.status, JobStatus::Stopped | JobStatus::Completed));
    let r = h.run(JobSpec::NewFolder { parent: d.clone(), name: None });
    assert_eq!(r.results, vec![d.join("untitled folder")]);
    stack.job_finished(&r);
    assert!(!stack.can_redo());
    assert_eq!(stack.undo_title(), "Undo New Folder");
    // Target removed behind our back: undo refuses.
    std::fs::remove_dir(d.join("untitled folder")).expect("rm");
    let e = stack.undo().expect("entry").expect_err("must fail");
    assert_eq!(e.code, ErrorCode::CantUndo);
}

#[test]
fn folders_aliases_files_permissions_tags() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("one.txt"), "1");
    write(&d.join("two.txt"), "2");

    let r = h.run(JobSpec::NewFolder { parent: d.clone(), name: None });
    assert_eq!(r.results, vec![d.join("untitled folder")]);
    let r = h.run(JobSpec::NewFolder { parent: d.clone(), name: None });
    assert_eq!(r.results, vec![d.join("untitled folder 2")]);
    let r = h.run(JobSpec::NewFolder { parent: d.clone(), name: Some("a/b".into()) });
    assert!(matches!(r.status, JobStatus::Failed(ref e) if e.code == ErrorCode::InvalidName));

    let r = h.run(JobSpec::NewFolderWithSelection { items: vec![d.join("one.txt"), d.join("two.txt")], name: None });
    let folder = d.join("New Folder With Items");
    assert_eq!(r.results, vec![folder.clone()]);
    assert_eq!(names(&folder), ["one.txt", "two.txt"]);
    let mut stack = UndoStack::default();
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo New Folder with Selection");
    let req = stack.undo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    assert_eq!(r.status, JobStatus::Completed);
    assert!(d.join("one.txt").exists() && d.join("two.txt").exists() && !folder.exists());

    let r = h.run(JobSpec::MakeSymlink { items: vec![d.join("one.txt")], dest_dir: None });
    assert_eq!(r.results, vec![d.join("one.txt alias")]);
    assert_eq!(std::fs::read_link(d.join("one.txt alias")).expect("l"), d.join("one.txt"));
    let r = h.run(JobSpec::MakeSymlink { items: vec![d.join("one.txt")], dest_dir: None });
    assert_eq!(r.results, vec![d.join("one.txt alias 2")]);

    let r = h.run(JobSpec::CreateFile { dir: d.clone(), name: None, template: None });
    assert_eq!(r.results, vec![d.join("untitled")]);
    write(&h.root.join("Templates/Text File.txt"), "template body");
    let r = h.run(JobSpec::CreateFile { dir: d.clone(), name: None, template: Some(h.root.join("Templates/Text File.txt")) });
    assert_eq!(read(&r.results[0]), "template body");
    let r = h.run(JobSpec::CreateFile { dir: d.clone(), name: Some("untitled".into()), template: None });
    assert!(matches!(r.status, JobStatus::Failed(ref e) if e.code == ErrorCode::AlreadyExists));

    write(&d.join("P/x.sh"), "x");
    write(&d.join("P/y.txt"), "y");
    std::fs::set_permissions(d.join("P/x.sh"), std::fs::Permissions::from_mode(0o744)).expect("chmod");
    std::fs::set_permissions(d.join("P/y.txt"), std::fs::Permissions::from_mode(0o600)).expect("chmod");
    let r = h.run(JobSpec::SetPermissions { items: vec![(d.join("P"), ModeChange::Bits { set: 0o055, clear: 0o002 })], recursive: true });
    assert_eq!(r.status, JobStatus::Completed);
    let mode = |p: &str| std::fs::metadata(d.join(p)).expect("m").mode() & 0o777;
    assert_eq!(mode("P/x.sh"), 0o755);
    assert_eq!(mode("P/y.txt"), 0o644);
    stack.job_finished(&r);
    assert_eq!(stack.undo_title(), "Undo Change Permissions");
    let req = stack.undo().expect("entry").expect("ok");
    h.run_as(req.spec, req.origin);
    assert_eq!(mode("P/x.sh"), 0o744);
    assert_eq!(mode("P/y.txt"), 0o600);

    if xattrs_supported(&d.join("one.txt")) {
        let r = h.run(JobSpec::SetTags { items: vec![(d.join("one.txt"), vec!["Blue".into(), "project".into()])] });
        assert_eq!(read_tags(&d.join("one.txt")).expect("t"), vec!["Blue".to_string(), "project".into()]);
        stack.job_finished(&r);
        let req = stack.undo().expect("entry").expect("ok");
        h.run_as(req.spec, req.origin);
        assert!(read_tags(&d.join("one.txt")).expect("t").is_empty());
    }
}

#[test]
fn batch_rename_swaps_and_formats() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("x.txt"), "x");
    write(&d.join("y.txt"), "y");
    let items = vec![d.join("x.txt"), d.join("y.txt")];
    let r = h.run(JobSpec::BatchRename { items: items.clone(), rule: RenameRule::Format { format: NameFormat::NameAndIndex, custom: "Item".into(), position: AddPosition::AfterName, start: 1 } });
    assert_eq!(r.results, vec![d.join("Item1.txt"), d.join("Item2.txt")]);
    // Reversed order: Item2 → Item1 and Item1 → Item2 (swap through temporary names).
    let r = h.run(JobSpec::BatchRename {
        items: vec![d.join("Item2.txt"), d.join("Item1.txt")],
        rule: RenameRule::Format { format: NameFormat::NameAndIndex, custom: "Item".into(), position: AddPosition::AfterName, start: 1 },
    });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&d.join("Item1.txt")), "y");
    assert_eq!(read(&d.join("Item2.txt")), "x");
    no_partials(&d);
    let mut stack = UndoStack::default();
    stack.job_finished(&r);
    let req = stack.undo().expect("entry").expect("ok");
    let r = h.run_as(req.spec, req.origin);
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    // Undoing a swap swaps back (through temporary names, without conflicts).
    assert!(h.seen_conflicts.lock().is_empty());
    assert_eq!(read(&d.join("Item1.txt")), "x");
    assert_eq!(read(&d.join("Item2.txt")), "y");
    no_partials(&d);
}

#[test]
fn unreadable_file_reports_error_and_skip() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("skipping: running as root");
        return;
    }
    let h = harness();
    let d = h.dir("d");
    write(&d.join("S/ok.txt"), "ok");
    write(&d.join("S/secret.txt"), "secret");
    std::fs::set_permissions(d.join("S/secret.txt"), std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let dst = h.dir("dst");
    h.error(ErrorChoice::Retry, false);
    h.error(ErrorChoice::Skip, false);
    let r = h.run(JobSpec::Copy { sources: vec![d.join("S")], dest_dir: dst.clone() });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(h.seen_errors.lock().len(), 2);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.skipped[0].code, ErrorCode::PermissionDenied);
    assert_eq!(names(&dst.join("S")), ["ok.txt"]);
    no_partials(&dst);
    std::fs::set_permissions(d.join("S/secret.txt"), std::fs::Permissions::from_mode(0o600)).expect("chmod");
}

#[test]
fn folder_sizes_async() {
    let h = harness();
    let d = h.dir("d");
    write(&d.join("a"), "12345");
    write(&d.join("s/b"), "123");
    let (tx, rx) = unbounded();
    let handle = calculate_sizes(vec![d.clone()], move |r| {
        let _ = tx.send(r);
    });
    handle.wait();
    let last = rx.try_iter().last().expect("report");
    assert!(last.done);
    assert_eq!(last.totals.bytes, 8);
    assert_eq!(last.totals.items, 3);
}

#[test]
fn rename_items_cycles_order_and_problems() {
    let h = harness();
    let d = h.dir("d");
    for (n, c) in [("a", "A"), ("b", "B"), ("c", "C")] {
        write(&d.join(n), c);
    }
    write(&d.join("outsider"), "O");
    let items = vec![d.join("a"), d.join("b"), d.join("c")];
    // A three-item cycle: a → b, b → c, c → a.
    let spec = RenameSpec { rule: RenameRule::Regex { find: "^(a)$|^(b)$|^(c)$".into(), replace: "${1}${2}${3}x".into(), ignore_case: false, include_extension: true }, order: SequenceOrder::Given, now: 0 };
    let r = h.run(JobSpec::RenameItems { items: items.clone(), spec });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(names(&d), ["ax", "bx", "cx", "outsider"]);
    // Format names in the given order: n1, n2, n3.
    let numbered = |from: &[&str]| -> JobSpec {
        JobSpec::RenameItems {
            items: from.iter().map(|n| d.join(n)).collect(),
            spec: RenameSpec { rule: RenameRule::Format { format: NameFormat::NameAndNumber { digits: 0 }, custom: "n".into(), position: AddPosition::AfterName, start: 1 }, order: SequenceOrder::Given, now: 0 },
        }
    };
    // Then rename n2 → n1, n3 → n2, n1 → n3: a cycle among existing names.
    let r = h.run(numbered(&["ax", "bx", "cx"]));
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!(read(&d.join("n1")), "A");
    let r = h.run(numbered(&["n2", "n3", "n1"]));
    assert_eq!(r.status, JobStatus::Completed, "{:?}", r.skipped);
    assert_eq!((read(&d.join("n1")), read(&d.join("n2")), read(&d.join("n3"))), ("B".into(), "C".into(), "A".into()));
    assert_eq!(r.results, vec![d.join("n1"), d.join("n2"), d.join("n3")]);
    no_partials(&d);
    // One undo step reverses the whole rotation.
    let mut undo = UndoStack::default();
    undo.job_finished(&r);
    assert_eq!(undo.undo_title(), "Undo Rename");
    let req = undo.undo().expect("entry").expect("ok");
    let u = h.run_as(req.spec, req.origin);
    assert_eq!(u.status, JobStatus::Completed);
    assert_eq!((read(&d.join("n1")), read(&d.join("n2")), read(&d.join("n3"))), ("A".into(), "B".into(), "C".into()));
    assert!(h.seen_conflicts.lock().is_empty());
    // A name taken by an item outside the batch: the job refuses to start, nothing changes.
    let r = h.run(JobSpec::RenameItems {
        items: vec![d.join("n1")],
        spec: RenameSpec { rule: RenameRule::Replace { find: "n1".into(), replace: "outsider".into(), case_sensitive: true }, order: SequenceOrder::Given, now: 0 },
    });
    assert!(matches!(&r.status, JobStatus::Failed(e) if e.code == ErrorCode::AlreadyExists));
    assert_eq!(read(&d.join("outsider")), "O");
    assert_eq!(read(&d.join("n1")), "A");
    // Sort by date: the oldest gets the first number.
    set_mtime(&d.join("n1"), 3_000);
    set_mtime(&d.join("n2"), 1_000);
    set_mtime(&d.join("n3"), 2_000);
    let r = h.run(JobSpec::RenameItems {
        items: vec![d.join("n1"), d.join("n2"), d.join("n3")],
        spec: RenameSpec { rule: RenameRule::Format { format: NameFormat::NameAndNumber { digits: 2 }, custom: "p".into(), position: AddPosition::AfterName, start: 1 }, order: SequenceOrder::DateModified, now: 0 },
    });
    assert_eq!(r.status, JobStatus::Completed);
    assert_eq!((read(&d.join("p01")), read(&d.join("p02")), read(&d.join("p03"))), ("B".into(), "C".into(), "A".into()));
}

#[test]
fn rename_items_never_overwrites_a_late_arrival() {
    // The preview was fine, but an item with the target name appears before the job runs:
    // the job refuses (re-validated), and the outsider is untouched.
    let h = harness();
    let d = h.dir("d");
    write(&d.join("x"), "x");
    let rows = RenameBatch::load(&[d.join("x")]).expect("load").preview(&RenameSpec::new(RenameRule::Add { text: "1".into(), position: AddPosition::AfterName }));
    assert!(can_apply(&rows));
    write(&d.join("x1"), "late");
    let r = h.run(JobSpec::RenameItems { items: vec![d.join("x")], spec: RenameSpec::new(RenameRule::Add { text: "1".into(), position: AddPosition::AfterName }) });
    assert!(matches!(r.status, JobStatus::Failed(_)));
    assert_eq!(read(&d.join("x1")), "late");
    assert_eq!(read(&d.join("x")), "x");
}
