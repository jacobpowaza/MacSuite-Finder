//! Low-level file primitives: safe renames, the copy engine (reflink → copy_file_range →
//! buffered, sparse aware, metadata preserving), recursive removal and scanning.

use std::ffi::CString;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::control::{Ctx, Halt, R};
use super::file_name;
use super::names::partial_name;
use crate::error::{ErrorCode, FsError, display_name};

/// Copy chunk size (also the cancellation granularity).
pub(crate) const CHUNK: usize = 1 << 20;

fn cstr(p: &Path) -> std::io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(|_| std::io::Error::from(ErrorKind::InvalidInput))
}

pub(crate) fn io_err(e: std::io::Error, p: &Path) -> Halt {
    Halt::Error(FsError::from_io(&e, p))
}

pub(crate) fn lstat(p: &Path) -> Result<Metadata, FsError> {
    std::fs::symlink_metadata(p).map_err(|e| FsError::from_io(&e, p))
}

pub(crate) fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

fn renameat2(from: &Path, to: &Path, flags: libc::c_uint) -> std::io::Result<()> {
    let a = cstr(from)?;
    let b = cstr(to)?;
    // SAFETY: valid NUL-terminated paths; renameat2 has no other memory effects.
    let r = unsafe { libc::syscall(libc::SYS_renameat2, libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), flags) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

fn unsupported_flag(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::ENOTSUP))
}

/// Rename without ever replacing an existing destination (`EEXIST` if it exists).
pub(crate) fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    match renameat2(from, to, libc::RENAME_NOREPLACE) {
        Err(e) if unsupported_flag(&e) => {
            // File systems without RENAME_NOREPLACE: hard link + unlink is atomic for files;
            // directories fall back to check-then-rename.
            let m = std::fs::symlink_metadata(from)?;
            if !m.is_dir() {
                match std::fs::hard_link(from, to) {
                    Ok(()) => return std::fs::remove_file(from),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
                    Err(_) => {}
                }
            }
            if std::fs::symlink_metadata(to).is_ok() {
                return Err(std::io::Error::from(ErrorKind::AlreadyExists));
            }
            std::fs::rename(from, to)
        }
        r => r,
    }
}

/// Put `new` in place of the existing `dst` and delete the old `dst` afterwards. Uses an atomic
/// exchange when the file system supports it; otherwise the old item is first renamed to a
/// temporary sibling (and restored if installing the new one fails).
pub(crate) fn swap_into_place(new: &Path, dst: &Path) -> Result<(), FsError> {
    match renameat2(new, dst, libc::RENAME_EXCHANGE) {
        Ok(()) => {
            // `new` now holds the old item.
            if let Err(e) = remove_tree_quiet(new) {
                log::warn!("could not remove replaced item {}: {}", new.display(), e.message);
            }
            Ok(())
        }
        Err(e) if unsupported_flag(&e) => {
            let parent = dst.parent().unwrap_or(Path::new("."));
            let old = partial_name(parent, &file_name(dst));
            std::fs::rename(dst, &old).map_err(|e| FsError::from_io(&e, dst))?;
            if let Err(e) = std::fs::rename(new, dst) {
                let _ = std::fs::rename(&old, dst);
                return Err(FsError::from_io(&e, dst));
            }
            if let Err(e) = remove_tree_quiet(&old) {
                log::warn!("could not remove replaced item {}: {}", old.display(), e.message);
            }
            Ok(())
        }
        Err(e) => Err(FsError::from_io(&e, dst)),
    }
}

/// fsync a directory (makes renames inside it durable). Errors are ignored: not every file
/// system supports it.
pub(crate) fn sync_dir(dir: &Path) {
    if let Ok(f) = File::open(dir) {
        let _ = f.sync_all();
    }
}

