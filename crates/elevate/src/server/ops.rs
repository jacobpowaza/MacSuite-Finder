//! The operations, all performed relative to directory file descriptors opened without
//! following symbolic links. Nothing here ever replaces an existing item.

use std::ffi::OsStr;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use rustix::fs::{
    AtFlags, FileType, Gid, Mode, OFlags, RenameFlags, Stat, Timespec, Timestamps, Uid,
};
use rustix::io::Errno;

use super::resolve::{
    err, file_type, list_dir, lstat_at, open_child_dir, open_dir, open_parent, same_inode,
};
use crate::protocol::{ErrorCode, ErrorInfo, Event, Op, Progress};

/// Deepest folder nesting the helper follows (guards against bind-mount loops).
const MAX_DEPTH: usize = 512;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

/// Running state: cancellation, progress reporting and the list of created items.
pub(crate) struct Ctx<'a> {
    pub cancel: &'a AtomicBool,
    pub emit: &'a mut dyn FnMut(&Event) -> bool,
    pub progress: Progress,
    last: Option<Instant>,
    pub created: Vec<PathBuf>,
    /// `(dev, ino)` of the top-level item the current copy created, for cleanup on failure.
    top_created: Option<(u64, u64)>,
}

impl<'a> Ctx<'a> {
    pub fn new(cancel: &'a AtomicBool, emit: &'a mut dyn FnMut(&Event) -> bool) -> Ctx<'a> {
        Ctx {
            cancel,
            emit,
            progress: Progress::default(),
            last: None,
            created: Vec::new(),
            top_created: None,
        }
    }

    fn check(&self) -> Result<(), ErrorInfo> {
        if self.cancel.load(Ordering::Relaxed) {
            Err(ErrorInfo::plain(ErrorCode::Cancelled))
        } else {
            Ok(())
        }
    }

    /// Report progress at most every 100 ms (or when `force`).
    pub fn report(&mut self, current: Option<&Path>, force: bool) {
        if !force && self.last.is_some_and(|t| t.elapsed() < PROGRESS_INTERVAL) {
            return;
        }
        self.last = Some(Instant::now());
        self.progress.current = current.map(Path::to_path_buf);
        if !(self.emit)(&Event::Progress(self.progress.clone())) {
            // Nobody is listening any more: stop at the next safe point.
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn item_done(&mut self, path: &Path) {
        self.progress.items_done += 1;
        self.report(Some(path), false);
    }
}

fn uid(u: u32) -> Uid {
    Uid::from_raw(u)
}

fn gid(g: u32) -> Gid {
    Gid::from_raw(g)
}

/// `(items, bytes)` of a tree, without following links. With `same_dev`, a nested mount point
/// is an error (deleting or moving across volumes is refused before anything changes).
fn scan(
    ctx: &Ctx,
    dir: BorrowedFd<'_>,
    name: &OsStr,
    path: &Path,
    st: &Stat,
    same_dev: Option<u64>,
    depth: usize,
) -> Result<(u64, u64), ErrorInfo> {
    ctx.check()?;
    if let Some(dev) = same_dev
        && st.st_dev != dev
    {
        return Err(ErrorInfo::for_path(ErrorCode::MountPoint, path));
    }
    match file_type(st) {
        FileType::Directory => {
            if depth > MAX_DEPTH {
                return Err(ErrorInfo::for_path(ErrorCode::Io, path)
                    .with_detail("folders nested too deeply"));
            }
            let fd = open_child_dir(dir, name, st, path)?;
            let mut items = 1;
            let mut bytes = 0;
            for n in list_dir(fd.as_fd(), path)? {
                let p = path.join(&n);
                let cst = lstat_at(fd.as_fd(), &n, &p)?;
                let (i, b) = scan(ctx, fd.as_fd(), &n, &p, &cst, same_dev, depth + 1)?;
                items += i;
                bytes += b;
            }
            Ok((items, bytes))
        }
        FileType::RegularFile => Ok((1, st.st_size as u64)),
        _ => Ok((1, 0)),
    }
}

// ---------------------------------------------------------------------------------------------
// Metadata

/// New items belong to the owner and group of the destination folder.
struct Owner(u32, u32);

/// `chmod` that never follows a symbolic link: opens the item with `O_PATH | O_NOFOLLOW`,
/// refuses links, then changes the mode through the descriptor.
fn chmod_nofollow(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    mode: u32,
    path: &Path,
) -> Result<(), ErrorInfo> {
    let fd = rustix::fs::openat(
        dir,
        name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| err(e, path))?;
    let st = rustix::fs::fstat(&fd).map_err(|e| err(e, path))?;
    if file_type(&st) == FileType::Symlink {
        return Err(ErrorInfo::for_path(ErrorCode::Unsupported, path)
            .with_detail("permissions of a symbolic link can’t be changed"));
    }
    chmod_fd(fd.as_fd(), mode).map_err(|e| err(e, path))
}

/// Change the mode of an `O_PATH` descriptor: `fchmodat2(fd, "", AT_EMPTY_PATH)` (Linux 6.6+),
/// else through its `/proc/self/fd` link.
fn chmod_fd(fd: BorrowedFd<'_>, mode: u32) -> rustix::io::Result<()> {
    // Avoid hard-coding syscall numbers across architectures.
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: plain syscall with a valid fd and a NUL-terminated empty path.
        let r = unsafe {
            libc::syscall(
                libc::SYS_fchmodat2,
                fd.as_raw_fd(),
                c"".as_ptr(),
                mode as libc::c_uint,
                libc::AT_EMPTY_PATH,
            )
        };
        if r == 0 {
            return Ok(());
        }
        let e =
            Errno::from_raw_os_error(std::io::Error::last_os_error().raw_os_error().unwrap_or(0));
        if !matches!(e, Errno::NOSYS | Errno::INVAL) {
            return Err(e);
        }
    }
    rustix::fs::chmod(
        format!("/proc/self/fd/{}", fd.as_raw_fd()),
        Mode::from_raw_mode(mode),
    )
}

