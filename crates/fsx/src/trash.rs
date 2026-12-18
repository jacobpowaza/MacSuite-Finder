//! The Trash, implementing the freedesktop.org Trash specification 1.0.
//!
//! * Items on the same file system as the home trash go to `$XDG_DATA_HOME/Trash`
//!   (`~/.local/share/Trash`).
//! * Items on other volumes go to `$topdir/.Trash/$uid` when `$topdir/.Trash` is an
//!   administrator-created folder with the sticky bit set (and is not a symlink), otherwise to
//!   `$topdir/.Trash-$uid`, created on demand with mode 0700.
//! * Each trashed item gets a `.trashinfo` file, created with `O_EXCL` (the spec's atomic name
//!   reservation) before the item is moved, holding the percent-encoded original `Path`
//!   (absolute in the home trash, relative to `$topdir` in volume trashes) and the local
//!   `DeletionDate`.
//! * Trashed folders are recorded in the trash's `directorysizes` cache, which is rewritten
//!   atomically (temporary file + rename).
//!
//! Item moves into a trash are always renames on the same file system; items that can't be
//! trashed that way fail with [`ErrorCode::TrashUnavailable`] so the UI can offer to delete them
//! immediately. Restoring (Put Back) and emptying, which may be slow and may need decisions,
//! are jobs of the [`OpsEngine`](crate::ops::OpsEngine).

use std::ffi::{OsStr, OsString};
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode, percent_encode};

use crate::error::{ErrorCode, FsError, display_name};
use crate::mounts::{self, Mount};
use crate::ops::names::{NAME_MAX, split_name};
use crate::timefmt;

/// Characters left unescaped in `Path=` values (RFC 2396 unreserved characters and `/`).
const PATH_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~').remove(b'/');

const INFO_EXT: &str = ".trashinfo";

/// Which volumes to consider for per-volume trash directories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Volumes {
    /// All mounted file systems that can hold user files (from `/proc/self/mountinfo`).
    System,
    /// Only these `$topdir`s (used by tests and sandboxes).
    Only(Vec<PathBuf>),
}

/// The kind of a trash directory.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TrashDirKind {
    /// `$XDG_DATA_HOME/Trash`.
    Home,
    /// `$topdir/.Trash/$uid` (administrator-provided shared trash).
    VolumeShared,
    /// `$topdir/.Trash-$uid`.
    VolumeUser,
}

/// One trash directory (containing `files/` and `info/`).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrashDir {
    pub path: PathBuf,
    pub kind: TrashDirKind,
    /// The volume's top directory (`None` for the home trash).
    pub topdir: Option<PathBuf>,
}

impl TrashDir {
    pub fn files(&self) -> PathBuf {
        self.path.join("files")
    }

    pub fn info(&self) -> PathBuf {
        self.path.join("info")
    }

    /// The `.trashinfo` path for an item named `name` in `files/`.
    pub fn info_path(&self, name: &OsStr) -> PathBuf {
        let mut n = name.to_os_string();
        n.push(INFO_EXT);
        self.info().join(n)
    }

    fn directorysizes(&self) -> PathBuf {
        self.path.join("directorysizes")
    }
}

/// An item that was moved to the Trash (returned by [`Trash::trash_path`]).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrashedItem {
    /// Where the item was.
    pub original: PathBuf,
    /// Where it is now (inside a trash `files/` directory).
    pub files_path: PathBuf,
    /// Its `.trashinfo` file.
    pub info_path: PathBuf,
}

/// An item in the Trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashItem {
    pub trash_dir: TrashDir,
    /// The item's name inside `files/` (may differ from the original name).
    pub name: OsString,
    pub files_path: PathBuf,
    pub info_path: PathBuf,
    /// The original location, if the info file could be read.
    pub original_path: Option<PathBuf>,
    /// Deletion time (Unix seconds), if recorded.
    pub deletion_date: Option<i64>,
    pub is_dir: bool,
}

impl TrashItem {
    /// The name the item will have when put back.
    pub fn original_name(&self) -> OsString {
        self.original_path.as_deref().and_then(Path::file_name).map(OsStr::to_os_string).unwrap_or_else(|| self.name.clone())
    }
}

/// Parsed contents of a `.trashinfo` file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashInfo {
    /// The decoded `Path=` value as written (relative for volume trashes).
    pub path: PathBuf,
    pub deletion_date: Option<i64>,
}