/// Total bytes and items under `paths` (symlinks not followed). Checks for cancellation.
pub(crate) fn scan(ctx: &mut Ctx, paths: &[PathBuf]) -> R<(u64, u64)> {
    let mut bytes = 0u64;
    let mut items = 0u64;
    let mut stack: Vec<PathBuf> = paths.to_vec();
    let mut n = 0u32;
    while let Some(p) = stack.pop() {
        n += 1;
        if n.is_multiple_of(256) {
            ctx.checkpoint()?;
        }
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        items += 1;
        if m.is_dir() {
            if let Ok(rd) = std::fs::read_dir(&p) {
                for e in rd.flatten() {
                    stack.push(e.path());
                }
            }
        } else if m.is_file() {
            bytes += m.len();
        }
    }
    Ok((bytes, items))
}

/// Sum of regular file sizes under `p` (for verifying cross-device copies).
pub(crate) fn tree_bytes(p: &Path) -> std::io::Result<(u64, u64)> {
    let m = std::fs::symlink_metadata(p)?;
    if !m.is_dir() {
        return Ok((if m.is_file() { m.len() } else { 0 }, 1));
    }
    let mut bytes = 0;
    let mut items = 1;
    for e in std::fs::read_dir(p)? {
        let (b, i) = tree_bytes(&e?.path())?;
        bytes += b;
        items += i;
    }
    Ok((bytes, items))
}

// ---------------------------------------------------------------------------------------------
// Removal

fn make_writable(dir: &Path) -> bool {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.is_dir() && m.uid() == unsafe { libc::getuid() } => {
            let mode = m.mode() | 0o700;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode & 0o7777)).is_ok()
        }
        _ => false,
    }
}

fn remove_one(p: &Path, is_dir: bool) -> std::io::Result<()> {
    let r = if is_dir { std::fs::remove_dir(p) } else { std::fs::remove_file(p) };
    match r {
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            // A read-only parent folder we own (e.g. unpacked read-only trees): make it
            // writable and try once more.
            if let Some(parent) = p.parent()
                && make_writable(parent)
            {
                return if is_dir { std::fs::remove_dir(p) } else { std::fs::remove_file(p) };
            }
            Err(e)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Remove a file, symlink or folder tree without following symlinks, without progress.
pub(crate) fn remove_tree_quiet(p: &Path) -> Result<(), FsError> {
    let m = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(FsError::from_io(&e, p)),
    };
    if m.is_dir() {
        let rd = match std::fs::read_dir(p) {
            Ok(r) => r,
            Err(e) if e.kind() == ErrorKind::PermissionDenied && make_writable(p) => std::fs::read_dir(p).map_err(|e| FsError::from_io(&e, p))?,
            Err(e) => return Err(FsError::from_io(&e, p)),
        };
        for e in rd {
            let e = e.map_err(|e| FsError::from_io(&e, p))?;
            remove_tree_quiet(&e.path())?;
        }
    }
    remove_one(p, m.is_dir()).map_err(|e| FsError::from_io(&e, p))
}

/// Remove a tree with progress and cancellation; each failing entry goes through the error
/// callback (Retry / Skip / Stop). Returns true if `p` itself was removed.
pub(crate) fn remove_tree(ctx: &mut Ctx, p: &Path) -> R<bool> {
    ctx.checkpoint()?;
    let m = match std::fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(io_err(e, p)),
    };
    let mut all = true;
    if m.is_dir() {
        let entries: Vec<PathBuf> = match ctx.attempt(|_| {
            let rd = match std::fs::read_dir(p) {
                Ok(r) => r,
                Err(e) if e.kind() == ErrorKind::PermissionDenied && make_writable(p) => std::fs::read_dir(p).map_err(|e| io_err(e, p))?,
                Err(e) => return Err(io_err(e, p)),
            };
            Ok(rd.flatten().map(|e| e.path()).collect::<Vec<_>>())
        })? {
            Some(v) => v,
            None => return Ok(false),
        };
        for c in entries {
            let removed = ctx.attempt(|ctx| remove_tree(ctx, &c))?;
            all &= removed == Some(true);
        }
    }
    if !all {
        return Ok(false);
    }
    ctx.set_current(p);
    let r = ctx.attempt(|_| remove_one(p, m.is_dir()).map_err(|e| io_err(e, p)))?;
    if r.is_some() {
        ctx.add_bytes(if m.is_file() { m.len() } else { 0 });
        ctx.item_done();
    }
    Ok(r.is_some())
}

// ---------------------------------------------------------------------------------------------
// Copy engine