/// Copy extended attributes between two open files (best effort).
fn copy_xattrs(src: BorrowedFd<'_>, dst: BorrowedFd<'_>) {
    let Ok(n) = rustix::fs::flistxattr_query(src) else {
        return;
    };
    if n == 0 {
        return;
    }
    let mut names = vec![0u8; n];
    let Ok(n) = rustix::fs::flistxattr(src, &mut names[..]) else {
        return;
    };
    for name in names[..n].split(|&b| b == 0).filter(|n| !n.is_empty()) {
        // Security labels, ACLs and capabilities belong to the destination.
        if !name.starts_with(b"user.") {
            continue;
        }
        let name = OsStr::from_bytes(name);
        let Ok(len) = rustix::fs::fgetxattr_query(src, name) else {
            continue;
        };
        let mut v = vec![0u8; len];
        if let Ok(len) = rustix::fs::fgetxattr(src, name, &mut v[..]) {
            let _ = rustix::fs::fsetxattr(dst, name, &v[..len], rustix::fs::XattrFlags::empty());
        }
    }
}

fn times_of(st: &Stat) -> Timestamps {
    Timestamps {
        last_access: Timespec {
            tv_sec: st.st_atime as _,
            tv_nsec: st.st_atime_nsec as _,
        },
        last_modification: Timespec {
            tv_sec: st.st_mtime as _,
            tv_nsec: st.st_mtime_nsec as _,
        },
    }
}

