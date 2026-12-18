//! `/proc/self/mountinfo` parsing and the volumes derived from it: network shares, FUSE and
//! GVfs mounts in every mode, and block-device mounts when UDisks2 is unavailable.

use std::collections::HashSet;
use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use super::model::{ClassifyContext, Volume, VolumeKind, is_user_visible_mount};

/// One line of `mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    pub id: u32,
    pub parent: u32,
    pub major: u32,
    pub minor: u32,
    /// Root of the mount within its filesystem.
    pub root: PathBuf,
    pub mount_point: PathBuf,
    pub options: Vec<String>,
    pub fs_type: String,
    /// Mount source (`/dev/sdb1`, `//server/share`, `host:/export`, ...).
    pub source: String,
    pub super_options: Vec<String>,
}

impl MountEntry {
    pub fn read_only(&self) -> bool {
        self.options.iter().any(|o| o == "ro")
    }
}

/// Undo the kernel's octal escapes (`\040` for space, `\011`, `\012`, `\134`).
fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
            out.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

fn upath(s: &str) -> PathBuf {
    PathBuf::from(OsString::from_vec(unescape(s)))
}

/// Parse `mountinfo` text; malformed lines are skipped.
pub fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let mut f = line.split(' ');
            let id = f.next()?.parse().ok()?;
            let parent = f.next()?.parse().ok()?;
            let (ma, mi) = f.next()?.split_once(':')?;
            let root = upath(f.next()?);
            let mount_point = upath(f.next()?);
            let options = f.next()?.split(',').map(String::from).collect();
            // Optional fields up to the "-" separator.
            for x in f.by_ref() {
                if x == "-" {
                    break;
                }
            }
            let fs_type = String::from_utf8_lossy(&unescape(f.next()?)).into_owned();
            let source = String::from_utf8_lossy(&unescape(f.next()?)).into_owned();
            let super_options = f.next().unwrap_or("").split(',').map(String::from).collect();
            Some(MountEntry { id, parent, major: ma.parse().ok()?, minor: mi.parse().ok()?, root, mount_point, options, fs_type, source, super_options })
        })
        .collect()
}

/// Read and parse a mountinfo file (blocking, but `/proc` reads never stall).
pub fn read_mountinfo(path: &Path) -> std::io::Result<Vec<MountEntry>> {
    let b = std::fs::read(path)?;
    Ok(parse_mountinfo(&String::from_utf8_lossy(&b)))
}

/// Filesystem types of network shares.
pub fn is_network_fs(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "cifs" | "smb3" | "smbfs" | "nfs" | "nfs4" | "ncpfs" | "afs" | "9p" | "ceph" | "glusterfs" | "davfs" | "fuse.sshfs" | "sshfs" | "fuse.rclone" | "fuse.s3fs" | "fuse.davfs2" | "fuse.curlftpfs" | "afpfs" | "fuse.afpfs"
    )
}

/// Pseudo and system filesystems that are never volumes.
fn is_system_fs(fs_type: &str) -> bool {
    matches!(
        fs_type,
        "proc" | "sysfs" | "devtmpfs" | "devpts" | "tmpfs" | "ramfs" | "securityfs" | "cgroup" | "cgroup2" | "pstore" | "efivarfs" | "bpf" | "debugfs" | "tracefs"
            | "configfs" | "fusectl" | "mqueue" | "hugetlbfs" | "autofs" | "binfmt_misc" | "rpc_pipefs" | "nsfs" | "selinuxfs" | "overlay" | "squashfs" | "fuse.gvfsd-fuse"
            | "fuse.portal" | "fuse.xdg-document-portal" | "fuse.lxcfs" | "fuse.snapfuse"
    )
}

/// Display name of a network mount from its source.
pub fn network_name(source: &str, mount_point: &Path) -> String {
    let fallback = || crate::uri::display_name(mount_point);
    let s = source.trim_end_matches('/');
    let name = if let Some(rest) = s.strip_prefix("//") {
        // cifs: //server/share[/sub]
        rest.rsplit('/').next().map(String::from)
    } else if let Some((host, path)) = s.split_once(':') {
        // nfs host:/export, sshfs user@host:/path, rclone remote:path
        let last = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
        if !last.is_empty() { Some(last.to_string()) } else { Some(host.rsplit('@').next().unwrap_or(host).to_string()) }
    } else {
        None
    };
    name.filter(|n| !n.is_empty()).unwrap_or_else(fallback)
}

