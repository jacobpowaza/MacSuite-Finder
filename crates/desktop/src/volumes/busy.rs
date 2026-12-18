//! Finding the processes that keep a volume busy, by scanning `/proc/<pid>/{cwd,root,exe,fd/*}`
//! and memory-mapped files. Only processes whose `/proc` entries are readable (normally the
//! user's own) can be found. Blocking I/O on `/proc` (fast; never touches the volume itself).

use std::path::{Path, PathBuf};

use crate::error::BusyProcess;

fn under(p: &Path, mounts: &[PathBuf]) -> bool {
    mounts.iter().any(|m| p.starts_with(m))
}

fn link_under(p: &Path, mounts: &[PathBuf]) -> bool {
    std::fs::read_link(p).is_ok_and(|t| under(&t, mounts))
}

/// Processes using files below any of `mount_points`, scanning the given proc root
/// (normally `/proc`). Sorted by PID.
pub fn scan_proc(proc_root: &Path, mount_points: &[PathBuf]) -> Vec<BusyProcess> {
    if mount_points.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir(proc_root) else { return out };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else { continue };
        let dir = e.path();
        let mut busy = ["cwd", "root", "exe"].iter().any(|l| link_under(&dir.join(l), mount_points));
        if !busy && let Ok(fds) = std::fs::read_dir(dir.join("fd")) {
            busy = fds.flatten().any(|fd| link_under(&fd.path(), mount_points));
        }
        if !busy && let Ok(maps) = std::fs::read_to_string(dir.join("maps")) {
            busy = maps.lines().filter_map(|l| l.split_whitespace().nth(5)).any(|p| p.starts_with('/') && under(Path::new(p), mount_points));
        }
        if !busy {
            continue;
        }
        let name = std::fs::read_to_string(dir.join("comm")).map(|s| s.trim().to_string()).unwrap_or_default();
        let cmdline = std::fs::read(dir.join("cmdline"))
            .map(|b| b.split(|&c| c == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect::<Vec<_>>().join(" "))
            .unwrap_or_default();
        out.push(BusyProcess { pid, name, cmdline });
    }
    out.sort_by_key(|p| p.pid);
    out
}

/// [`scan_proc`] on `/proc`.
pub fn processes_using(mount_points: &[PathBuf]) -> Vec<BusyProcess> {
    scan_proc(Path::new("/proc"), mount_points)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn scans_fake_proc() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path();
        let mk = |pid: &str, comm: &str| {
            std::fs::create_dir_all(p.join(pid).join("fd")).unwrap();
            std::fs::write(p.join(pid).join("comm"), format!("{comm}\n")).unwrap();
            std::fs::write(p.join(pid).join("cmdline"), format!("{comm}\0--flag\0")).unwrap();
        };
        mk("100", "bash");
        symlink("/media/u/STICK/photos", p.join("100/cwd")).unwrap();
        mk("200", "vlc");
        symlink("/media/u/STICK/movie.mkv", p.join("200/fd/7")).unwrap();
        mk("300", "idle");
        symlink("/home/u", p.join("300/cwd")).unwrap();
        mk("400", "player");
        std::fs::write(p.join("400/maps"), "7f00-7f10 r--p 00000000 08:11 123 /media/u/STICK/lib.so\n").unwrap();
        mk("500", "similar");
        symlink("/media/u/STICK2/x", p.join("500/cwd")).unwrap();
        std::fs::create_dir_all(p.join("self")).unwrap();
        let r = scan_proc(p, &[PathBuf::from("/media/u/STICK")]);
        assert_eq!(r.iter().map(|b| b.pid).collect::<Vec<_>>(), vec![100, 200, 400]);
        assert_eq!(r[1].name, "vlc");
        assert_eq!(r[1].cmdline, "vlc --flag");
        assert!(scan_proc(p, &[]).is_empty());
    }

    #[test]
    fn finds_own_cwd_in_real_proc() {
        let cwd = std::env::current_dir().unwrap();
        let me = std::process::id();
        assert!(processes_using(&[cwd]).iter().any(|b| b.pid == me));
    }
}