/// Only ordinary permissions and user metadata travel with a copy. The caller
/// must learn if ownership could not be set as promised.
fn finish_fd(
    src: BorrowedFd<'_>,
    dst: BorrowedFd<'_>,
    st: &Stat,
    owner: &Owner,
    path: &Path,
) -> Result<(), ErrorInfo> {
    rustix::fs::fchown(dst, Some(uid(owner.0)), Some(gid(owner.1))).map_err(|e| err(e, path))?;
    rustix::fs::fchmod(dst, Mode::from_raw_mode(st.st_mode & 0o777)).map_err(|e| err(e, path))?;
    copy_xattrs(src, dst);
    let _ = rustix::fs::futimens(dst, &times_of(st));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Copy

fn copy_data(
    ctx: &mut Ctx,
    src: BorrowedFd<'_>,
    dst: BorrowedFd<'_>,
    path: &Path,
) -> Result<(), ErrorInfo> {
    let mut copied: u64 = 0;
    let mut use_cfr = true;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        ctx.check()?;
        let n = if use_cfr {
            match rustix::fs::copy_file_range(src, None, dst, None, 8 << 20) {
                Ok(n) => n,
                // Not supported between these files: fall back before anything was copied.
                Err(Errno::XDEV | Errno::NOSYS | Errno::INVAL | Errno::OPNOTSUPP | Errno::BADF)
                    if copied == 0 =>
                {
                    use_cfr = false;
                    continue;
                }
                Err(Errno::INTR) => continue,
                Err(e) => return Err(err(e, path)),
            }
        } else {
            if buf.is_empty() {
                buf = vec![0u8; 1 << 20];
            }
            let n = match rustix::io::read(src, &mut buf[..]) {
                Ok(n) => n,
                Err(Errno::INTR) => continue,
                Err(e) => return Err(err(e, path)),
            };
            let mut off = 0;
            while off < n {
                match rustix::io::write(dst, &buf[off..n]) {
                    Ok(0) => {
                        return Err(ErrorInfo::for_path(ErrorCode::Io, path)
                            .with_detail("The write made no progress."));
                    }
                    Ok(w) => off += w,
                    Err(Errno::INTR) => {}
                    Err(e) => return Err(err(e, path)),
                }
            }
            n
        };
        if n == 0 {
            return Ok(());
        }
        copied += n as u64;
        ctx.progress.bytes_done += n as u64;
        ctx.report(Some(path), false);
    }
}

fn note_created(ctx: &mut Ctx, depth: usize, dir: BorrowedFd<'_>, name: &OsStr) {
    if depth == 0 {
        ctx.top_created = rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)
            .ok()
            .map(|s| (s.st_dev, s.st_ino));
    }
}

/// Copy `src_dir/name` to `dst_dir/name` (which must not exist), recursively.
#[allow(clippy::too_many_arguments)]
fn copy_item(
    ctx: &mut Ctx,
    src_dir: BorrowedFd<'_>,
    name: &OsStr,
    src_path: &Path,
    dst_dir: BorrowedFd<'_>,
    dst_path: &Path,
    owner: &Owner,
    depth: usize,
) -> Result<(), ErrorInfo> {
    ctx.check()?;
    if depth > MAX_DEPTH {
        return Err(
            ErrorInfo::for_path(ErrorCode::Io, src_path).with_detail("folders nested too deeply")
        );
    }
    let st = lstat_at(src_dir, name, src_path)?;
    match file_type(&st) {
        FileType::Directory => {
            rustix::fs::mkdirat(dst_dir, name, Mode::from_raw_mode(0o700))
                .map_err(|e| err(e, dst_path))?;
            note_created(ctx, depth, dst_dir, name);
            let made = rustix::fs::statat(dst_dir, name, AtFlags::SYMLINK_NOFOLLOW)
                .map_err(|e| err(e, dst_path))?;
            let d = open_child_dir(dst_dir, name, &made, dst_path)?;
            let s = open_child_dir(src_dir, name, &st, src_path)?;
            for n in list_dir(s.as_fd(), src_path)? {
                copy_item(
                    ctx,
                    s.as_fd(),
                    &n,
                    &src_path.join(&n),
                    d.as_fd(),
                    &dst_path.join(&n),
                    owner,
                    depth + 1,
                )?;
            }
            finish_fd(s.as_fd(), d.as_fd(), &st, owner, dst_path)?;
        }
        FileType::RegularFile => {
            let s = rustix::fs::openat(
                src_dir,
                name,
                OFlags::RDONLY
                    | OFlags::NOFOLLOW
                    | OFlags::NONBLOCK
                    | OFlags::NOCTTY
                    | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| err(e, src_path))?;
            same_inode(s.as_fd(), &st, src_path)?;
            let d = rustix::fs::openat(
                dst_dir,
                name,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::from_raw_mode(0o600),
            )
            .map_err(|e| err(e, dst_path))?;
            note_created(ctx, depth, dst_dir, name);
            copy_data(ctx, s.as_fd(), d.as_fd(), src_path)?;
            finish_fd(s.as_fd(), d.as_fd(), &st, owner, dst_path)?;
        }
        FileType::Symlink => {
            let target =
                rustix::fs::readlinkat(src_dir, name, Vec::new()).map_err(|e| err(e, src_path))?;
            rustix::fs::symlinkat(target.as_c_str(), dst_dir, name)
                .map_err(|e| err(e, dst_path))?;
            note_created(ctx, depth, dst_dir, name);
            let fd = rustix::fs::openat(
                dst_dir,
                name,
                OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            )
            .map_err(|e| err(e, dst_path))?;
            let made = rustix::fs::fstat(&fd).map_err(|e| err(e, dst_path))?;
            if file_type(&made) != FileType::Symlink {
                return Err(ErrorInfo::for_path(ErrorCode::Busy, dst_path));
            }
            rustix::fs::chownat(
                &fd,
                "",
                Some(uid(owner.0)),
                Some(gid(owner.1)),
                AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
            )
            .map_err(|e| err(e, dst_path))?;
        }
        _ => return Err(ErrorInfo::for_path(ErrorCode::Unsupported, src_path)),
    }
    ctx.item_done(src_path);
    Ok(())
}