/// Copy the data of an open regular file. Tries a reflink, then `copy_file_range`, then a
/// buffered copy; sparse files keep their holes. Reports bytes to `ctx` and checks for
/// cancellation between chunks.
pub(crate) fn copy_data(ctx: &mut Ctx, src: &File, dst: &File, meta: &Metadata, src_path: &Path) -> R<()> {
    let len = meta.len();
    if len == 0 {
        return Ok(());
    }
    // SAFETY: both descriptors are open; FICLONE only reads the source fd number.
    let cloned = unsafe { libc::ioctl(dst.as_raw_fd(), libc::FICLONE as _, src.as_raw_fd()) } == 0;
    if cloned {
        ctx.add_bytes(len);
        return ctx.checkpoint();
    }
    let sparse = meta.blocks() * 512 < len;
    if !sparse {
        return copy_range(ctx, src, dst, 0, len, src_path);
    }
    dst.set_len(len).map_err(|e| io_err(e, src_path))?;
    let fd = src.as_raw_fd();
    let mut pos: i64 = 0;
    let end = len as i64;
    while pos < end {
        // SAFETY: lseek on an open descriptor.
        let data = unsafe { libc::lseek(fd, pos, libc::SEEK_DATA) };
        if data < 0 {
            let e = std::io::Error::last_os_error();
            if e.raw_os_error() == Some(libc::ENXIO) {
                // Only a hole remains.
                ctx.add_bytes((end - pos) as u64);
                break;
            }
            // SEEK_DATA unsupported: copy the rest densely.
            return copy_range(ctx, src, dst, pos as u64, (end - pos) as u64, src_path);
        }
        let hole = unsafe { libc::lseek(fd, data, libc::SEEK_HOLE) };
        let hole = if hole < 0 { end } else { hole.min(end) };
        ctx.add_bytes((data - pos) as u64);
        copy_range(ctx, src, dst, data as u64, (hole - data) as u64, src_path)?;
        pos = hole;
    }
    Ok(())
}

fn copy_range(ctx: &mut Ctx, src: &File, dst: &File, start: u64, len: u64, src_path: &Path) -> R<()> {
    let mut off_in = start as i64;
    let mut off_out = start as i64;
    let end = start + len;
    let mut use_cfr = true;
    while (off_in as u64) < end {
        ctx.checkpoint()?;
        let want = ((end - off_in as u64) as usize).min(CHUNK);
        if use_cfr {
            // SAFETY: valid fds and offset pointers.
            let n = unsafe { libc::copy_file_range(src.as_raw_fd(), &mut off_in, dst.as_raw_fd(), &mut off_out, want, 0) };
            if n > 0 {
                ctx.add_bytes(n as u64);
                continue;
            }
            if n == 0 {
                // Source shrank while copying.
                break;
            }
            let e = std::io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EXDEV) | Some(libc::ENOSYS) | Some(libc::EINVAL) | Some(libc::EOPNOTSUPP) | Some(libc::EBADF) | Some(libc::EPERM) | Some(libc::ETXTBSY) => {
                    use_cfr = false;
                    continue;
                }
                Some(libc::EINTR) => continue,
                _ => return Err(io_err(e, src_path)),
            }
        }
        // Buffered fallback.
        return copy_buffered(ctx, src, dst, off_in as u64, end, src_path);
    }
    Ok(())
}

fn copy_buffered(ctx: &mut Ctx, src: &File, dst: &File, start: u64, end: u64, src_path: &Path) -> R<()> {
    use std::os::unix::fs::FileExt;
    let mut buf = vec![0u8; CHUNK];
    let mut off = start;
    while off < end {
        ctx.checkpoint()?;
        let want = ((end - off) as usize).min(CHUNK);
        let n = match src.read_at(&mut buf[..want], off) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(io_err(e, src_path)),
        };
        dst.write_all_at(&buf[..n], off).map_err(|e| io_err(e, src_path))?;
        off += n as u64;
        ctx.add_bytes(n as u64);
    }
    Ok(())
}

