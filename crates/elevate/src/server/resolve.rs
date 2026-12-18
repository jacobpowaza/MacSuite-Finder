//! Opening paths without following symbolic links anywhere, and errno → [`ErrorInfo`].

use std::ffi::{OsStr, OsString};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, ResolveFlags, Stat};
use rustix::io::Errno;

use crate::protocol::{ErrorCode, ErrorInfo};

/// Force the component-by-component `O_NOFOLLOW` walk (tests; set when `openat2` is missing).
pub(crate) static FORCE_WALK: AtomicBool = AtomicBool::new(false);

/// Map an errno about `path` to a typed error with a Finder-style message.
pub(crate) fn err(e: Errno, path: &Path) -> ErrorInfo {
    let code = match e {
        Errno::LOOP => ErrorCode::SymlinkInPath,
        Errno::NOENT => ErrorCode::NotFound,
        Errno::EXIST | Errno::NOTEMPTY => ErrorCode::AlreadyExists,
        Errno::NOTDIR => ErrorCode::NotADirectory,
        Errno::ACCESS | Errno::PERM => ErrorCode::PermissionDenied,
        Errno::ROFS => ErrorCode::ReadOnly,
        Errno::NOSPC | Errno::DQUOT => ErrorCode::NoSpace,
        Errno::BUSY | Errno::TXTBSY => ErrorCode::Busy,
        Errno::XDEV => ErrorCode::MountPoint,
        Errno::OPNOTSUPP => ErrorCode::Unsupported,
        Errno::NAMETOOLONG => ErrorCode::InvalidName,
        _ => ErrorCode::Io,
    };
    ErrorInfo::for_path(code, path).with_detail(std::io::Error::from(e).to_string())
}

const DIR_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW);

/// Open the directory `path` (absolute, normalized) for reading and as a `*at` anchor,
/// refusing symbolic links in every component, including the last.
pub(crate) fn open_dir(path: &Path) -> Result<OwnedFd, ErrorInfo> {
    if !FORCE_WALK.load(Ordering::Relaxed) {
        match rustix::fs::openat2(
            CWD,
            path,
            DIR_FLAGS,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        ) {
            Ok(fd) => return Ok(fd),
            // Kernel before 5.6, or a seccomp filter that rejects the syscall.
            Err(Errno::NOTDIR) => return walk(path),
            Err(Errno::NOSYS) | Err(Errno::PERM) => FORCE_WALK.store(true, Ordering::Relaxed),
            Err(e) => return Err(err(e, path)),
        }
    }
    walk(path)
}

/// The portable fallback: open `/`, then each component with `O_NOFOLLOW | O_DIRECTORY`.
pub(crate) fn walk(path: &Path) -> Result<OwnedFd, ErrorInfo> {
    let mut fd = rustix::fs::openat(CWD, "/", DIR_FLAGS, Mode::empty())
        .map_err(|e| err(e, Path::new("/")))?;
    for c in path.components() {
        match c {
            Component::RootDir => {}
            Component::Normal(n) => {
                fd = rustix::fs::openat(&fd, n, DIR_FLAGS, Mode::empty()).map_err(|e| {
                    // Linux can return ENOTDIR for a link opened with O_DIRECTORY.
                    // lstat here only refines the message. We never retry following the link.
                    if e == Errno::NOTDIR
                        && lstat_at(fd.as_fd(), n, path)
                            .is_ok_and(|s| file_type(&s) == FileType::Symlink)
                    {
                        err(Errno::LOOP, path)
                    } else {
                        err(e, path)
                    }
                })?;
            }
            _ => return Err(ErrorInfo::for_path(ErrorCode::InvalidPath, path)),
        }
    }
    Ok(fd)
}

/// Open the parent of `path` (see [`open_dir`]) and return it with the final name.
pub(crate) fn open_parent(path: &Path) -> Result<(OwnedFd, OsString), ErrorInfo> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(ErrorInfo::for_path(ErrorCode::InvalidPath, path));
    };
    Ok((open_dir(parent)?, name.to_os_string()))
}

/// `lstat` relative to a directory.
pub(crate) fn lstat_at(dir: BorrowedFd<'_>, name: &OsStr, path: &Path) -> Result<Stat, ErrorInfo> {
    rustix::fs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).map_err(|e| err(e, path))
}