/// Remove a partial copy that this helper created (best effort; only the very item it
/// created, identified by device and inode).
fn remove_partial(ctx: &mut Ctx, dir: BorrowedFd<'_>, name: &OsStr, path: &Path) {
    let Some(made) = ctx.top_created.take() else {
        return;
    };
    let was = ctx.cancel.swap(false, Ordering::Relaxed);
    if let Ok(st) = lstat_at(dir, name, path)
        && (st.st_dev, st.st_ino) == made
    {
        let _ = delete_tree(ctx, dir, name, path, &st, st.st_dev, 0);
    }
    ctx.cancel.store(was, Ordering::Relaxed);
}

fn copy_top(
    ctx: &mut Ctx,
    src: &Path,
    dst_fd: BorrowedFd<'_>,
    dest_dir: &Path,
    owner: &Owner,
) -> Result<PathBuf, ErrorInfo> {
    let (sp, name) = open_parent(src)?;
    let dst_path = dest_dir.join(&name);
    let items_before = ctx.progress.items_done;
    ctx.top_created = None;
    match copy_item(ctx, sp.as_fd(), &name, src, dst_fd, &dst_path, owner, 0) {
        Ok(()) => {
            ctx.top_created = None;
            Ok(dst_path)
        }
        Err(e) => {
            remove_partial(ctx, dst_fd, &name, &dst_path);
            ctx.progress.items_done = items_before;
            Err(e)
        }
    }
}

/// Fail early, before copying anything, when a destination name is taken (or repeated).
fn precheck_names(
    srcs: &[PathBuf],
    dst_fd: BorrowedFd<'_>,
    dest_dir: &Path,
) -> Result<(), ErrorInfo> {
    let mut seen = std::collections::HashSet::new();
    for s in srcs {
        let Some(name) = s.file_name() else {
            return Err(ErrorInfo::for_path(ErrorCode::InvalidPath, s));
        };
        let dp = dest_dir.join(name);
        if !seen.insert(name.to_os_string()) {
            return Err(ErrorInfo::for_path(ErrorCode::AlreadyExists, &dp));
        }
        match rustix::fs::statat(dst_fd, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(_) => return Err(ErrorInfo::for_path(ErrorCode::AlreadyExists, &dp)),
            Err(Errno::NOENT) => {}
            Err(e) => return Err(err(e, &dp)),
        }
    }
    Ok(())
}