/// Copy extended attributes (tags, comments, ACLs where permitted). Attributes the destination
/// can't store are skipped silently: they can't be preserved there.
pub(crate) fn copy_xattrs(src: &Path, dst: &Path) {
    let Ok(names) = xattr::list(src) else { return };
    for n in names {
        let nb = n.as_bytes();
        if nb.starts_with(b"security.selinux") {
            continue;
        }
        if let Ok(Some(v)) = xattr::get(src, &n)
            && let Err(e) = xattr::set(dst, &n, &v)
        {
            log::debug!("xattr {:?} not copied to {}: {e}", n, dst.display());
        }
    }
}

/// Set access and modification times (nanosecond precision) without following symlinks.
pub(crate) fn set_times(p: &Path, m: &Metadata) -> std::io::Result<()> {
    let c = cstr(p)?;
    let ts = [
        libc::timespec { tv_sec: m.atime() as libc::time_t, tv_nsec: m.atime_nsec() as _ },
        libc::timespec { tv_sec: m.mtime() as libc::time_t, tv_nsec: m.mtime_nsec() as _ },
    ];
    // SAFETY: valid path and a two-element timespec array.
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Set a modification time (seconds) on a path, leaving the access time as now.
pub(crate) fn set_mtime(p: &Path, secs: i64) -> std::io::Result<()> {
    let c = cstr(p)?;
    let ts = [libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT }, libc::timespec { tv_sec: secs as libc::time_t, tv_nsec: 0 }];
    // SAFETY: as above.
    let r = unsafe { libc::utimensat(libc::AT_FDCWD, c.as_ptr(), ts.as_ptr(), libc::AT_SYMLINK_NOFOLLOW) };
    if r == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Permission bits to give a copy: everything except set-user/group-ID (which would be unsafe
/// on a file now owned by the copier).
fn copy_mode(m: &Metadata) -> u32 {
    let mode = m.mode() & 0o7777;
    if m.uid() != unsafe { libc::geteuid() } { mode & !0o6000 } else { mode }
}

/// Copy one regular file to `dst` (which must not exist), preserving metadata, and fsync it.
fn copy_file(ctx: &mut Ctx, src: &Path, dst: &Path) -> R<()> {
    let sf = OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW).open(src).map_err(|e| io_err(e, src))?;
    let meta = sf.metadata().map_err(|e| io_err(e, src))?;
    let df = OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(dst).map_err(|e| io_err(e, dst))?;
    let r = (|| -> R<()> {
        copy_data(ctx, &sf, &df, &meta, src)?;
        df.set_permissions(std::fs::Permissions::from_mode(copy_mode(&meta))).map_err(|e| io_err(e, dst))?;
        copy_xattrs(src, dst);
        df.sync_all().map_err(|e| io_err(e, dst))?;
        set_times(dst, &meta).map_err(|e| io_err(e, dst))?;
        Ok(())
    })();
    if r.is_err() {
        drop(df);
        let _ = std::fs::remove_file(dst);
    }
    r
}

fn mkfifo(p: &Path, mode: u32) -> std::io::Result<()> {
    let c = cstr(p)?;
    // SAFETY: valid path.
    if unsafe { libc::mkfifo(c.as_ptr(), mode as libc::mode_t) } == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// Copy `src` (file, folder tree, symlink or FIFO) to `dst`, which must not exist. Children that
/// fail go through the error callback; a skipped child leaves the rest of the copy intact.
/// Nothing is cleaned up here on failure: callers write into a temporary name and remove it.
pub(crate) fn copy_raw(ctx: &mut Ctx, src: &Path, dst: &Path) -> R<()> {
    ctx.checkpoint()?;
    ctx.set_current(src);
    let m = std::fs::symlink_metadata(src).map_err(|e| io_err(e, src))?;
    let ft = m.file_type();
    if ft.is_symlink() {
        let target = std::fs::read_link(src).map_err(|e| io_err(e, src))?;
        std::os::unix::fs::symlink(&target, dst).map_err(|e| io_err(e, dst))?;
        let _ = set_times(dst, &m);
    } else if ft.is_dir() {
        std::fs::create_dir(dst).map_err(|e| io_err(e, dst))?;
        // Keep the folder writable while filling it.
        let _ = std::fs::set_permissions(dst, std::fs::Permissions::from_mode(0o700));
        let mut children: Vec<PathBuf> = std::fs::read_dir(src).map_err(|e| io_err(e, src))?.flatten().map(|e| e.path()).collect();
        children.sort();
        for c in children {
            let to = dst.join(file_name(&c));
            ctx.attempt(|ctx| {
                let r = copy_raw(ctx, &c, &to);
                if matches!(r, Err(Halt::Error(_))) {
                    let _ = remove_tree_quiet(&to);
                }
                r
            })?;
        }
        copy_xattrs(src, dst);
        std::fs::set_permissions(dst, std::fs::Permissions::from_mode(copy_mode(&m))).map_err(|e| io_err(e, dst))?;
        let _ = set_times(dst, &m);
    } else if ft.is_file() {
        copy_file(ctx, src, dst)?;
    } else if ft.is_fifo() {
        mkfifo(dst, m.mode() & 0o777).map_err(|e| io_err(e, dst))?;
        let _ = set_times(dst, &m);
    } else {
        return Err(Halt::Error(FsError::with_code(
            ErrorCode::NotSupported,
            src,
            format!("“{}” can’t be copied because it is a device or socket.", display_name(src)),
        )));
    }
    ctx.item_done();
    Ok(())
}

/// Copy `src` into a fresh temporary sibling of `dst` and return the temporary path. On error
/// or cancel, the temporary output is removed.
pub(crate) fn copy_to_temp(ctx: &mut Ctx, src: &Path, dst: &Path) -> R<PathBuf> {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let tmp = partial_name(parent, &file_name(dst));
    match copy_raw(ctx, src, &tmp) {
        Ok(()) => Ok(tmp),
        Err(h) => {
            let prev = ctx.current.clone();
            if matches!(h, Halt::Cancelled) {
                ctx.set_phase(super::Phase::Cancelling);
            }
            let _ = remove_tree_quiet(&tmp);
            ctx.current = prev;
            Err(h)
        }
    }
}

/// Copy `src` to `dst` (which must not exist) via a temporary sibling renamed into place
/// without replacing. Returns `Err(AlreadyExists)` (as `Halt::Error`) if `dst` appeared in the
/// meantime.
pub(crate) fn copy_new(ctx: &mut Ctx, src: &Path, dst: &Path) -> R<()> {
    let tmp = copy_to_temp(ctx, src, dst)?;
    if let Err(e) = rename_noreplace(&tmp, dst) {
        let _ = remove_tree_quiet(&tmp);
        return Err(io_err(e, dst));
    }
    Ok(())
}

/// Create a folder with default permissions.
pub(crate) fn mkdir(p: &Path) -> Result<(), FsError> {
    std::fs::create_dir(p).map_err(|e| FsError::from_io(&e, p))
}

/// Write `bytes` to a new file at `dst` atomically (temp sibling + fsync + no-replace rename).
pub(crate) fn write_new_file(dst: &Path, bytes: &[u8], mode: u32) -> Result<(), FsError> {
    let parent = dst.parent().unwrap_or(Path::new("."));
    let tmp = partial_name(parent, &file_name(dst));
    let r = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        rename_noreplace(&tmp, dst)
    })();
    if let Err(e) = r {
        let _ = std::fs::remove_file(&tmp);
        return Err(FsError::from_io(&e, dst));
    }
    Ok(())
}

/// Read up to `max` bytes of a file.
pub(crate) fn read_head(p: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    let mut f = File::open(p)?;
    let mut v = vec![0u8; max];
    let mut n = 0;
    while n < max {
        match f.read(&mut v[n..])? {
            0 => break,
            k => n += k,
        }
    }
    v.truncate(n);
    Ok(v)
}

/// Is `inner` the same as or inside `outer` (comparing canonical paths)?
pub(crate) fn is_within(inner: &Path, outer: &Path) -> bool {
    let (Ok(i), Ok(o)) = (std::fs::canonicalize(inner), std::fs::canonicalize(outer)) else { return false };
    i.starts_with(o)
}

/// Absolute form of a path without resolving symlinks in the final component.
pub(crate) fn absolute(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}
