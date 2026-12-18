//! Mounted file systems, read from `/proc/self/mountinfo` (falling back to `/proc/mounts`).

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// One mounted file system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mount {
    /// Where it is mounted (the trash spec's `$topdir`).
    pub mount_point: PathBuf,
    /// File system type (`ext4`, `btrfs`, `vfat`, `nfs4`, …).
    pub fs_type: String,
    /// Mount source (device node or remote).
    pub source: String,
    pub read_only: bool,
}

/// Kernel pseudo file systems that never hold user files.
const PSEUDO_FS: &[&str] = &[
    "proc",
    "sysfs",
    "devtmpfs",
    "devpts",
    "cgroup",
    "cgroup2",
    "securityfs",
    "pstore",
    "bpf",
    "debugfs",
    "tracefs",
    "configfs",
    "fusectl",
    "mqueue",
    "hugetlbfs",
    "autofs",
    "binfmt_misc",
    "efivarfs",
    "nsfs",
    "rpc_pipefs",
    "selinuxfs",
    "ramfs",
    "squashfs",
    "overlay",
    "fuse.portal",
    "fuse.gvfsd-fuse",
];

impl Mount {
    /// True for file systems that may hold user documents (not kernel pseudo file systems and not
    /// system-internal mounts such as `/proc`, `/sys`, `/dev`, `/run`).
    pub fn holds_user_files(&self) -> bool {
        if PSEUDO_FS.contains(&self.fs_type.as_str()) {
            return false;
        }
        let p = self.mount_point.as_path();
        !(p.starts_with("/proc") || p.starts_with("/sys") || p.starts_with("/dev") || (p.starts_with("/run") && !p.starts_with("/run/media")) || p.starts_with("/boot") || p.starts_with("/efi"))
    }
}

/// File systems reached over a network.
const NETWORK_FS: &[&str] = &[
    "nfs", "nfs4", "cifs", "smb3", "smbfs", "ncpfs", "afs", "ceph", "glusterfs", "9p", "davfs", "fuse.davfs2", "fuse.sshfs", "sshfs", "fuse.rclone",
    "fuse.s3fs", "fuse.gcsfuse", "fuse.curlftpfs", "fuse.kio-fuse", "fuse.gvfsd-fuse", "lustre", "beegfs", "fuse.glusterfs", "fuse.cephfs",
];

impl Mount {
    /// True for network file systems (NFS, SMB, SSHFS, WebDAV, GVfs/KIO FUSE bridges, …) and
    /// phones/cameras mounted over MTP/PTP. Walking these is slow and may cost money or battery,
    /// so background scans skip them unless the user is browsing them.
    pub fn is_remote(&self) -> bool {
        let t = self.fs_type.as_str();
        NETWORK_FS.contains(&t) || (t.starts_with("fuse.") && (t.contains("mtp") || t.contains("ptp"))) || self.mount_point.components().any(|c| c.as_os_str() == "gvfs")
    }
}

/// The mount (from `table`) holding `path`, by longest mount-point prefix of the path as given
/// (no symlink resolution, so it never touches the file system).
pub fn mount_for_path<'a>(path: &Path, table: &'a [Mount]) -> Option<&'a Mount> {
    table.iter().filter(|m| path.starts_with(&m.mount_point)).max_by_key(|m| m.mount_point.as_os_str().len())
}

/// True when `path` is on a network or MTP volume ([`Mount::is_remote`]). Reads the mount
/// table; doesn't touch `path`.
pub fn is_on_remote_volume(path: &Path) -> bool {
    mount_for_path(path, &mounts()).is_some_and(Mount::is_remote)
}

/// Decode the octal escapes (`\040` = space) used in mount tables.
fn unescape(s: &str) -> PathBuf {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            let v = (b[i + 1] - b'0') as u32 * 64 + (b[i + 2] - b'0') as u32 * 8 + (b[i + 3] - b'0') as u32;
            out.push(v as u8);
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    PathBuf::from(OsString::from_vec(out))
}