/// Parse a `.trashinfo` file's text.
pub fn parse_trash_info(text: &str) -> Option<TrashInfo> {
    let mut in_group = false;
    let mut path = None;
    let mut date = None;
    for line in text.lines() {
        let l = line.trim_end_matches('\r');
        if l.trim().is_empty() || l.starts_with('#') {
            continue;
        }
        if l.starts_with('[') {
            in_group = l.trim() == "[Trash Info]";
            continue;
        }
        if !in_group {
            continue;
        }
        if let Some((k, v)) = l.split_once('=') {
            match k.trim() {
                "Path" if path.is_none() => {
                    let bytes: Vec<u8> = percent_decode(v.trim().as_bytes()).collect();
                    path = Some(PathBuf::from(OsString::from_vec(bytes)));
                }
                "DeletionDate" if date.is_none() => date = timefmt::parse_iso_local(v),
                _ => {}
            }
        }
    }
    path.filter(|p| !p.as_os_str().is_empty()).map(|path| TrashInfo { path, deletion_date: date })
}

/// Format a `.trashinfo` file. `path` is absolute (home trash) or relative to `$topdir`.
pub fn format_trash_info(path: &Path, deletion_secs: i64) -> String {
    let enc = percent_encode(path.as_os_str().as_bytes(), PATH_SET).to_string();
    format!("[Trash Info]\nPath={enc}\nDeletionDate={}\n", timefmt::format_iso_local(deletion_secs))
}

fn uid() -> u32 {
    // SAFETY: getuid has no failure modes.
    unsafe { libc::getuid() }
}

fn unavailable(path: &Path) -> FsError {
    FsError::with_code(
        ErrorCode::TrashUnavailable,
        path,
        format!("“{}” can’t be moved to the Trash because its volume doesn’t have a Trash. Do you want to delete it immediately?", display_name(path)),
    )
}

/// Access to the Trash.
#[derive(Clone, Debug)]
pub struct Trash {
    home: PathBuf,
    volumes: Volumes,
    uid: u32,
}

