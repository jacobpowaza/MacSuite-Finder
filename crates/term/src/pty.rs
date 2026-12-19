//! Low-level PTY plumbing: opening a pseudo-terminal pair, spawning the shell as a session
//! leader with the slave as its controlling terminal, and small fd helpers (pidfd, eventfd).

use std::ffi::{CString, OsStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

fn cvt(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc == -1 { Err(io::Error::last_os_error()) } else { Ok(rc) }
}

/// Opens a PTY pair, both ends close-on-exec (so other programs the app launches never inherit
/// them and keep the terminal alive).
pub(crate) fn open_pty(cols: u16, rows: u16, px_w: u16, px_h: u16) -> io::Result<(OwnedFd, OwnedFd)> {
    // SAFETY: plain libc calls on fds we own; every return value is checked.
    unsafe {
        let master = cvt(libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC))?;
        let master = OwnedFd::from_raw_fd(master);
        cvt(libc::grantpt(master.as_raw_fd()))?;
        cvt(libc::unlockpt(master.as_raw_fd()))?;
        let mut name = [0 as libc::c_char; 128];
        let rc = libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len());
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        let slave = cvt(libc::open(name.as_ptr(), libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC))?;
        let slave = OwnedFd::from_raw_fd(slave);

        // UTF-8 input processing so the line discipline erases whole characters.
        let mut tio: libc::termios = std::mem::zeroed();
        if libc::tcgetattr(slave.as_raw_fd(), &mut tio) == 0 {
            tio.c_iflag |= libc::IUTF8;
            libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &tio);
        }
        set_winsize(master.as_raw_fd(), cols, rows, px_w, px_h)?;
        let flags = cvt(libc::fcntl(master.as_raw_fd(), libc::F_GETFL))?;
        cvt(libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        Ok((master, slave))
    }
}

pub(crate) fn set_winsize(fd: RawFd, cols: u16, rows: u16, px_w: u16, px_h: u16) -> io::Result<()> {
    let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: px_w, ws_ypixel: px_h };
    // SAFETY: TIOCSWINSZ reads a `winsize` from the pointer.
    cvt(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws as *const libc::winsize) }).map(|_| ())
}

/// What to run and how.
pub(crate) struct SpawnSpec<'a> {
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub cwd: &'a Path,
    pub env: &'a [(OsString, OsString)],
    pub env_remove: &'a [OsString],
}

/// Spawns `spec.program` in a new session with `slave` as stdin/stdout/stderr and controlling
/// terminal. The working directory falls back to `$HOME`, then `/`, if `cwd` is unusable.
pub(crate) fn spawn_child(spec: &SpawnSpec<'_>, slave: &OwnedFd) -> io::Result<Child> {
    let mut cmd = Command::new(spec.program);
    cmd.args(spec.args);
    for k in spec.env_remove {
        cmd.env_remove(k);
    }
    // Startup-notification tokens belong to the app, not to the shell's children.
    cmd.env_remove("XDG_ACTIVATION_TOKEN");
    cmd.env_remove("DESKTOP_STARTUP_ID");
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    cmd.env("MACSUITE_FINDER", "1");
    cmd.env("PWD", spec.cwd);
    for (k, v) in spec.env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::from(slave.try_clone()?));
    cmd.stdout(Stdio::from(slave.try_clone()?));
    cmd.stderr(Stdio::from(slave.try_clone()?));

    let mut dirs: Vec<CString> = Vec::new();
    let to_c = |p: &OsStr| CString::new(p.as_bytes()).ok();
    if let Some(c) = to_c(spec.cwd.as_os_str()) {
        dirs.push(c);
    }
    if let Some(home) = std::env::var_os("HOME").and_then(|h| to_c(&h)) {
        dirs.push(home);
    }
    dirs.push(CString::new("/").expect("no NUL"));

    // SAFETY: the closure only makes async-signal-safe libc calls (setsid, ioctl, chdir,
    // signal, sigprocmask) between fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            // stdin is already the slave here.
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) == -1 {
                return Err(io::Error::last_os_error());
            }
            for d in &dirs {
                if libc::chdir(d.as_ptr()) == 0 {
                    break;
                }
            }
            for sig in [
                libc::SIGCHLD,
                libc::SIGHUP,
                libc::SIGINT,
                libc::SIGQUIT,
                libc::SIGTERM,
                libc::SIGALRM,
                libc::SIGPIPE,
                libc::SIGTSTP,
                libc::SIGTTIN,
                libc::SIGTTOU,
            ] {
                libc::signal(sig, libc::SIG_DFL);
            }
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    cmd.spawn()
}

