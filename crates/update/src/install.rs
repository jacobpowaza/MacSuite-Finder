//! Installing a verified update, and undoing it.
//!
//! Both transactions follow the same rules: nothing is changed before the new files are staged
//! and re-verified; every step is written to the [journal](crate::journal) first; the old version
//! stays reachable (`<name>.previous` for an AppImage, a backup of every installed file for an
//! `install.sh` install) until the new one is in place and checked; any failure restores the old
//! version; and a crash is repaired by [`recover`] on the next start. Settings, state and other
//! user data are never touched: only files the installer put there (or the AppImage itself) change.
//! No privilege is ever requested.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::b64;
use crate::channel::{Channel, TarballInstall};
use crate::download::{Phase, Progress, Verified};
use crate::error::{Error, ErrorKind, Result};
use crate::fsutil;
use crate::journal::{JState, Journal, Kind, Lock};
use crate::verify;
use crate::version::Version;

/// Failure injection for tests: consulted at named points inside a transaction.
pub trait Hooks {
    fn at(&self, point: &str) -> Hook;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hook {
    Continue,
    /// This step fails as if the operation had returned an error.
    Fail,
    /// The process "dies" here: return at once, with no cleanup (recovery must repair it).
    Crash,
}

pub struct NoHooks;
impl Hooks for NoHooks {
    fn at(&self, _: &str) -> Hook {
        Hook::Continue
    }
}

enum Abort {
    Fail(Error),
    Crash,
}

impl From<Error> for Abort {
    fn from(e: Error) -> Abort {
        Abort::Fail(e)
    }
}

type Step<T = ()> = std::result::Result<T, Abort>;

fn hook(h: &dyn Hooks, point: &str) -> Step {
    match h.at(point) {
        Hook::Continue => Ok(()),
        Hook::Fail => Err(Abort::Fail(Error::new(ErrorKind::Install, "The update couldn’t be installed.", format!("injected failure at {point}")))),
        Hook::Crash => Err(Abort::Crash),
    }
}

fn crashed() -> Error {
    Error::new(ErrorKind::Install, "The update was interrupted.", "simulated crash")
}

fn io_fail(what: &str, e: std::io::Error) -> Abort {
    Abort::Fail(Error::io(what, &e))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallReport {
    pub from: String,
    pub to: String,
    /// The executable to start for "Restart Finder".
    pub restart_exe: PathBuf,
    /// Whether "Revert to previous version" is available now.
    pub can_revert: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recovered {
    /// An interrupted install was undone: the previous version is in place.
    RolledBack { from: String, to: String },
    /// The new version was already in place and verified; bookkeeping was finished.
    Completed { from: String, to: String },
}

fn check_newer(from: &str, to: &str) -> Result<()> {
    match (Version::parse(from), Version::parse(to)) {
        (Some(f), Some(t)) if t > f => Ok(()),
        _ => Err(Error::new(ErrorKind::Downgrade, "This update is not newer than the version you have, so it was not installed.", format!("{from} -> {to}"))),
    }
}

pub fn previous_path(appimage: &Path) -> PathBuf {
    let mut n = appimage.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    n.push(".previous");
    appimage.with_file_name(n)
}

fn hidden_sibling(target: &Path, tag: &str, uniq: &str) -> PathBuf {
    let name = target.file_name().and_then(|n| n.to_str()).unwrap_or("Finder");
    target.with_file_name(format!(".{name}.{tag}-{uniq}"))
}

// ---------------------------------------------------------------------------------------------
// AppImage
// ---------------------------------------------------------------------------------------------

/// Replace `target` (the running AppImage) with the verified file, keeping the old one as
/// `<target>.previous`.
#[allow(clippy::too_many_arguments)]
pub fn install_appimage(data: &Path, hooks: &dyn Hooks, v: &Verified, target: &Path, from: &str, to: &str, progress: &mut dyn FnMut(Progress)) -> Result<InstallReport> {
    check_newer(from, to)?;
    let _lock = Lock::acquire(data)?;
    progress(Progress { phase: Phase::Installing, done: 0, total: v.size, bytes_per_sec: 0.0 });
    let dir = target.parent().ok_or_else(|| Error::new(ErrorKind::Install, "The update couldn’t be installed.", "AppImage path has no directory"))?;
    let uniq = fsutil::unique();
    let staged = hidden_sibling(target, "update", &uniq);
    let prev_tmp = hidden_sibling(target, "previous", &uniq);
    let mut j = Journal::begin(data, Kind::AppImage, from, to, target)?;
    j.digest = Some(b64::hex(&v.digest));
    j.staged = Some(staged.clone());
    j.prev_tmp = Some(prev_tmp.clone());
    j.save(data)?;
    let cancel = std::sync::atomic::AtomicBool::new(false);

    let run = |j: &mut Journal| -> Step {
        hook(hooks, "begin")?;
        let mode = std::fs::metadata(target).map(|m| std::os::unix::fs::MetadataExt::mode(&m) & 0o777).unwrap_or(0o755) | 0o755;
        fsutil::copy_new(&v.path, &staged, mode).map_err(|e| io_fail("The update can’t be saved next to Finder", e))?;
        let got = verify::sha256_file(&staged, &cancel)?;
        verify::check_digest(&v.name, &got, &v.digest)?;
        let mut magic = [0u8; 4];
        std::fs::File::open(&staged).and_then(|mut f| f.read_exact(&mut magic)).map_err(|e| io_fail("The update can’t be checked", e))?;
        if &magic != b"\x7fELF" {
            return Err(Abort::Fail(Error::new(ErrorKind::Install, "The downloaded file isn’t a program, so it was not installed.", "no ELF header")));
        }
        j.step(data, "staged")?;
        hook(hooks, "after_stage")?;
        if std::fs::hard_link(target, &prev_tmp).is_err() {
            fsutil::copy_new(target, &prev_tmp, mode).map_err(|e| io_fail("The current version can’t be kept for reverting", e))?;
        }
        j.step(data, "linked")?;
        hook(hooks, "after_link")?;
        // Intent first: from here on a missing staged file means the rename happened.
        j.step(data, "committing")?;
        hook(hooks, "before_commit")?;
        std::fs::rename(&staged, target).map_err(|e| io_fail("The update can’t replace Finder", e))?;
        fsutil::fsync_dir(dir);
        j.finish(data, JState::Committed)?;
        hook(hooks, "after_commit")?;
        let now = verify::sha256_file(target, &cancel)?;
        verify::check_digest(&v.name, &now, &v.digest)?;
        hook(hooks, "after_verify")?;
        Ok(())
    };
    match run(&mut j) {
        Err(Abort::Crash) => return Err(crashed()),
        Err(Abort::Fail(e)) => {
            if let Err(why) = rollback_appimage(&j, target) {
                return Err(Error::new(ErrorKind::Install, "The update failed and the previous version couldn’t be restored. Finder will try again the next time it starts.", format!("{}; restore: {why}", e.detail)));
            }
            j.finish(data, JState::RolledBack)?;
            return Err(wrap_install_error(e));
        }
        Ok(()) => {}
    }
    if let Err(e) = std::fs::rename(&prev_tmp, previous_path(target)) {
        if let Err(why) = rollback_appimage(&j, target) {
            return Err(Error::new(ErrorKind::Install, "The update couldn’t retain the previous version or restore it. Finder will try again the next time it starts.", format!("{e}; restore: {why}")));
        }
        j.finish(data, JState::RolledBack)?;
        return Err(wrap_install_error(Error::io("The previous version couldn’t be retained", &e)));
    }
    fsutil::fsync_dir(dir);
    j.finish(data, JState::Done)?;
    Ok(InstallReport { from: from.into(), to: to.into(), restart_exe: target.to_path_buf(), can_revert: true })
}

fn wrap_install_error(e: Error) -> Error {
    if matches!(e.kind, ErrorKind::Install | ErrorKind::Checksum | ErrorKind::Io | ErrorKind::Cancelled | ErrorKind::Size | ErrorKind::Downgrade) {
        let mut e2 = e.clone();
        if e.kind == ErrorKind::Io || e.kind == ErrorKind::Install {
            e2.message = format!("{} Your previous version was kept.", e.message.trim_end());
        }
        e2
    } else {
        e
    }
}

/// Undo an AppImage transaction that did not finish (idempotent).
fn rollback_appimage(j: &Journal, target: &Path) -> std::io::Result<()> {
    let committed = j.state == JState::Committed || (j.steps.iter().any(|s| s == "committing") && j.staged.as_ref().is_some_and(|s| !s.exists()));
    if committed {
        let prev = j.prev_tmp.as_ref().ok_or_else(|| std::io::Error::other("previous version path is missing"))?;
        // The new file is at `target`: put the old one back (atomic replace).
        // Preserve the backup and leave the transaction unfinished if this fails.
        std::fs::rename(prev, target)?;
    }
    for p in [&j.staged, &j.prev_tmp].into_iter().flatten() {
        let _ = std::fs::remove_file(p);
    }
    if let Some(d) = target.parent() {
        fsutil::fsync_dir(d);
    }
    Ok(())
}

/// Put `<target>.previous` back as the AppImage.
pub fn revert_appimage(data: &Path, target: &Path) -> Result<()> {
    let _lock = Lock::acquire(data)?;
    let prev = previous_path(target);
    if !std::fs::symlink_metadata(&prev).is_ok_and(|m| m.file_type().is_file()) {
        return Err(Error::new(ErrorKind::Unsupported, "There is no previous version to go back to.", format!("{} missing", prev.display())));
    }
    std::fs::rename(&prev, target).map_err(|e| Error::io("The previous version can’t be restored", &e))?;
    if let Some(d) = target.parent() {
        fsutil::fsync_dir(d);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Tarball installed by install.sh
// ---------------------------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupEntry {
    dst: PathBuf,
    stored: String,
    mode: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupIndex {
    from: String,
    manifest_path: PathBuf,
    roots: Vec<PathBuf>,
    entries: Vec<BackupEntry>,
}

pub fn backup_dir(data: &Path) -> PathBuf {
    data.join("backup")
}

fn load_index(dir: &Path) -> Option<BackupIndex> {
    serde_json::from_slice(&std::fs::read(dir.join("index.json")).ok()?).ok()
}

/// Copy every file the manifest lists into a fresh backup directory (replacing the previous
/// backup only once the new one is complete).
fn make_backup(data: &Path, t: &TarballInstall, from: &str) -> Step<PathBuf> {
    let tmp = data.join(format!("backup.new-{}", fsutil::unique()));
    fsutil::create_private_dir(&tmp.join("files")).map_err(|e| io_fail("The current version can’t be backed up", e))?;
    let mut entries = Vec::new();
    for (i, f) in t.manifest.files.iter().enumerate() {
        let Ok(meta) = std::fs::symlink_metadata(f) else { continue };
        if !meta.file_type().is_file() {
            continue;
        }
        let stored = format!("{i}");
        let mode = std::os::unix::fs::MetadataExt::mode(&meta) & 0o777;
        fsutil::copy_new(f, &tmp.join("files").join(&stored), 0o600).map_err(|e| {
            let _ = std::fs::remove_dir_all(&tmp);
            io_fail("The current version can’t be backed up", e)
        })?;
        entries.push(BackupEntry { dst: f.clone(), stored, mode });
    }
    let idx = BackupIndex { from: from.into(), manifest_path: t.manifest_path.clone(), roots: t.manifest.roots.clone(), entries };
    let bytes = serde_json::to_vec_pretty(&idx).map_err(|e| Abort::Fail(Error::new(ErrorKind::Install, "The current version can’t be backed up", e.to_string())))?;
    fsutil::write_atomic(&tmp.join("index.json"), &bytes, 0o600).map_err(|e| io_fail("The current version can’t be backed up", e))?;
    let dst = backup_dir(data);
    let _ = std::fs::remove_dir_all(&dst);
    std::fs::rename(&tmp, &dst).map_err(|e| io_fail("The current version can’t be backed up", e))?;
    fsutil::fsync_dir(data);
    Ok(dst)
}

/// Restore the backed-up files and remove what a newer install added. Returns the number of
/// problems (0 = complete); the backup is kept when there were any.
fn restore_backup(dir: &Path) -> std::result::Result<(), String> {
    let idx = load_index(dir).ok_or("the backup index is missing or unreadable")?;
    let mut problems = Vec::new();
    // Files the newer install added (listed in the manifest now, not in the backup).
    if let Some(now) = std::fs::read_to_string(&idx.manifest_path).ok().and_then(|t| crate::channel::Manifest::parse(&t)) {
        let old: std::collections::HashSet<&PathBuf> = idx.entries.iter().map(|e| &e.dst).collect();
        for f in now.files.iter().filter(|f| !old.contains(f)) {
            let inside = idx.roots.iter().any(|r| f.starts_with(r)) || f.starts_with(idx.manifest_path.parent().unwrap_or(Path::new("/nonexistent")));
            if inside && std::fs::symlink_metadata(f).is_ok_and(|m| m.file_type().is_file()) {
                let _ = std::fs::remove_file(f);
            }
        }
        // Directories the newer install created, if now empty (best effort, deepest first).
        let old_manifest_dirs: Vec<&PathBuf> = now.dirs.iter().collect();
        for d in old_manifest_dirs.into_iter().rev() {
            let _ = std::fs::remove_dir(d);
        }
    }
    for e in &idx.entries {
        let src = dir.join("files").join(&e.stored);
        let r = (|| -> std::io::Result<()> {
            if let Some(parent) = e.dst.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let tmp = e.dst.with_file_name(format!(".{}.restore-{}", e.dst.file_name().and_then(|n| n.to_str()).unwrap_or("f"), fsutil::unique()));
            let copied = fsutil::copy_new(&src, &tmp, e.mode);
            if let Err(err) = copied {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }
            std::fs::rename(&tmp, &e.dst).inspect_err(|_| {
                let _ = std::fs::remove_file(&tmp);
            })
        })();
        if let Err(err) = r {
            problems.push(format!("{}: {err}", e.dst.display()));
        }
    }
    if problems.is_empty() { Ok(()) } else { Err(problems.join("; ")) }
}

/// Unpack a verified `.tar.xz` below `dest`: regular files and directories only, nothing outside
/// `dest`, bounded size and entry count. Returns the single top-level directory.
pub fn extract_tarball(archive: &Path, dest: &Path) -> Result<PathBuf> {
    const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;
    const MAX_ENTRIES: usize = 50_000;
    let bad = |why: String| Error::new(ErrorKind::Install, "The downloaded archive isn’t a valid Finder release, so it was not installed.", why);
    let file = std::fs::File::open(archive).map_err(|e| Error::io("The update can’t be opened", &e))?;
    let mut ar = tar::Archive::new(liblzma::read::XzDecoder::new(file));
    ar.set_mask(0o022);
    ar.set_overwrite(false);
    fsutil::create_private_dir(dest).map_err(|e| Error::io("The update can’t be unpacked", &e))?;
    let mut total = 0u64;
    let mut top: Option<std::ffi::OsString> = None;
    let entries = ar.entries().map_err(|e| bad(format!("unreadable archive: {e}")))?;
    for (n, entry) in entries.enumerate() {
        let mut entry = entry.map_err(|e| bad(format!("unreadable entry: {e}")))?;
        if n >= MAX_ENTRIES {
            return Err(bad("too many entries".into()));
        }
        let ty = entry.header().entry_type();
        if !(ty.is_file() || ty.is_dir()) {
            return Err(bad(format!("entry type {ty:?} is not allowed")));
        }
        total += entry.size();
        if total > MAX_TOTAL {
            return Err(bad("archive is too large when unpacked".into()));
        }
        let path = entry.path().map_err(|e| bad(format!("bad path: {e}")))?.into_owned();
        let mut comps = path.components();
        let first = match comps.next() {
            Some(std::path::Component::Normal(c)) => c.to_os_string(),
            _ => return Err(bad(format!("unsafe path {}", path.display()))),
        };
        if comps.any(|c| !matches!(c, std::path::Component::Normal(_))) {
            return Err(bad(format!("unsafe path {}", path.display())));
        }
        match &top {
            None => top = Some(first),
            Some(t) if *t != first => return Err(bad("more than one top-level entry".into())),
            _ => {}
        }
        if !entry.unpack_in(dest).map_err(|e| Error::io("The update can’t be unpacked", &e))? {
            return Err(bad(format!("{} would be written outside the target", path.display())));
        }
    }
    let top = top.ok_or_else(|| bad("empty archive".into()))?;
    Ok(dest.join(top))
}

fn find_bash() -> PathBuf {
    ["/usr/bin/bash", "/bin/bash", "/usr/local/bin/bash"].iter().map(PathBuf::from).find(|p| p.is_file()).unwrap_or_else(|| PathBuf::from("bash"))
}

/// Run `cmd` with a time limit, capturing the first 16 KiB of output.
fn run_limited(mut cmd: Command, limit: std::time::Duration, cancel: &std::sync::atomic::AtomicBool) -> std::io::Result<(std::process::ExitStatus, String)> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let drain = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.by_ref().take(16 * 1024).read_to_end(&mut buf);
            let _ = std::io::copy(&mut r, &mut std::io::sink());
            String::from_utf8_lossy(&buf).into_owned()
        })
    };
    let out = child.stdout.take().map(|s| drain(Box::new(s)));
    let err = child.stderr.take().map(|s| drain(Box::new(s)));
    let start = std::time::Instant::now();
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if start.elapsed() > limit || cancel.load(std::sync::atomic::Ordering::Relaxed) {
            let _ = child.kill();
            let st = child.wait()?;
            let _ = (out.map(|h| h.join()), err.map(|h| h.join()));
            return Ok((st, "timed out".into()));
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    };
    let mut text = out.and_then(|h| h.join().ok()).unwrap_or_default();
    text.push_str(&err.and_then(|h| h.join().ok()).unwrap_or_default());
    Ok((status, text))
}

fn child_env(cmd: &mut Command) {
    cmd.env_clear();
    for k in ["PATH", "HOME", "XDG_DATA_HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME", "XDG_RUNTIME_DIR", "LANG", "LC_ALL", "TMPDIR"] {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    if std::env::var_os("PATH").is_none() {
        cmd.env("PATH", "/usr/local/bin:/usr/bin:/bin");
    }
}

/// Install the verified release tarball over a user install: stage, back up, run the new
/// tarball's own `install.sh` for the same prefix, check the result, roll back on any failure.
#[allow(clippy::too_many_arguments)]
pub fn install_tarball(data: &Path, cache: &Path, hooks: &dyn Hooks, v: &Verified, t: &TarballInstall, from: &str, to: &str, progress: &mut dyn FnMut(Progress), cancel: &std::sync::atomic::AtomicBool) -> Result<InstallReport> {
    check_newer(from, to)?;
    let _lock = Lock::acquire(data)?;
    progress(Progress { phase: Phase::Installing, done: 0, total: 0, bytes_per_sec: 0.0 });
    let stage = cache.join(format!("stage-{to}-{}", fsutil::unique()));
    let mut j = Journal::begin(data, Kind::Tarball, from, to, &t.exe)?;
    j.stage_dir = Some(stage.clone());
    j.save(data)?;

    let run = |j: &mut Journal| -> Step {
        hook(hooks, "begin")?;
        // Copy into the private transaction directory and verify again before extracting.
        // The download cache may have changed since the first verification.
        fsutil::create_private_dir(&stage).map_err(|e| io_fail("The update can’t be staged", e))?;
        let archive = stage.join("release.tar.xz");
        fsutil::copy_new(&v.path, &archive, 0o600).map_err(|e| io_fail("The update can’t be staged", e))?;
        let got = verify::sha256_file(&archive, cancel);
        let extraction = got.and_then(|got| {
            verify::check_digest(&v.name, &got, &v.digest)?;
            extract_tarball(&archive, &stage.join("payload"))
        });
        let _ = std::fs::remove_file(&archive);
        let top = extraction?;
        let ver_file = std::fs::read_to_string(top.join("VERSION")).unwrap_or_default();
        let script = top.join("install.sh");
        let is_file = |p: &Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file());
        if ver_file.trim() != to || !is_file(&script) || !is_file(&top.join("payload/usr/bin/macsuite-finder")) {
            return Err(Abort::Fail(Error::new(ErrorKind::Install, "The downloaded archive isn’t the release it claims to be, so it was not installed.", format!("VERSION {:?}, expected {to}", ver_file.trim()))));
        }
        j.step(data, "extracted")?;
        hook(hooks, "after_extract")?;
        let backup = make_backup(data, t, from)?;
        j.backup = Some(backup);
        j.step(data, "backed-up")?;
        hook(hooks, "after_backup")?;
        let mut cmd = Command::new(find_bash());
        cmd.arg(&script).args(&t.install_args).current_dir(&top);
        child_env(&mut cmd);
        hook(hooks, "before_install")?;
        let (status, output) = run_limited(cmd, std::time::Duration::from_secs(300), cancel).map_err(|e| io_fail("The installer couldn’t be started", e))?;
        if !status.success() {
            let mut e = Error::new(ErrorKind::Install, "The new version couldn’t be installed.", format!("install.sh exited with {status}: {}", output.trim()));
            if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                e = Error::cancelled();
            }
            return Err(Abort::Fail(e));
        }
        j.step(data, "installed")?;
        hook(hooks, "after_install")?;
        // The new manifest names the new version and this executable, and the program starts.
        let m = std::fs::read_to_string(&t.manifest_path).ok().and_then(|s| crate::channel::Manifest::parse(&s));
        let ok = m.as_ref().is_some_and(|m| m.version == to && m.files.contains(&t.exe));
        if !ok {
            return Err(Abort::Fail(Error::new(ErrorKind::Install, "The new version didn’t install completely.", "the install manifest does not describe the new version")));
        }
        let mut cmd = Command::new(&t.exe);
        cmd.arg("--version");
        child_env(&mut cmd);
        let (st, out) = run_limited(cmd, std::time::Duration::from_secs(15), cancel).map_err(|e| io_fail("The new version can’t be started", e))?;
        if !st.success() || out.trim() != format!("macsuite-finder {to}") {
            return Err(Abort::Fail(Error::new(ErrorKind::Install, "The new version didn’t start correctly.", format!("--version printed {:?} ({st})", out.trim()))));
        }
        hook(hooks, "after_verify")?;
        Ok(())
    };
    match run(&mut j) {
        Err(Abort::Crash) => Err(crashed()),
        Err(Abort::Fail(e)) => {
            if let Some(b) = &j.backup {
                // Anything the installer may have touched is restored from the backup.
                if let Err(why) = restore_backup(b) {
                    // Keep the journal Running: the next start tries again.
                    return Err(Error::new(ErrorKind::Install, "The update failed and the previous version couldn’t be fully restored. Finder will try again the next time it starts.", format!("{}; restore: {why}", e.detail)));
                }
            }
            let _ = std::fs::remove_dir_all(&stage);
            let _ = j.finish(data, JState::RolledBack);
            Err(wrap_install_error(e))
        }
        Ok(()) => {
            let _ = std::fs::remove_dir_all(&stage);
            j.finish(data, JState::Done)?;
            Ok(InstallReport { from: from.into(), to: to.into(), restart_exe: t.exe.clone(), can_revert: true })
        }
    }
}