fn parse_mountinfo(text: &str) -> Vec<Mount> {
    let mut v = Vec::new();
    for line in text.lines() {
        let Some((pre, post)) = line.split_once(" - ") else { continue };
        let f: Vec<&str> = pre.split(' ').collect();
        let g: Vec<&str> = post.split(' ').collect();
        if f.len() < 6 || g.len() < 2 {
            continue;
        }
        let opts = f[5];
        v.push(Mount {
            mount_point: unescape(f[4]),
            fs_type: g[0].to_string(),
            source: g[1].to_string(),
            read_only: opts.split(',').any(|o| o == "ro"),
        });
    }
    v
}

fn parse_mounts(text: &str) -> Vec<Mount> {
    let mut v = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split(' ').collect();
        if f.len() < 4 {
            continue;
        }
        v.push(Mount { mount_point: unescape(f[1]), fs_type: f[2].to_string(), source: f[0].to_string(), read_only: f[3].split(',').any(|o| o == "ro") });
    }
    v
}

/// All mounted file systems (in mount order). Empty if the mount table can't be read.
pub fn mounts() -> Vec<Mount> {
    if let Ok(t) = std::fs::read_to_string("/proc/self/mountinfo") {
        return parse_mountinfo(&t);
    }
    std::fs::read_to_string("/proc/mounts").map(|t| parse_mounts(&t)).unwrap_or_default()
}

/// The mount point containing `path` (longest matching mount point), resolving the path's
/// parent directories but not the final component.
pub fn mount_point_of(path: &Path, table: &[Mount]) -> Option<PathBuf> {
    let parent = path.parent().unwrap_or(path);
    let resolved = std::fs::canonicalize(parent).ok()?;
    let full = match path.file_name() {
        Some(n) if path.parent().is_some() => resolved.join(n),
        _ => resolved,
    };
    table.iter().filter(|m| full.starts_with(&m.mount_point)).max_by_key(|m| m.mount_point.as_os_str().len()).map(|m| m.mount_point.clone())
}

/// The device number of `path`, or of its nearest existing ancestor when it does not exist yet.
pub(crate) fn device_of(path: &Path) -> Option<u64> {
    let mut p = Some(path);
    while let Some(cur) = p {
        if let Ok(m) = std::fs::symlink_metadata(cur) {
            return Some(m.dev());
        }
        p = cur.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse() {
        let mi = "36 35 98:0 / /mnt/my\\040disk rw,noatime master:1 - ext4 /dev/sdb1 rw\n37 35 0:5 / /proc rw - proc proc rw\n";
        let m = parse_mountinfo(mi);
        assert_eq!(m.len(), 2);
        assert_eq!(m[0].mount_point, PathBuf::from("/mnt/my disk"));
        assert_eq!(m[0].fs_type, "ext4");
        assert!(m[0].holds_user_files());
        assert!(!m[1].holds_user_files());
        let pm = parse_mounts("/dev/sda1 / ext4 ro,relatime 0 0\n");
        assert!(pm[0].read_only);
        assert!(!mounts().is_empty());
        let t = parse_mountinfo("1 0 0:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:2 / /mnt/nas rw - nfs4 nas:/x rw\n3 1 0:3 / /run/user/1000/gvfs rw - fuse.gvfsd-fuse gvfsd-fuse rw\n4 1 0:4 / /media/phone rw - fuse.jmtpfs jmtpfs rw\n");
        assert!(!mount_for_path(Path::new("/home/x"), &t).expect("root").is_remote());
        assert!(mount_for_path(Path::new("/mnt/nas/a"), &t).expect("nas").is_remote());
        assert!(mount_for_path(Path::new("/run/user/1000/gvfs/mtp:host=x"), &t).expect("gvfs").is_remote());
        assert!(mount_for_path(Path::new("/media/phone/DCIM"), &t).expect("mtp").is_remote());
    }
}