pub(crate) fn file_type(st: &Stat) -> FileType {
    FileType::from_raw_mode(st.st_mode)
}

/// Open a child directory for reading, verifying it is the same inode as `expect` (so a
/// directory swapped for another between `lstat` and `open` is noticed).
pub(crate) fn open_child_dir(
    dir: BorrowedFd<'_>,
    name: &OsStr,
    expect: &Stat,
    path: &Path,
) -> Result<OwnedFd, ErrorInfo> {
    // A bind mount can have the same device number as its parent. Never
    // recurse into a mounted tree, including during partial-copy cleanup.
    let fd = match rustix::fs::openat2(
        dir,
        name,
        DIR_FLAGS,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => fd,
        Err(Errno::NOSYS | Errno::PERM) => {
            let fd = rustix::fs::openat(dir, name, DIR_FLAGS, Mode::empty())
                .map_err(|e| err(e, path))?;
            let mount = |fd: BorrowedFd<'_>| {
                use rustix::fs::{StatxFlags, statx};
                statx(fd, "", AtFlags::EMPTY_PATH, StatxFlags::MNT_ID)
                    .ok()
                    .filter(|s| s.stx_mask & StatxFlags::MNT_ID.bits() != 0)
                    .map(|s| s.stx_mnt_id)
                    .ok_or_else(|| {
                        ErrorInfo::for_path(ErrorCode::Unsupported, path)
                            .with_detail("Cannot verify mount boundaries.")
                    })
            };
            if mount(dir)? != mount(fd.as_fd())? {
                return Err(ErrorInfo::for_path(ErrorCode::MountPoint, path));
            }
            fd
        }
        Err(e) => return Err(err(e, path)),
    };
    same_inode(fd.as_fd(), expect, path)?;
    Ok(fd)
}

pub(crate) fn same_inode(fd: BorrowedFd<'_>, expect: &Stat, path: &Path) -> Result<(), ErrorInfo> {
    let st = rustix::fs::fstat(fd).map_err(|e| err(e, path))?;
    if st.st_ino != expect.st_ino || st.st_dev != expect.st_dev {
        return Err(ErrorInfo::for_path(ErrorCode::SymlinkInPath, path)
            .with_detail("the item changed while it was being opened"));
    }
    Ok(())
}

/// The names in a directory (without `.` and `..`), sorted bytewise.
pub(crate) fn list_dir(dir: BorrowedFd<'_>, path: &Path) -> Result<Vec<OsString>, ErrorInfo> {
    let mut d = rustix::fs::Dir::read_from(dir).map_err(|e| err(e, path))?;
    let mut out = Vec::new();
    while let Some(ent) = d.read() {
        let ent = ent.map_err(|e| err(e, path))?;
        let n = ent.file_name().to_bytes();
        if n == b"." || n == b".." {
            continue;
        }
        out.push(OsStr::from_bytes(n).to_os_string());
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_resolvers_refuse_symlinks() {
        let t = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(t.path()).unwrap();
        std::fs::create_dir(base.join("real")).unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("link")).unwrap();
        // openat2 when available, else it falls back by itself.
        assert!(open_dir(&base.join("real")).is_ok());
        assert_eq!(
            open_dir(&base.join("link")).unwrap_err().code,
            ErrorCode::SymlinkInPath
        );
        // The O_NOFOLLOW walk.
        assert!(walk(&base.join("real")).is_ok());
        assert_eq!(
            walk(&base.join("link")).unwrap_err().code,
            ErrorCode::SymlinkInPath
        );
        std::fs::create_dir(base.join("real/sub")).unwrap();
        assert_eq!(
            walk(&base.join("link/sub")).unwrap_err().code,
            ErrorCode::SymlinkInPath
        );
        assert_eq!(
            walk(&base.join("missing")).unwrap_err().code,
            ErrorCode::NotFound
        );
        std::fs::write(base.join("file"), b"x").unwrap();
        assert_eq!(
            walk(&base.join("file")).unwrap_err().code,
            ErrorCode::NotADirectory
        );
    }
}