/// `pidfd_open(2)`; `None` on kernels older than 5.3.
pub(crate) fn pidfd_open(pid: i32) -> Option<OwnedFd> {
    // SAFETY: raw syscall returning a new fd or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        return None;
    }
    // SAFETY: the kernel just returned this fd to us. pidfds are always close-on-exec.
    Some(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// A non-blocking eventfd used to wake the I/O thread.
pub(crate) struct Waker(File);

impl Waker {
    pub fn new() -> io::Result<Self> {
        // SAFETY: eventfd returns a new fd or -1.
        let fd = cvt(unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) })?;
        // SAFETY: we own the new fd.
        Ok(Waker(unsafe { File::from_raw_fd(fd) }))
    }

    pub fn wake(&self) {
        let one: u64 = 1;
        // SAFETY: writes 8 bytes from a valid u64. EAGAIN (counter saturated) is harmless.
        unsafe { libc::write(self.0.as_raw_fd(), (&one as *const u64).cast(), 8) };
    }

    pub fn drain(&self) {
        let mut v: u64 = 0;
        // SAFETY: reads 8 bytes into a valid u64; EAGAIN when already drained.
        unsafe { libc::read(self.0.as_raw_fd(), (&mut v as *mut u64).cast(), 8) };
    }

    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

/// Foreground process group of the terminal, or `None` if it can't be read.
pub(crate) fn foreground_pgrp(master: RawFd) -> Option<i32> {
    // SAFETY: tcgetpgrp only reads.
    let pg = unsafe { libc::tcgetpgrp(master) };
    (pg > 0).then_some(pg)
}

/// Whether Ctrl+C is handled by the kernel as an interrupt and clears canonical input.
/// Used before sending a blank Return to unblock a shell after an interrupt.
pub(crate) fn canonical_interrupts(fd: RawFd) -> bool {
    // SAFETY: tcgetattr fills a properly aligned termios on success.
    unsafe {
        let mut tio: libc::termios = std::mem::zeroed();
        libc::tcgetattr(fd, &mut tio) == 0
            && tio.c_lflag & (libc::ICANON | libc::ISIG | libc::NOFLSH) == libc::ICANON | libc::ISIG
            && tio.c_cc[libc::VINTR] == 3
    }
}

pub(crate) fn kill_group(pgid: i32, sig: libc::c_int) {
    if pgid > 1 {
        // SAFETY: signals only the given process group (negative pid).
        unsafe { libc::kill(-pgid, sig) };
    }
}

/// `/proc/<pid>/cwd`.
pub(crate) fn proc_cwd(pid: i32) -> Option<PathBuf> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

/// Non-blocking write of as much as the PTY accepts. `Ok(n)` may be short.
pub(crate) fn write_some(fd: RawFd, bytes: &[u8]) -> io::Result<usize> {
    loop {
        // SAFETY: writes from a valid slice.
        let n = unsafe { libc::write(fd, bytes.as_ptr().cast(), bytes.len()) };
        if n >= 0 {
            return Ok(n as usize);
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(0),
            _ => return Err(err),
        }
    }
}

/// Non-blocking read. `Ok(None)` means "would block".
pub(crate) fn read_some(fd: RawFd, buf: &mut [u8]) -> io::Result<Option<usize>> {
    loop {
        // SAFETY: reads into a valid mutable slice.
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n >= 0 {
            return Ok(Some(n as usize));
        }
        let err = io::Error::last_os_error();
        match err.kind() {
            io::ErrorKind::Interrupted => continue,
            io::ErrorKind::WouldBlock => return Ok(None),
            _ => return Err(err),
        }
    }
}
