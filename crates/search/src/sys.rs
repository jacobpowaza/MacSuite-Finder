//! Thin, fast wrappers over Linux system calls used by the crawler and the watchers.
//!
//! Directory listing uses `openat`/`readdir` and `statx` relative to the directory descriptor, which
//! avoids resolving the full path for every entry and gives birth times where the filesystem
//! records them.

use std::ffi::{CStr, CString, OsStr};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// Type of a directory entry (symlinks are never followed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileType {
    Dir,
    File,
    Symlink,
    /// FIFO, socket, block or character device.
    Other,
}

/// Metadata of one entry as read by `statx`.
#[derive(Clone, Debug)]
pub struct RawEntry {
    pub name: Vec<u8>,
    pub ftype: FileType,
    pub size: u64,
    /// Nanoseconds since the Unix epoch (full precision, so that changes within the same second
    /// as a previous scan are still detected).
    pub mtime: i64,
    /// Birth time in seconds, or the change time when the filesystem has no birth time.
    pub btime: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub dev: u64,
}

fn cstring(p: &[u8]) -> io::Result<CString> {
    CString::new(p).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
}

fn ftype_from_mode(mode: u32) -> FileType {
    match mode & libc::S_IFMT {
        libc::S_IFDIR => FileType::Dir,
        libc::S_IFREG => FileType::File,
        libc::S_IFLNK => FileType::Symlink,
        _ => FileType::Other,
    }
}

const STATX_MASK: u32 = libc::STATX_TYPE
    | libc::STATX_MODE
    | libc::STATX_UID
    | libc::STATX_GID
    | libc::STATX_SIZE
    | libc::STATX_MTIME
    | libc::STATX_CTIME
    | libc::STATX_BTIME;

fn from_statx(name: Vec<u8>, st: &libc::statx) -> RawEntry {
    let mode = st.stx_mode as u32;
    let btime = if st.stx_mask & libc::STATX_BTIME != 0 {
        st.stx_btime.tv_sec
    } else {
        st.stx_ctime.tv_sec
    };
    RawEntry {
        name,
        ftype: ftype_from_mode(mode),
        size: st.stx_size,
        mtime: st
            .stx_mtime
            .tv_sec
            .saturating_mul(1_000_000_000)
            .saturating_add(st.stx_mtime.tv_nsec as i64),
        btime,
        mode,
        uid: st.stx_uid,
        gid: st.stx_gid,
        dev: libc::makedev(st.stx_dev_major, st.stx_dev_minor),
    }
}

fn statx_at(dirfd: libc::c_int, name: &CStr, flags: libc::c_int) -> io::Result<libc::statx> {
    // SAFETY: `statx` writes a fully initialised struct on success; zeroed is a valid bit pattern.
    let mut st: libc::statx = unsafe { std::mem::zeroed() };
    let r = unsafe {
        libc::statx(
            dirfd,
            name.as_ptr(),
            flags | libc::AT_SYMLINK_NOFOLLOW | libc::AT_NO_AUTOMOUNT | libc::AT_STATX_DONT_SYNC,
            STATX_MASK,
            &mut st,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(st)
}

/// `lstat`-like metadata for a path (symlinks are not followed).
pub fn stat(path: &Path) -> io::Result<RawEntry> {
    let c = cstring(path.as_os_str().as_bytes())?;
    let st = statx_at(libc::AT_FDCWD, &c, 0)?;
    let name = path
        .file_name()
        .map(|n| n.as_bytes().to_vec())
        .unwrap_or_else(|| path.as_os_str().as_bytes().to_vec());
    Ok(from_statx(name, &st))
}

/// Lists a directory with metadata for every entry. `.` and `..` are skipped; entries that vanish
/// between `readdir` and `statx` are dropped. When `nofollow` is set the directory itself must not
/// be a symlink (guards against a directory being swapped for a link while crawling).
pub fn read_dir(path: &Path, nofollow: bool) -> io::Result<Vec<RawEntry>> {
    let c = cstring(path.as_os_str().as_bytes())?;
    let mut flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NONBLOCK;
    if nofollow {
        flags |= libc::O_NOFOLLOW;
    }
    // SAFETY: plain syscalls on a NUL-terminated path; the descriptor is owned by `dir` below.
    let fd = unsafe { libc::open(c.as_ptr(), flags) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        let e = io::Error::last_os_error();
        unsafe { libc::close(fd) };
        return Err(e);
    }
    struct Dir(*mut libc::DIR);
    impl Drop for Dir {
        fn drop(&mut self) {
            // SAFETY: the pointer came from a successful fdopendir and is closed exactly once.
            unsafe { libc::closedir(self.0) };
        }
    }
    let dir = Dir(dir);
    let mut out = Vec::new();
    loop {
        // SAFETY: readdir returns a pointer valid until the next call on the same stream.
        unsafe { *libc::__errno_location() = 0 };
        let ent = unsafe { libc::readdir(dir.0) };
        if ent.is_null() {
            let err = io::Error::last_os_error();
            if err.raw_os_error().unwrap_or(0) != 0 {
                return Err(err);
            }
            break;
        }
        let name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        match statx_at(fd, name, 0) {
            Ok(st) => out.push(from_statx(bytes.to_vec(), &st)),
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {}
            Err(_) => {
                // Unreadable entry (e.g. stale NFS handle): record it by name and d_type alone.
                let ftype = match unsafe { (*ent).d_type } {
                    libc::DT_DIR => FileType::Dir,
                    libc::DT_REG => FileType::File,
                    libc::DT_LNK => FileType::Symlink,
                    _ => FileType::Other,
                };
                out.push(RawEntry {
                    name: bytes.to_vec(),
                    ftype,
                    size: 0,
                    mtime: 0,
                    btime: 0,
                    mode: 0,
                    uid: 0,
                    gid: 0,
                    dev: 0,
                });
            }
        }
    }
    Ok(out)
}

/// Current process credentials, used to compute permission flags from mode bits without a
/// syscall per file.
#[derive(Clone, Debug)]
pub struct Creds {
    pub uid: u32,
    pub groups: Vec<u32>,
}

impl Creds {
    pub fn current() -> Creds {
        // SAFETY: simple getters; getgroups is called once to size and once to fill.
        let uid = unsafe { libc::geteuid() };
        let gid = unsafe { libc::getegid() };
        let mut groups = vec![gid];
        let n = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
        if n > 0 {
            let mut buf = vec![0 as libc::gid_t; n as usize];
            let m = unsafe { libc::getgroups(n, buf.as_mut_ptr()) };
            if m > 0 {
                buf.truncate(m as usize);
                groups.extend(buf);
            }
        }
        Creds { uid, groups }
    }

    /// (readable, writable, executable) for the current user.
    pub fn access(&self, mode: u32, uid: u32, gid: u32) -> (bool, bool, bool) {
        if self.uid == 0 {
            return (true, true, mode & 0o111 != 0);
        }
        let bits = if uid == self.uid {
            (mode >> 6) & 7
        } else if self.groups.contains(&gid) {
            (mode >> 3) & 7
        } else {
            mode & 7
        };
        (bits & 4 != 0, bits & 2 != 0, bits & 1 != 0)
    }
}

/// Lowers the calling thread's CPU and I/O priority (nice 19, I/O class idle). Failures are
/// ignored: priority is an optimisation, not a requirement.
pub fn lower_thread_priority() {
    // SAFETY: syscalls on the calling thread's own id.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            tid as libc::c_long,
            IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        );
    }
}

