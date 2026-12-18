//! Virtual places: Recents, Applications and Network are collected on a worker thread; tag
//! places are searches (`tag:Red`) run by the app's search service.

use std::path::{Path, PathBuf};

/// Recently used files (the XDG recently-used list), most recent first; missing files are
/// skipped.
pub fn recents(limit: usize) -> Vec<fsx::Entry> {
    let xdg = desktop::xdg::XdgDirs::from_env();
    let rf = desktop::recents::RecentFiles::new(&xdg);
    let mut items = rf.recent_files(limit * 2).unwrap_or_default();
    items.sort_by_key(|i| std::cmp::Reverse(i.last_used()));
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for it in items {
        let Some(p) = it.path() else { continue };
        if !seen.insert(p.clone()) {
            continue;
        }
        if let Ok(e) = fsx::Entry::from_path(&p)
            && !e.is_dir()
        {
            out.push(e);
        }
        if out.len() >= limit {
            break;
        }
    }
    out
}

/// Applications from the desktop entries that belong in menus, named by their display names.
/// Waits (on this worker thread) for the application index to finish loading.
pub fn applications() -> Vec<fsx::Entry> {
    let start = std::time::Instant::now();
    let db = loop {
        if let Some(db) = crate::appdb::get() {
            break db;
        }
        if start.elapsed().as_secs() > 10 {
            return Vec::new();
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    db.applications_folder()
        .into_iter()
        .filter_map(|a| {
            let mut e = fsx::Entry::from_path(&a.path).ok()?;
            e.name = a.name.as_str().into();
            Some(e)
        })
        .collect()
}

/// File systems that are network shares.
fn is_network_fs(fstype: &str) -> bool {
    matches!(fstype, "cifs" | "smb3" | "smbfs" | "nfs" | "nfs4" | "fuse.sshfs" | "sshfs" | "davfs" | "fuse.davfs2" | "afpfs" | "fuse.rclone" | "ncpfs" | "9p")
}

/// Network places: mounted network shares and GVfs network mounts.
pub fn network() -> Vec<fsx::Entry> {
    let mut paths: Vec<PathBuf> = Vec::new();
    if let Ok(m) = std::fs::read_to_string("/proc/self/mounts") {
        for line in m.lines() {
            let mut f = line.split_whitespace();
            let (_, Some(mp), Some(ty)) = (f.next(), f.next(), f.next()) else { continue };
            if is_network_fs(ty) {
                paths.push(PathBuf::from(crate::sidebar::unescape_mount(mp)));
            }
        }
    }
    // GVfs mounts (smb://, sftp://, dav:// … mounted through the file manager or `gio mount`).
    let gvfs = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() }))).join("gvfs");
    if let Ok(rd) = std::fs::read_dir(&gvfs) {
        for d in rd.flatten() {
            let n = d.file_name().to_string_lossy().into_owned();
            if ["smb-share:", "sftp:", "dav:", "davs:", "ftp:", "nfs:", "afp-volume:"].iter().any(|p| n.starts_with(p)) {
                paths.push(d.path());
            }
        }
    }
    paths.into_iter().filter_map(|p| network_entry(&p)).collect()
}

/// A network mount shown by a readable name (GVfs folders are named like
/// `smb-share:server=nas,share=media`).
fn network_entry(p: &Path) -> Option<fsx::Entry> {
    let mut e = fsx::Entry::from_path(p).ok()?;
    let raw = p.file_name()?.to_string_lossy().into_owned();
    if let Some((_, rest)) = raw.split_once(':') {
        let kv: Vec<(&str, &str)> = rest.split(',').filter_map(|s| s.split_once('=')).collect();
        let get = |k: &str| kv.iter().find(|(a, _)| *a == k).map(|(_, v)| *v);
        let name = match (get("share"), get("server").or(get("host"))) {
            (Some(s), Some(h)) => format!("{s} on {h}"),
            (None, Some(h)) => h.to_string(),
            _ => raw.clone(),
        };
        e.name = name.as_str().into();
    }
    Some(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gvfs_names_are_readable() {
        let dir = std::env::temp_dir().join(format!("places-test-{}", std::process::id()));
        let p = dir.join("smb-share:server=nas.local,share=media");
        std::fs::create_dir_all(&p).unwrap();
        let e = network_entry(&p).unwrap();
        assert_eq!(&*e.name, "media on nas.local");
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(is_network_fs("cifs") && !is_network_fs("ext4"));
    }
}