impl Trash {
    /// The user's trash: `$XDG_DATA_HOME/Trash` (or `~/.local/share/Trash`) plus per-volume
    /// trashes on all mounted volumes.
    pub fn system() -> Trash {
        let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"));
            home.join(".local/share")
        });
        Trash { home: data.join("Trash"), volumes: Volumes::System, uid: uid() }
    }

    /// A trash with an explicit home trash directory and volume set.
    pub fn new(home_trash: PathBuf, volumes: Volumes) -> Trash {
        Trash { home: home_trash, volumes, uid: uid() }
    }

    pub fn home_trash(&self) -> TrashDir {
        TrashDir { path: self.home.clone(), kind: TrashDirKind::Home, topdir: None }
    }

    fn topdirs(&self) -> Vec<PathBuf> {
        match &self.volumes {
            Volumes::System => mounts::mounts().into_iter().filter(Mount::holds_user_files).map(|m| m.mount_point).collect(),
            Volumes::Only(v) => v.clone(),
        }
    }

    fn topdir_of(&self, path: &Path) -> Option<PathBuf> {
        match &self.volumes {
            Volumes::System => mounts::mount_point_of(path, &mounts::mounts()),
            Volumes::Only(v) => {
                let parent = path.parent().and_then(|p| std::fs::canonicalize(p).ok())?;
                let full = parent.join(path.file_name()?);
                v.iter().filter(|t| full.starts_with(t)).max_by_key(|t| t.as_os_str().len()).cloned()
            }
        }
    }

    /// The trash directory an item at `path` goes to, creating it if necessary.
    pub fn trash_dir_for(&self, path: &Path) -> Result<TrashDir, FsError> {
        let m = std::fs::symlink_metadata(path).map_err(|e| FsError::from_io(&e, path))?;
        let home_dev = mounts::device_of(&self.home);
        if home_dev == Some(m.dev()) {
            let d = self.home_trash();
            ensure_trash_layout(&d).map_err(|e| FsError::from_io(&e, &d.path))?;
            return Ok(d);
        }
        let topdir = self.topdir_of(path).ok_or_else(|| unavailable(path))?;
        volume_trash_dir(&topdir, self.uid, true).ok_or_else(|| unavailable(path))
    }

    /// Move one item to the Trash (a rename; fast). Fails with
    /// [`ErrorCode::TrashUnavailable`] when its volume has no usable trash.
    pub fn trash_path(&self, path: &Path) -> Result<TrashedItem, FsError> {
        let abs = std::path::absolute(path).map_err(|e| FsError::from_io(&e, path))?;
        let abs = normalize(&abs);
        if abs.parent().is_none() {
            return Err(FsError::with_code(ErrorCode::PermissionDenied, path, format!("“{}” can’t be moved to the Trash.", display_name(path))));
        }
        // Canonical parent, literal final component (trashing a symlink trashes the link).
        let parent = std::fs::canonicalize(abs.parent().unwrap_or(Path::new("/"))).map_err(|e| FsError::from_io(&e, path))?;
        let name = abs.file_name().ok_or_else(|| unavailable(path))?.to_os_string();
        let full = parent.join(&name);
        for d in self.existing_dirs_quick() {
            if full.starts_with(&d.path) || d.path.starts_with(&full) {
                return Err(FsError::with_code(ErrorCode::PermissionDenied, path, format!("“{}” is part of the Trash and can’t be moved to the Trash.", display_name(path))));
            }
        }
        let user_trash = format!(".Trash-{}", self.uid);
        let uid_name = self.uid.to_string();
        let comps: Vec<&OsStr> = full.components().map(|c| c.as_os_str()).collect();
        let in_volume_trash = comps.iter().enumerate().any(|(i, c)| {
            c.as_bytes() == user_trash.as_bytes() || (c.as_bytes() == b".Trash" && comps.get(i + 1).is_some_and(|n| n.as_bytes() == uid_name.as_bytes()))
        });
        if in_volume_trash {
            return Err(FsError::with_code(ErrorCode::PermissionDenied, path, format!("“{}” is part of the Trash and can’t be moved to the Trash.", display_name(path))));
        }
        let dir = self.trash_dir_for(&full)?;
        trash_into(&dir, &full)
    }

    /// Trash directories that exist (home first), without creating any.
    pub fn trash_dirs(&self) -> Vec<TrashDir> {
        let mut v = Vec::new();
        let h = self.home_trash();
        if h.path.is_dir() {
            v.push(h);
        }
        for t in self.topdirs() {
            for d in volume_trash_candidates(&t, self.uid) {
                if valid_existing(&d, self.uid) && !v.iter().any(|x: &TrashDir| x.path == d.path) {
                    v.push(d);
                }
            }
        }
        v
    }

    fn existing_dirs_quick(&self) -> Vec<TrashDir> {
        let mut v = vec![self.home_trash()];
        if let Volumes::Only(t) = &self.volumes {
            for t in t {
                v.extend(volume_trash_candidates(t, self.uid));
            }
        }
        v
    }

    /// Everything in the Trash.
    pub fn list(&self) -> Vec<TrashItem> {
        let mut out = Vec::new();
        for d in self.trash_dirs() {
            list_dir(&d, &mut out);
        }
        out
    }

    /// Number of items in the Trash (top-level entries of all `files/` directories). Cheap
    /// enough for the sidebar/Dock icon, but call it off the UI thread: it touches every
    /// mounted volume.
    pub fn item_count(&self) -> usize {
        self.trash_dirs().iter().map(|d| std::fs::read_dir(d.files()).map(|r| r.count()).unwrap_or(0)).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.item_count() == 0
    }

    /// Resolve a path inside a `files/` directory or a `.trashinfo` path to a [`TrashItem`].
    pub fn item_for(&self, p: &Path) -> Option<TrashItem> {
        let abs = normalize(&std::path::absolute(p).ok()?);
        let (dir_path, name) = if abs.extension() == Some(OsStr::new("trashinfo")) && abs.parent()?.file_name() == Some(OsStr::new("info")) {
            let stem = abs.file_name()?.as_bytes();
            let name = OsString::from_vec(stem[..stem.len() - INFO_EXT.len()].to_vec());
            (abs.parent()?.parent()?.to_path_buf(), name)
        } else if abs.parent()?.file_name() == Some(OsStr::new("files")) {
            (abs.parent()?.parent()?.to_path_buf(), abs.file_name()?.to_os_string())
        } else {
            return None;
        };
        let dir = self.classify(&dir_path)?;
        item_in(&dir, &name)
    }

    fn classify(&self, dir_path: &Path) -> Option<TrashDir> {
        if dir_path == self.home {
            return Some(self.home_trash());
        }
        let last = dir_path.file_name()?.to_string_lossy().into_owned();
        let u = self.uid.to_string();
        if last == u && dir_path.parent()?.file_name() == Some(OsStr::new(".Trash")) {
            let top = dir_path.parent()?.parent()?.to_path_buf();
            return Some(TrashDir { path: dir_path.to_path_buf(), kind: TrashDirKind::VolumeShared, topdir: Some(top) });
        }
        if last == format!(".Trash-{u}") {
            let top = dir_path.parent()?.to_path_buf();
            return Some(TrashDir { path: dir_path.to_path_buf(), kind: TrashDirKind::VolumeUser, topdir: Some(top) });
        }
        None
    }
}