/// `/proc/sys/fs/inotify/max_user_watches`, if readable.
pub fn max_user_watches() -> Option<u64> {
    std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Reads an extended attribute without following symlinks.
pub fn get_xattr(path: &Path, key: &str) -> Option<Vec<u8>> {
    let p = cstring(path.as_os_str().as_bytes()).ok()?;
    let k = CString::new(key).ok()?;
    let mut buf = vec![0u8; 256];
    loop {
        // SAFETY: buffer pointer/length pair is valid for writes.
        let n =
            unsafe { libc::lgetxattr(p.as_ptr(), k.as_ptr(), buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            buf.truncate(n as usize);
            return Some(buf);
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::ERANGE) && buf.len() < 65536 {
            buf.resize(buf.len() * 4, 0);
            continue;
        }
        return None;
    }
}

/// Tags of a file: the comma-separated list stored in `key` (default `user.xdg.tags`).
pub fn read_tags(path: &Path, key: &str) -> Vec<String> {
    match get_xattr(path, key) {
        Some(v) => String::from_utf8_lossy(&v)
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        None => Vec::new(),
    }
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Unix time of local midnight starting the day that contains `t`.
pub fn local_day_start(t: i64) -> i64 {
    // SAFETY: localtime_r/mktime operate on caller-owned structs.
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return t - t.rem_euclid(86400);
        }
        tm.tm_hour = 0;
        tm.tm_min = 0;
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    }
}

/// Day of week of `t` in local time, Monday = 0.
pub fn local_weekday(t: i64) -> i64 {
    // SAFETY: see `local_day_start`.
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return 0;
        }
        (tm.tm_wday as i64 + 6) % 7
    }
}

/// Unix time of local midnight on the given calendar date. Month and day are 1-based; out of range
/// values are normalised by `mktime` (month 13 is January of the next year).
pub fn local_date(year: i32, month: i32, day: i32) -> i64 {
    // SAFETY: see `local_day_start`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        tm.tm_year = year - 1900;
        tm.tm_mon = month - 1;
        tm.tm_mday = day;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm) as i64
    }
}

/// (year, month 1-12) of `t` in local time.
pub fn local_year_month(t: i64) -> (i32, i32) {
    // SAFETY: see `local_day_start`.
    unsafe {
        let tt: libc::time_t = t as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&tt, &mut tm).is_null() {
            return (1970, 1);
        }
        (tm.tm_year + 1900, tm.tm_mon + 1)
    }
}

/// Converts raw name bytes to an `OsStr`.
pub fn os(b: &[u8]) -> &OsStr {
    OsStr::from_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_temp_dir() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("a.txt"), b"hello").unwrap();
        std::fs::create_dir(t.path().join("sub")).unwrap();
        std::os::unix::fs::symlink("a.txt", t.path().join("link")).unwrap();
        let mut v = read_dir(t.path(), false).unwrap();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(v.len(), 3);
        assert_eq!(v[0].name, b"a.txt");
        assert_eq!(v[0].ftype, FileType::File);
        assert_eq!(v[0].size, 5);
        assert_eq!(v[1].ftype, FileType::Symlink);
        assert_eq!(v[2].ftype, FileType::Dir);
        assert!(v[0].mtime > 0);
    }

    #[test]
    fn dates_are_consistent() {
        let d = local_date(2024, 5, 1);
        assert_eq!(local_day_start(d + 3600), d);
        assert_eq!(local_year_month(d + 10), (2024, 5));
        // 2024-05-01 was a Wednesday.
        assert_eq!(local_weekday(d + 10), 2);
    }
}