/// A GVfs FUSE directory entry (`smb-share:server=nas,share=photos`) as display name, URI,
/// kind and icon.
pub fn parse_gvfs_name(name: &str) -> Option<(String, String, VolumeKind, String)> {
    let (scheme, rest) = name.split_once(':')?;
    let mut kv = std::collections::HashMap::new();
    for part in rest.split(',') {
        if let Some((k, v)) = part.split_once('=') {
            let v = crate::uri::percent_decode(v).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|| v.to_string());
            kv.insert(k.to_string(), v);
        }
    }
    let get = |k: &str| kv.get(k).cloned();
    let host = get("host").or_else(|| get("server"));
    let userinfo = get("user").map(|u| format!("{u}@")).unwrap_or_default();
    let port = get("port").map(|p| format!(":{p}")).unwrap_or_default();
    let net = VolumeKind::Network;
    Some(match scheme {
        "smb-share" => {
            let server = get("server")?;
            let share = get("share")?;
            (share.clone(), format!("smb://{userinfo}{server}{port}/{share}"), net, "folder-remote".into())
        }
        "smb-server" => (get("server")?, format!("smb://{}/", get("server")?), net, "network-server".into()),
        "sftp" | "ftp" | "ftps" | "afp-volume" | "afp-server" | "nfs" => {
            let h = host?;
            let sch = match scheme {
                "afp-volume" | "afp-server" => "afp",
                s => s,
            };
            let vol = get("volume").map(|v| format!("/{v}")).unwrap_or_default();
            let name = get("volume").unwrap_or_else(|| h.clone());
            (name, format!("{sch}://{userinfo}{h}{port}{vol}/"), net, "folder-remote".into())
        }
        "dav" | "davs" => {
            let h = host?;
            let sch = if scheme == "davs" || get("ssl").as_deref() == Some("true") { "davs" } else { "dav" };
            let prefix = get("prefix").unwrap_or_default();
            (h.clone(), format!("{sch}://{userinfo}{h}{port}{prefix}/"), net, "folder-remote".into())
        }
        "mtp" | "gphoto2" | "afc" => {
            let h = host?;
            let icon = if scheme == "gphoto2" { "camera-photo" } else { "phone" };
            let kind = if scheme == "gphoto2" { VolumeKind::Camera } else { VolumeKind::Phone };
            (h.replace('_', " "), format!("{scheme}://{h}/"), kind, icon.into())
        }
        _ => {
            let h = host?;
            (h.clone(), format!("{scheme}://{userinfo}{h}{port}/"), net, "folder-remote".into())
        }
    })
}

/// Volumes for the mount table.
///
/// * Network filesystems (anywhere but dot-hidden paths) become [`VolumeKind::Network`].
/// * FUSE mounts at user-visible places become volumes (network kind for known remote types).
/// * Block-device mounts at user-visible places are included only with `include_block`
///   (when UDisks2 is unavailable); `classify_block` decides their kind from the device.
/// * Mount points in `exclude` (already represented by UDisks2 volumes) are skipped.
pub fn volumes_from_mounts(mounts: &[MountEntry], ctx: &ClassifyContext, include_block: bool, exclude: &HashSet<PathBuf>, classify_block: &dyn Fn(&MountEntry) -> VolumeKind) -> Vec<Volume> {
    // The last entry for a mount point is the visible (top-most) one.
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in mounts.iter().rev() {
        if !seen.insert(m.mount_point.clone()) || exclude.contains(&m.mount_point) || is_system_fs(&m.fs_type) {
            continue;
        }
        let visible = is_user_visible_mount(&m.mount_point, &ctx.home);
        let hidden_path = m.mount_point.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with('.') && s.len() > 1));
        let network = is_network_fs(&m.fs_type);
        let is_block = m.source.starts_with("/dev/");
        let (kind, icon, name) = if network && !hidden_path {
            (VolumeKind::Network, "folder-remote", network_name(&m.source, &m.mount_point))
        } else if !visible {
            continue;
        } else if is_block {
            if !include_block {
                continue;
            }
            let k = classify_block(m);
            let icon = match k {
                VolumeKind::Removable => "drive-removable-media",
                VolumeKind::External => "drive-harddisk-usb",
                VolumeKind::Optical => "media-optical",
                _ => "drive-harddisk",
            };
            (k, icon, crate::uri::display_name(&m.mount_point))
        } else if m.fs_type.starts_with("fuse") {
            (VolumeKind::External, "drive-harddisk", crate::uri::display_name(&m.mount_point))
        } else {
            continue;
        };
        let mut v = Volume::blank(format!("mount:{}", m.mount_point.display()), name, kind);
        v.icon = icon.into();
        v.device = Some(PathBuf::from(&m.source));
        v.mount_points = vec![m.mount_point.clone()];
        v.fs_type = Some(m.fs_type.clone());
        v.read_only = m.read_only();
        v.can_unmount = true;
        v.removable = kind == VolumeKind::Removable || kind == VolumeKind::Optical;
        v.ejectable = kind != VolumeKind::Internal;
        v.sort_key = m.mount_point.to_string_lossy().into_owned();
        out.push(v);
    }
    out.reverse();
    out
}