/// Number of items in the user's Trash (home trash and all volume trashes).
pub fn trash_item_count() -> usize {
    Trash::system().item_count()
}

/// Lexically normalise `.` and `..` in an absolute path.
fn normalize(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            c => out.push(c),
        }
    }
    out
}

fn mkdir_700(p: &Path) -> std::io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(p) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        r => r,
    }
}

fn ensure_trash_layout(d: &TrashDir) -> std::io::Result<()> {
    if d.kind == TrashDirKind::Home {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&d.path)?;
    } else {
        mkdir_700(&d.path)?;
    }
    mkdir_700(&d.files())?;
    mkdir_700(&d.info())?;
    Ok(())
}

fn volume_trash_candidates(topdir: &Path, uid: u32) -> [TrashDir; 2] {
    [
        TrashDir { path: topdir.join(".Trash").join(uid.to_string()), kind: TrashDirKind::VolumeShared, topdir: Some(topdir.to_path_buf()) },
        TrashDir { path: topdir.join(format!(".Trash-{uid}")), kind: TrashDirKind::VolumeUser, topdir: Some(topdir.to_path_buf()) },
    ]
}

/// The spec's checks for `$topdir/.Trash`: a real directory (not a symlink) with the sticky bit.
fn shared_trash_ok(topdir: &Path) -> bool {
    match std::fs::symlink_metadata(topdir.join(".Trash")) {
        Ok(m) => m.is_dir() && !m.file_type().is_symlink() && m.mode() & libc::S_ISVTX != 0,
        Err(_) => false,
    }
}

/// A user's trash directory must be a real directory owned by the user.
fn owned_dir(p: &Path, uid: u32) -> bool {
    matches!(std::fs::symlink_metadata(p), Ok(m) if m.is_dir() && !m.file_type().is_symlink() && m.uid() == uid)
}

fn valid_existing(d: &TrashDir, uid: u32) -> bool {
    match d.kind {
        TrashDirKind::Home => d.path.is_dir(),
        TrashDirKind::VolumeShared => d.topdir.as_deref().is_some_and(shared_trash_ok) && owned_dir(&d.path, uid),
        TrashDirKind::VolumeUser => owned_dir(&d.path, uid),
    }
}

/// The trash directory for `topdir`: `$topdir/.Trash/$uid` when `$topdir/.Trash` passes the
/// spec's checks, otherwise `$topdir/.Trash-$uid`. With `create`, missing directories are
/// created (mode 0700).
pub(crate) fn volume_trash_dir(topdir: &Path, uid: u32, create: bool) -> Option<TrashDir> {
    let [shared, user] = volume_trash_candidates(topdir, uid);
    if shared_trash_ok(topdir) {
        if create {
            let _ = mkdir_700(&shared.path);
        }
        if owned_dir(&shared.path, uid) && (!create || ensure_trash_layout(&shared).is_ok()) {
            return Some(shared);
        }
    } else if std::fs::symlink_metadata(topdir.join(".Trash")).is_ok() {
        log::warn!("{}/.Trash exists but fails the trash specification checks (not a sticky directory); not using it", topdir.display());
    }
    if create && ensure_trash_layout(&user).is_err() {
        return None;
    }
    owned_dir(&user.path, uid).then_some(user)
}