fn copy(ctx: &mut Ctx, srcs: &[PathBuf], dest_dir: &Path) -> Result<(), ErrorInfo> {
    let dst = open_dir(dest_dir)?;
    let dst_st = rustix::fs::fstat(&dst).map_err(|e| err(e, dest_dir))?;
    precheck_names(srcs, dst.as_fd(), dest_dir)?;
    for s in srcs {
        let (sp, name) = open_parent(s)?;
        let st = lstat_at(sp.as_fd(), &name, s)?;
        // Into itself, also through bind mounts or hard-linked paths the prefix test misses.
        if file_type(&st) == FileType::Directory
            && (st.st_ino, st.st_dev) == (dst_st.st_ino, dst_st.st_dev)
        {
            return Err(ErrorInfo::for_path(ErrorCode::IntoItself, s));
        }
        let (i, b) = scan(ctx, sp.as_fd(), &name, s, &st, None, 0)?;
        ctx.progress.items_total += i;
        ctx.progress.bytes_total += b;
    }
    ctx.report(None, true);
    let owner = Owner(dst_st.st_uid, dst_st.st_gid);
    for s in srcs {
        let p = copy_top(ctx, s, dst.as_fd(), dest_dir, &owner)?;
        ctx.created.push(p);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Delete

fn delete_tree(
    ctx: &mut Ctx,
    dir: BorrowedFd<'_>,
    name: &OsStr,
    path: &Path,
    st: &Stat,
    dev: u64,
    depth: usize,
) -> Result<(), ErrorInfo> {
    ctx.check()?;
    if st.st_dev != dev {
        return Err(ErrorInfo::for_path(ErrorCode::MountPoint, path));
    }
    if file_type(st) == FileType::Directory {
        if depth > MAX_DEPTH {
            return Err(
                ErrorInfo::for_path(ErrorCode::Io, path).with_detail("folders nested too deeply")
            );
        }
        let fd = open_child_dir(dir, name, st, path)?;
        for n in list_dir(fd.as_fd(), path)? {
            let p = path.join(&n);
            let cst = lstat_at(fd.as_fd(), &n, &p)?;
            delete_tree(ctx, fd.as_fd(), &n, &p, &cst, dev, depth + 1)?;
        }
        rustix::fs::unlinkat(dir, name, AtFlags::REMOVEDIR).map_err(|e| err(e, path))?;
    } else {
        rustix::fs::unlinkat(dir, name, AtFlags::empty()).map_err(|e| err(e, path))?;
    }
    ctx.item_done(path);
    Ok(())
}

/// Refuse items that are themselves mount points (their parent is on another device).
fn check_not_mount_point(parent: BorrowedFd<'_>, st: &Stat, path: &Path) -> Result<(), ErrorInfo> {
    let pst = rustix::fs::fstat(parent).map_err(|e| err(e, path))?;
    if file_type(st) == FileType::Directory && pst.st_dev != st.st_dev {
        return Err(ErrorInfo::for_path(ErrorCode::MountPoint, path));
    }
    Ok(())
}

fn delete(ctx: &mut Ctx, paths: &[PathBuf]) -> Result<(), ErrorInfo> {
    let mut targets = Vec::new();
    for p in paths {
        let (pp, name) = open_parent(p)?;
        let st = lstat_at(pp.as_fd(), &name, p)?;
        check_not_mount_point(pp.as_fd(), &st, p)?;
        let (i, b) = scan(ctx, pp.as_fd(), &name, p, &st, Some(st.st_dev), 0)?;
        ctx.progress.items_total += i;
        ctx.progress.bytes_total += b;
        targets.push((p, pp, name, st));
    }
    ctx.report(None, true);
    for (p, pp, name, st) in targets {
        delete_tree(ctx, pp.as_fd(), &name, p, &st, st.st_dev, 0)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Move and rename

/// A plain rename after an existence check can replace a file that appeared
/// between syscalls. Decline the operation when atomic no-replace is unavailable.
fn rename_noreplace(
    from_dir: BorrowedFd<'_>,
    from: &OsStr,
    to_dir: BorrowedFd<'_>,
    to: &OsStr,
) -> Result<(), Errno> {
    match rustix::fs::renameat_with(from_dir, from, to_dir, to, RenameFlags::NOREPLACE) {
        Err(Errno::INVAL | Errno::NOSYS | Errno::XDEV) => Err(Errno::OPNOTSUPP),
        result => result,
    }
}

fn move_items(ctx: &mut Ctx, srcs: &[PathBuf], dest_dir: &Path) -> Result<(), ErrorInfo> {
    let dst = open_dir(dest_dir)?;
    let dst_st = rustix::fs::fstat(&dst).map_err(|e| err(e, dest_dir))?;
    precheck_names(srcs, dst.as_fd(), dest_dir)?;
    ctx.progress.items_total = srcs.len() as u64;
    ctx.report(None, true);
    for s in srcs {
        ctx.check()?;
        let (sp, name) = open_parent(s)?;
        let st = lstat_at(sp.as_fd(), &name, s)?;
        check_not_mount_point(sp.as_fd(), &st, s)?;
        if file_type(&st) == FileType::Directory
            && (st.st_ino, st.st_dev) == (dst_st.st_ino, dst_st.st_dev)
        {
            return Err(ErrorInfo::for_path(ErrorCode::IntoItself, s));
        }
        let to = dest_dir.join(&name);
        match rename_noreplace(sp.as_fd(), &name, dst.as_fd(), &name) {
            Ok(()) => {
                ctx.created.push(to.clone());
                ctx.item_done(&to);
            }
            // Cross-volume copy + recursive removal cannot guarantee that
            // newly added files in the source tree were actually copied.
            Err(e) => {
                return Err(err(
                    e,
                    if e == Errno::EXIST || e == Errno::NOTEMPTY {
                        &to
                    } else {
                        s
                    },
                ));
            }
        }
    }
    Ok(())
}

fn rename(ctx: &mut Ctx, path: &Path, new_name: &OsStr) -> Result<(), ErrorInfo> {
    let (pp, name) = open_parent(path)?;
    let st = lstat_at(pp.as_fd(), &name, path)?;
    check_not_mount_point(pp.as_fd(), &st, path)?;
    let to = path.with_file_name(new_name);
    if name == new_name {
        return Err(ErrorInfo::for_path(ErrorCode::AlreadyExists, &to));
    }
    rename_noreplace(pp.as_fd(), &name, pp.as_fd(), new_name).map_err(|e| {
        err(
            e,
            if e == Errno::EXIST || e == Errno::NOTEMPTY {
                &to
            } else {
                path
            },
        )
    })?;
    ctx.created.push(to);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// New folder, permissions, owner

fn make_dir(ctx: &mut Ctx, parent: &Path, name: &OsStr) -> Result<(), ErrorInfo> {
    let pd = open_dir(parent)?;
    let pst = rustix::fs::fstat(&pd).map_err(|e| err(e, parent))?;
    let path = parent.join(name);
    rustix::fs::mkdirat(&pd, name, Mode::from_raw_mode(0o700)).map_err(|e| err(e, &path))?;
    let made = lstat_at(pd.as_fd(), name, &path)?;
    let d = open_child_dir(pd.as_fd(), name, &made, &path)?;
    rustix::fs::fchown(&d, Some(uid(pst.st_uid)), Some(gid(pst.st_gid)))
        .map_err(|e| err(e, &path))?;
    rustix::fs::fchmod(&d, Mode::from_raw_mode(0o755)).map_err(|e| err(e, &path))?;
    ctx.created.push(path);
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), ErrorInfo> {
    let (pp, name) = open_parent(path)?;
    chmod_nofollow(pp.as_fd(), &name, mode, path)
}

fn set_owner(path: &Path, u: Option<u32>, g: Option<u32>) -> Result<(), ErrorInfo> {
    let (pp, name) = open_parent(path)?;
    let fd: OwnedFd = rustix::fs::openat(
        &pp,
        &name,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| err(e, path))?;
    rustix::fs::chownat(
        &fd,
        "",
        u.map(uid),
        g.map(gid),
        AtFlags::EMPTY_PATH | AtFlags::SYMLINK_NOFOLLOW,
    )
    .map_err(|e| err(e, path))
}

/// Run one validated operation.
pub(crate) fn execute(ctx: &mut Ctx, op: &Op) -> Result<(), ErrorInfo> {
    ctx.check()?;
    match op {
        Op::Copy { srcs, dest_dir } => copy(ctx, srcs, dest_dir),
        Op::Move { srcs, dest_dir } => move_items(ctx, srcs, dest_dir),
        Op::Rename { path, new_name } => rename(ctx, path, new_name),
        Op::Delete { paths } => delete(ctx, paths),
        Op::MakeDir { parent, name } => make_dir(ctx, parent, name),
        Op::SetMode { path, mode } => set_mode(path, *mode),
        Op::SetOwner { path, uid, gid } => set_owner(path, *uid, *gid),
    }
}