/// Restore the backup of the previous version of an install.sh install (Settings ▸ Revert).
pub fn revert_tarball(data: &Path) -> Result<()> {
    let _lock = Lock::acquire(data)?;
    let dir = backup_dir(data);
    if load_index(&dir).is_none() {
        return Err(Error::new(ErrorKind::Unsupported, "There is no previous version to go back to.", "no backup"));
    }
    restore_backup(&dir).map_err(|why| Error::new(ErrorKind::Install, "The previous version couldn’t be fully restored.", why))?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

/// The version a revert would restore, if there is one.
pub fn revert_target(data: &Path, channel: &Channel, current: &str) -> Option<String> {
    match channel {
        Channel::AppImage { path } => std::fs::symlink_metadata(previous_path(path)).is_ok_and(|m| m.file_type().is_file()).then(|| "previous".to_string()),
        Channel::UserTarball(_) => load_index(&backup_dir(data)).map(|i| i.from).filter(|f| Version::parse(f) < Version::parse(current)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Recovery
// ---------------------------------------------------------------------------------------------

/// Called at startup, before anything else touches the install: finish or undo a transaction that
/// was interrupted (crash, power loss, killed process).
pub fn recover(data: &Path, cache: &Path) -> Option<Recovered> {
    let _lock = Lock::acquire(data).ok()?;
    let mut j = Journal::load(data)?;
    if matches!(j.state, JState::Done | JState::RolledBack) {
        return None;
    }
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let out = match j.kind {
        Kind::AppImage => {
            let target = j.target.clone();
            let committed = j.state == JState::Committed || (j.steps.iter().any(|s| s == "committing") && j.staged.as_ref().is_some_and(|s| !s.exists()));
            let good = committed && j.digest.as_deref().and_then(b64::unhex32).is_some_and(|d| verify::sha256_file(&target, &cancel).is_ok_and(|g| g == d));
            if good {
                if let Some(prev) = &j.prev_tmp
                    && prev.exists()
                    && std::fs::rename(prev, previous_path(&target)).is_err()
                {
                    log::error!("update recovery: could not retain the previous AppImage");
                    return None;
                }
                let _ = std::fs::remove_file(j.staged.as_deref().unwrap_or(Path::new("/nonexistent")));
                let _ = j.finish(data, JState::Done);
                Recovered::Completed { from: j.from.clone(), to: j.to.clone() }
            } else {
                if let Err(why) = rollback_appimage(&j, &target) {
                    log::error!("update recovery: restoring the previous AppImage failed: {why}");
                    return None;
                }
                let _ = j.finish(data, JState::RolledBack);
                Recovered::RolledBack { from: j.from.clone(), to: j.to.clone() }
            }
        }
        Kind::Tarball => {
            if let Some(b) = &j.backup
                && let Err(why) = restore_backup(b)
            {
                log::error!("update recovery: restoring the previous version failed: {why}");
                return None;
            }
            if let Some(s) = &j.stage_dir {
                let _ = std::fs::remove_dir_all(s);
            }
            let _ = j.finish(data, JState::RolledBack);
            Recovered::RolledBack { from: j.from.clone(), to: j.to.clone() }
        }
    };
    let _ = cache;
    Some(out)
}

#[cfg(test)]
mod tests;