/// Candidate names in a trash: `name`, `name 2.ext`, `name 3.ext`, … each short enough that
/// `name.trashinfo` fits in NAME_MAX.
fn trash_name_candidate(name: &OsStr, n: u64, is_dir: bool) -> OsString {
    let max = NAME_MAX - INFO_EXT.len();
    let b = name.as_bytes();
    let (stem, ext) = split_name(b, is_dir);
    let mid = if n <= 1 { String::new() } else { format!(" {n}") };
    let room = max.saturating_sub(mid.len() + ext.len());
    let mut cut = stem.len().min(room);
    while cut > 0 && cut < stem.len() && (stem[cut] & 0xC0) == 0x80 {
        cut -= 1;
    }
    let mut v = stem[..cut].to_vec();
    v.extend_from_slice(mid.as_bytes());
    v.extend_from_slice(ext);
    OsString::from_vec(v)
}

/// Move `full` (absolute, canonical parent) into trash directory `dir`.
pub(crate) fn trash_into(dir: &TrashDir, full: &Path) -> Result<TrashedItem, FsError> {
    let meta = std::fs::symlink_metadata(full).map_err(|e| FsError::from_io(&e, full))?;
    let is_dir = meta.is_dir();
    let name = full.file_name().ok_or_else(|| unavailable(full))?;
    let info_path_value: PathBuf = match &dir.topdir {
        None => full.to_path_buf(),
        Some(top) => full.strip_prefix(top).map(Path::to_path_buf).unwrap_or_else(|_| full.to_path_buf()),
    };
    let contents = format_trash_info(&info_path_value, timefmt::now_secs());
    let mut n = 1u64;
    loop {
        let cand = trash_name_candidate(name, n, is_dir);
        n += 1;
        if n > 100_000 {
            return Err(unavailable(full));
        }
        let info = dir.info_path(&cand);
        let mut f = match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&info) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(if e.raw_os_error() == Some(libc::EROFS) { FsError::from_io(&e, full) } else { unavailable(full) });
            }
        };
        let files_path = dir.files().join(&cand);
        if std::fs::symlink_metadata(&files_path).is_ok() {
            // An orphaned item without info file holds this name.
            drop(f);
            let _ = std::fs::remove_file(&info);
            continue;
        }
        let written = f.write_all(contents.as_bytes()).and_then(|_| f.sync_all());
        drop(f);
        if let Err(e) = written {
            let _ = std::fs::remove_file(&info);
            return Err(FsError::from_io(&e, full));
        }
        if let Err(e) = std::fs::rename(full, &files_path) {
            let _ = std::fs::remove_file(&info);
            return Err(match e.raw_os_error() {
                Some(libc::EXDEV) => unavailable(full),
                _ => FsError::from_io(&e, full),
            });
        }
        if is_dir {
            let size = disk_usage(&files_path);
            let mtime = std::fs::metadata(&info).map(|m| m.mtime()).unwrap_or_else(|_| timefmt::now_secs());
            update_directorysizes(dir, &cand, Some((size, mtime)));
        }
        return Ok(TrashedItem { original: full.to_path_buf(), files_path, info_path: info });
    }
}

/// Disk space used by a tree, as `du -B1` counts it.
fn disk_usage(p: &Path) -> u64 {
    let Ok(m) = std::fs::symlink_metadata(p) else { return 0 };
    let mut total = m.blocks() * 512;
    if m.is_dir()
        && let Ok(rd) = std::fs::read_dir(p)
    {
        for e in rd.flatten() {
            total += disk_usage(&e.path());
        }
    }
    total
}

/// Add (`Some`) or remove (`None`) the `directorysizes` entry for `name`, rewriting the file
/// atomically.
pub(crate) fn update_directorysizes(dir: &TrashDir, name: &OsStr, entry: Option<(u64, i64)>) {
    let path = dir.directorysizes();
    let enc = percent_encode(name.as_bytes(), PATH_SET).to_string();
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| {
            let mut it = l.splitn(3, ' ');
            let (_, _, n) = (it.next(), it.next(), it.next());
            n.is_some_and(|n| n != enc) && !l.trim().is_empty()
        })
        .map(str::to_string)
        .collect();
    if let Some((size, mtime)) = entry {
        lines.push(format!("{size} {mtime} {enc}"));
    }
    if lines.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    let mut text = lines.join("\n");
    text.push('\n');
    let tmp = dir.path.join(format!("directorysizes.{}.tmp", std::process::id()));
    let r = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        log::debug!("directorysizes update failed in {}: {e}", dir.path.display());
    }
}