/// Volumes for the entries of the GVfs FUSE directory (`$XDG_RUNTIME_DIR/gvfs`), given the
/// directory's entry names.
pub fn volumes_from_gvfs(gvfs_dir: &Path, names: &[String]) -> Vec<Volume> {
    names
        .iter()
        .filter_map(|n| {
            let (name, uri, kind, icon) = parse_gvfs_name(n)?;
            let mp = gvfs_dir.join(n);
            let mut v = Volume::blank(format!("gvfs:{}", mp.display()), name, kind);
            v.icon = icon;
            v.mount_points = vec![mp];
            v.uri = Some(uri);
            v.fs_type = Some("fuse.gvfsd-fuse".into());
            v.can_unmount = true;
            v.ejectable = true;
            v.removable = matches!(kind, VolumeKind::Removable | VolumeKind::Phone | VolumeKind::Camera);
            v.sort_key = n.clone();
            Some(v)
        })
        .collect()
}

/// Guess the kind of a block-device mount from sysfs (used without UDisks2). Blocking I/O on
/// `/sys`, which never stalls.
pub fn sysfs_block_kind(m: &MountEntry) -> VolumeKind {
    let dev_dir = PathBuf::from(format!("/sys/dev/block/{}:{}", m.major, m.minor));
    let Ok(real) = std::fs::canonicalize(&dev_dir) else {
        return VolumeKind::Internal;
    };
    let s = real.to_string_lossy();
    if s.contains("/virtual/block/loop") {
        return VolumeKind::DiskImage;
    }
    // A partition's parent directory is the whole disk.
    let disk = if real.join("partition").exists() { real.parent().map(Path::to_path_buf).unwrap_or(real.clone()) } else { real.clone() };
    let removable = std::fs::read_to_string(disk.join("removable")).map(|v| v.trim() == "1").unwrap_or(false);
    let name = disk.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if name.starts_with("sr") {
        VolumeKind::Optical
    } else if removable || name.starts_with("mmcblk") && s.contains("/mmc") {
        VolumeKind::Removable
    } else if s.contains("/usb") || s.contains("/firewire") || s.contains("/thunderbolt") {
        VolumeKind::External
    } else {
        VolumeKind::Internal
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\
22 1 0:21 / /proc rw,nosuid,nodev,noexec,relatime shared:5 - proc proc rw
1 0 259:2 / / rw,relatime shared:1 - ext4 /dev/nvme0n1p2 rw
30 1 259:1 / /boot/efi rw,relatime shared:9 - vfat /dev/nvme0n1p1 rw,fmask=0022
40 1 8:17 / /run/media/u/My\\040Stick rw,nosuid,nodev,relatime shared:60 - vfat /dev/sdb1 rw,uid=1000
41 1 0:50 / /mnt/nas rw,relatime shared:61 - cifs //nas.local/photos rw,vers=3.1.1
42 1 0:51 / /home/u/remote rw,nosuid,nodev,relatime shared:62 - fuse.sshfs u@example.com:/srv/data rw,user_id=1000
43 1 0:52 / /run/user/1000/gvfs rw,nosuid,nodev,relatime shared:63 - fuse.gvfsd-fuse gvfsd-fuse rw,user_id=1000
44 1 0:53 / /net/home rw,relatime shared:64 - nfs4 fileserver:/export/home rw
45 1 7:0 / /snap/core/1 ro,nodev,relatime shared:65 - squashfs /dev/loop0 ro
46 1 0:54 / /home/u/.cache/doc rw - fuse.portal portal rw
47 1 8:33 / /mnt/backup rw - ext4 /dev/sdc1 rw
48 47 8:33 / /mnt/backup ro - ext4 /dev/sdc1 ro
bad line
";

    #[test]
    fn parses_mountinfo() {
        let m = parse_mountinfo(SAMPLE);
        assert_eq!(m.len(), 12);
        let stick = &m[3];
        assert_eq!(stick.mount_point, PathBuf::from("/run/media/u/My Stick"));
        assert_eq!((stick.major, stick.minor), (8, 17));
        assert_eq!(stick.fs_type, "vfat");
        assert_eq!(stick.source, "/dev/sdb1");
        assert_eq!(m[0].options[0], "rw");
        assert!(m[11].read_only());
    }

    #[test]
    fn mount_volumes() {
        let m = parse_mountinfo(SAMPLE);
        let ctx = ClassifyContext { home: "/home/u".into(), uid: 1000 };
        let kind = |_: &MountEntry| VolumeKind::Removable;
        let v = volumes_from_mounts(&m, &ctx, false, &HashSet::new(), &kind);
        let names: Vec<(&str, VolumeKind)> = v.iter().map(|v| (v.name.as_str(), v.kind)).collect();
        assert_eq!(names, vec![("photos", VolumeKind::Network), ("data", VolumeKind::Network), ("home", VolumeKind::Network)]);
        let with_block = volumes_from_mounts(&m, &ctx, true, &[PathBuf::from("/mnt/nas")].into_iter().collect(), &kind);
        let names: Vec<&str> = with_block.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, vec!["My Stick", "data", "home", "backup"]);
        assert!(with_block[3].read_only, "top-most mount wins");
        assert_eq!(with_block[0].id, "mount:/run/media/u/My Stick");
    }

    #[test]
    fn names() {
        assert_eq!(network_name("//nas/photos", Path::new("/mnt/x")), "photos");
        assert_eq!(network_name("host:/export/home/", Path::new("/mnt/x")), "home");
        assert_eq!(network_name("bob@host:", Path::new("/mnt/x")), "host");
        assert_eq!(network_name("weird", Path::new("/mnt/x")), "x");
        let (n, uri, k, _) = parse_gvfs_name("smb-share:server=nas.local,share=my%20photos,user=bob").unwrap();
        assert_eq!((n.as_str(), uri.as_str(), k), ("my photos", "smb://bob@nas.local/my photos", VolumeKind::Network));
        let (n, uri, _, _) = parse_gvfs_name("sftp:host=example.com,port=2222").unwrap();
        assert_eq!((n.as_str(), uri.as_str()), ("example.com", "sftp://example.com:2222/"));
        let (_, uri, _, _) = parse_gvfs_name("dav:host=cloud.example.com,ssl=true,prefix=%2Fremote.php%2Fwebdav").unwrap();
        assert_eq!(uri, "davs://cloud.example.com/remote.php/webdav/");
        let (n, _, k, icon) = parse_gvfs_name("mtp:host=Google_Pixel_8_ABC123").unwrap();
        assert_eq!((n.as_str(), k, icon.as_str()), ("Google Pixel 8 ABC123", VolumeKind::Phone, "phone"));
        assert!(parse_gvfs_name("garbage").is_none());
        let v = volumes_from_gvfs(Path::new("/run/user/1000/gvfs"), &["ftp:host=ftp.example.org".into()]);
        assert_eq!(v[0].mount_point(), Some(Path::new("/run/user/1000/gvfs/ftp:host=ftp.example.org")));
        assert_eq!(v[0].uri.as_deref(), Some("ftp://ftp.example.org/"));
    }
}
