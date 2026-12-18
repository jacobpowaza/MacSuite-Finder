//! A private cache of items extracted from archives, for Quick Look and Open.
//!
//! Layout: `$XDG_CACHE_HOME/macsuite-finder/archive/<archive key>/<item key>/<item name>`,
//! where the archive key is an MD5 of the archive's canonical path, device, inode, size and
//! modification time (a changed archive never serves stale items) and the item key an MD5 of
//! the path inside the archive. The item keeps its own name, so apps show the right title. Items are extracted into a hidden
//! temporary folder and renamed into place, so a cached path is always complete. Cached files
//! are made read-only: edits to them would be lost when the cache is cleared.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::error::FsError;
use crate::ops::archive as core;
use crate::ops::names::partial_name;

/// `$XDG_CACHE_HOME/macsuite-finder/archive` (default `~/.cache/macsuite-finder/archive`).
pub fn archive_cache_dir() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        home.join(".cache")
    });
    base.join("macsuite-finder").join("archive")
}

fn cache_key(archive: &Path) -> Result<String, FsError> {
    let canon = std::fs::canonicalize(archive).map_err(|e| FsError::from_io(&e, archive))?;
    let m = std::fs::metadata(&canon).map_err(|e| FsError::from_io(&e, archive))?;
    let mut ctx = md5::Context::new();
    ctx.consume(canon.as_os_str().as_bytes());
    ctx.consume(format!("\0{}:{}:{}:{}.{}", m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec()).as_bytes());
    Ok(format!("{:x}", ctx.finalize()))
}

/// Make extracted files read-only (folders stay writable so the cache can be removed).
fn make_read_only(p: &Path) {
    let Ok(m) = std::fs::symlink_metadata(p) else { return };
    if m.is_dir() {
        if let Ok(rd) = std::fs::read_dir(p) {
            for e in rd.flatten() {
                make_read_only(&e.path());
            }
        }
    } else if m.is_file() {
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(m.mode() & 0o7555));
    }
}

/// Extract `inner` (a path inside `archive`, file or folder) into the archive cache and return
/// its path there. Returns the cached copy at once if it was extracted before. Blocking: call
/// it on a worker thread. Encrypted items fail with
/// [`ErrorCode::PasswordRequired`](crate::ErrorCode::PasswordRequired); use
/// [`extract_to_cache_with`].
pub fn extract_to_cache(archive: &Path, inner: &Path) -> Result<PathBuf, FsError> {
    extract_to_cache_with(archive, inner, None, None)
}

/// [`extract_to_cache`] with a password and a cancel flag.
pub fn extract_to_cache_with(archive: &Path, inner: &Path, password: Option<&str>, cancel: Option<Arc<AtomicBool>>) -> Result<PathBuf, FsError> {
    extract_in(&archive_cache_dir(), archive, inner, password, cancel)
}

/// A unique private extraction root. Drop after all preview workers have exited.
/// Concurrent instances cannot clear each other's open files or reuse decrypted data.
pub struct PreviewCache(PathBuf);

impl PreviewCache {
    pub fn new() -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        let root = archive_cache_dir();
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&root)?;
        let metadata = std::fs::symlink_metadata(&root)?;
        // SAFETY: geteuid takes no arguments and has no preconditions.
        if !metadata.is_dir() || metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "The archive cache is not private."));
        }
        let path = partial_name(&root, std::ffi::OsStr::new("preview"));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Self(path))
    }

    pub fn extract(&self, archive: &Path, inner: &Path, password: Option<&str>, cancel: Option<Arc<AtomicBool>>) -> Result<PathBuf, FsError> {
        extract_in(&self.0, archive, inner, password, cancel)
    }
}

impl Drop for PreviewCache {
    fn drop(&mut self) {
        if let Err(e) = crate::ops::fileops_remove_tree_quiet(&self.0) {
            log::warn!("Cannot clear archive previews: {e}");
        }
    }
}

fn extract_in(root: &Path, archive: &Path, inner: &Path, password: Option<&str>, cancel: Option<Arc<AtomicBool>>) -> Result<PathBuf, FsError> {
    let sel = core::normalize_selection(archive, std::slice::from_ref(&inner.to_path_buf()))?;
    let inner = &sel[0];
    let dir = root.join(cache_key(archive)?);
    // One folder per extracted item, so a folder that exists is always complete.
    let item_key = format!("{:x}", md5::compute(inner.as_os_str().as_bytes()));
    let fin = dir.join(&item_key[..16]).join(inner.file_name().unwrap_or(inner.as_os_str()));
    if std::fs::symlink_metadata(&fin).is_ok() {
        return Ok(fin);
    }
    std::fs::create_dir_all(&dir).map_err(|e| FsError::from_io(&e, &dir))?;
    for d in [root, dir.as_path()] {
        let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
    }
    let tmp = partial_name(&dir, std::ffi::OsStr::new("extract"));
    std::fs::create_dir(&tmp).map_err(|e| FsError::from_io(&e, &tmp))?;
    let r = (|| {
        core::extract_sync(archive, inner, &tmp, password, cancel)?;
        let got = tmp.join(inner);
        make_read_only(&got);
        if let Some(parent) = fin.parent() {
            std::fs::create_dir_all(parent).map_err(|e| FsError::from_io(&e, parent))?;
        }
        match crate::ops::fileops_rename_noreplace(&got, &fin) {
            Ok(()) => Ok(()),
            // Someone else extracted it meanwhile: use theirs.
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            Err(e) => Err(FsError::from_io(&e, &fin)),
        }
    })();
    let _ = crate::ops::fileops_remove_tree_quiet(&tmp);
    r.map(|()| fin)
}

/// Remove everything in the archive cache (call on exit). A missing cache is not an error.
pub fn clear_archive_cache() -> Result<(), FsError> {
    crate::ops::fileops_remove_tree_quiet(&archive_cache_dir())
}