/// Read the `directorysizes` cache: `(name, size, mtime)`.
pub fn read_directorysizes(dir: &TrashDir) -> Vec<(OsString, u64, i64)> {
    let text = std::fs::read_to_string(dir.directorysizes()).unwrap_or_default();
    text.lines()
        .filter_map(|l| {
            let mut it = l.splitn(3, ' ');
            let size = it.next()?.parse().ok()?;
            let mtime = it.next()?.parse().ok()?;
            let name: Vec<u8> = percent_decode(it.next()?.as_bytes()).collect();
            Some((OsString::from_vec(name), size, mtime))
        })
        .collect()
}

pub(crate) fn item_in(dir: &TrashDir, name: &OsStr) -> Option<TrashItem> {
    let files_path = dir.files().join(name);
    let m = std::fs::symlink_metadata(&files_path).ok()?;
    let info_path = dir.info_path(name);
    let info = std::fs::read_to_string(&info_path).ok().and_then(|t| parse_trash_info(&t));
    let (original_path, deletion_date) = match info {
        Some(i) => {
            let p = if i.path.is_absolute() { i.path } else { dir.topdir.as_deref().unwrap_or(Path::new("/")).join(i.path) };
            (Some(p), i.deletion_date)
        }
        None => (None, None),
    };
    Some(TrashItem { trash_dir: dir.clone(), name: name.to_os_string(), files_path, info_path, original_path, deletion_date, is_dir: m.is_dir() })
}

fn list_dir(d: &TrashDir, out: &mut Vec<TrashItem>) {
    let Ok(rd) = std::fs::read_dir(d.files()) else { return };
    for e in rd.flatten() {
        if let Some(it) = item_in(d, &e.file_name()) {
            out.push(it);
        }
    }
}

/// After an item left the trash (put back or deleted): remove its info file and cache entry.
pub(crate) fn forget(item: &TrashItem) {
    let _ = std::fs::remove_file(&item.info_path);
    if item.is_dir {
        update_directorysizes(&item.trash_dir, &item.name, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn trash_in(t: &Path) -> Trash {
        Trash::new(t.join("home/.local/share/Trash"), Volumes::Only(vec![]))
    }

    #[test]
    fn info_format_roundtrip() {
        let s = format_trash_info(Path::new("/home/u/My Doc #1 (ü).txt"), 1_700_000_000);
        assert!(s.starts_with("[Trash Info]\nPath=/home/u/My%20Doc%20%231%20%28%C3%BC%29.txt\nDeletionDate="));
        let i = parse_trash_info(&s).expect("parse");
        assert_eq!(i.path, PathBuf::from("/home/u/My Doc #1 (ü).txt"));
        assert_eq!(i.deletion_date, Some(1_700_000_000));
        assert!(parse_trash_info("[Other]\nPath=/x\n").is_none());
        let rel = parse_trash_info("[Trash Info]\nPath=docs/a%2Fb\nDeletionDate=2020-01-01T00:00:00\n").expect("rel");
        assert_eq!(rel.path, PathBuf::from("docs/a/b"));
    }

    #[test]
    fn trash_and_list_home() {
        let t = tempfile::tempdir().expect("tempdir");
        let trash = trash_in(t.path());
        let work = t.path().join("work");
        std::fs::create_dir_all(work.join("dir/sub")).expect("mkdir");
        std::fs::write(work.join("a.txt"), b"hello").expect("write");
        std::fs::write(work.join("dir/sub/x"), vec![1u8; 9000]).expect("write");
        assert!(trash.is_empty());
        let a = trash.trash_path(&work.join("a.txt")).expect("trash a");
        assert!(!work.join("a.txt").exists());
        assert_eq!(a.files_path, t.path().join("home/.local/share/Trash/files/a.txt"));
        let info = std::fs::read_to_string(&a.info_path).expect("info");
        let canon_work = std::fs::canonicalize(&work).expect("canon");
        assert!(info.contains(&format!("Path={}\n", percent_encode(canon_work.join("a.txt").as_os_str().as_bytes(), PATH_SET))));
        assert_eq!(std::fs::metadata(&a.info_path).expect("meta").permissions().mode() & 0o777, 0o600);

        // Same name again gets a unique name.
        std::fs::write(work.join("a.txt"), b"again").expect("write");
        let a2 = trash.trash_path(&work.join("a.txt")).expect("trash a2");
        assert_eq!(a2.files_path.file_name(), Some(OsStr::new("a 2.txt")));

        let d = trash.trash_path(&work.join("dir")).expect("trash dir");
        let sizes = read_directorysizes(&trash.home_trash());
        assert_eq!(sizes.len(), 1);
        assert_eq!(sizes[0].0, OsString::from("dir"));
        assert!(sizes[0].1 >= 9000);

        assert_eq!(trash.item_count(), 3);
        let list = trash.list();
        assert_eq!(list.len(), 3);
        let li = list.iter().find(|i| i.name == "a 2.txt").expect("listed");
        assert_eq!(li.original_path.as_deref(), Some(canon_work.join("a.txt").as_path()));
        assert!(li.deletion_date.is_some());
        let di = trash.item_for(&d.info_path).expect("item_for info");
        assert!(di.is_dir);
        assert_eq!(trash.item_for(&d.files_path).expect("item_for files").name, "dir");
        forget(&di);
        assert!(read_directorysizes(&trash.home_trash()).is_empty());

        // The trash itself can't be trashed.
        assert!(trash.trash_path(&d.files_path).is_err());
    }

    #[test]
    fn volume_trash_rules() {
        let t = tempfile::tempdir().expect("tempdir");
        let top = t.path().join("vol");
        std::fs::create_dir(&top).expect("mkdir");
        let u = uid();
        // No .Trash: falls back to .Trash-$uid.
        let d = volume_trash_dir(&top, u, true).expect("user trash");
        assert_eq!(d.kind, TrashDirKind::VolumeUser);
        assert_eq!(d.path, top.join(format!(".Trash-{u}")));
        assert_eq!(std::fs::metadata(&d.path).expect("meta").permissions().mode() & 0o777, 0o700);
        assert!(d.files().is_dir() && d.info().is_dir());

        // .Trash without sticky bit: must not be used.
        std::fs::create_dir(top.join(".Trash")).expect("mkdir");
        std::fs::set_permissions(top.join(".Trash"), std::fs::Permissions::from_mode(0o777)).expect("chmod");
        assert_eq!(volume_trash_dir(&top, u, true).expect("fallback").kind, TrashDirKind::VolumeUser);
        assert!(!top.join(".Trash").join(u.to_string()).exists());

        // Sticky .Trash: $topdir/.Trash/$uid.
        std::fs::set_permissions(top.join(".Trash"), std::fs::Permissions::from_mode(0o1777)).expect("chmod");
        let s = volume_trash_dir(&top, u, true).expect("shared");
        assert_eq!(s.kind, TrashDirKind::VolumeShared);
        assert_eq!(s.path, top.join(".Trash").join(u.to_string()));

        // A symlinked .Trash is rejected.
        let top2 = t.path().join("vol2");
        std::fs::create_dir(&top2).expect("mkdir");
        std::os::unix::fs::symlink(top.join(".Trash"), top2.join(".Trash")).expect("symlink");
        assert_eq!(volume_trash_dir(&top2, u, true).expect("fallback").kind, TrashDirKind::VolumeUser);

        // Trashing into a volume trash writes a topdir-relative path.
        std::fs::create_dir(top.join("docs")).expect("mkdir");
        std::fs::write(top.join("docs/r.txt"), b"x").expect("write");
        let canon_top = std::fs::canonicalize(&top).expect("canon");
        let s2 = volume_trash_dir(&canon_top, u, true).expect("shared");
        let item = trash_into(&s2, &canon_top.join("docs/r.txt")).expect("trash");
        let info = std::fs::read_to_string(&item.info_path).expect("info");
        assert!(info.contains("Path=docs/r.txt\n"), "{info}");
        let trash = Trash::new(t.path().join("nohome/Trash"), Volumes::Only(vec![canon_top.clone()]));
        let listed = trash.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].original_path.as_deref(), Some(canon_top.join("docs/r.txt").as_path()));
        assert_eq!(trash.item_count(), 1);
    }

    #[test]
    fn long_names_fit() {
        let long = OsString::from("x".repeat(250) + ".txt");
        let c = trash_name_candidate(&long, 3, false);
        assert!(c.len() + INFO_EXT.len() <= NAME_MAX);
        assert!(c.to_string_lossy().ends_with(" 3.txt"));
    }
}
