//! Phones and cameras before they are mounted, through GVfs's remote volume monitors
//! (`org.gtk.Private.RemoteVolumeMonitor` on the session bus: `gvfs-mtp-volume-monitor`,
//! `gvfs-gphoto2-volume-monitor`, `gvfs-afc-volume-monitor`).
//!
//! The monitors are found the way GIO finds them, from
//! `$XDG_DATA_DIRS/gvfs/remote-volume-monitors/*.monitor`; without GVfs (no such files, or the
//! services can't be started) the list is simply empty. The UDisks2 and online-accounts
//! monitors are not used: UDisks2 is watched directly, and online accounts are not volumes.
//!
//! The `pub fn`s block (D-Bus round trips; mounting a phone can take seconds): call them from
//! worker threads.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zbus::{Connection, OwnedVariant};

use super::model::{Volume, VolumeKind};
use super::udisks::Bus;
use crate::error::{Error, ErrorKind, Result};

/// The interface every GVfs remote volume monitor implements.
pub const INTERFACE: &str = "org.gtk.Private.RemoteVolumeMonitor";
/// The object path every monitor serves it at.
pub const PATH: &str = "/org/gtk/Private/RemoteVolumeMonitor";
/// Prefix of [`Volume::id`] for volumes reported by a remote monitor: `gvfs-volume:<bus name>:<id>`.
pub const ID_PREFIX: &str = "gvfs-volume:";

/// Monitors that report phones and cameras, with the kind their devices default to.
const DEVICE_MONITORS: &[(&str, VolumeKind)] = &[
    ("org.gtk.vfs.MTPVolumeMonitor", VolumeKind::Phone),
    ("org.gtk.vfs.AFCVolumeMonitor", VolumeKind::Phone),
    ("org.gtk.vfs.GPhoto2VolumeMonitor", VolumeKind::Camera),
];

/// One remote volume monitor service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMonitorInfo {
    /// Its well-known bus name (`org.gtk.vfs.MTPVolumeMonitor`).
    pub dbus_name: String,
    /// The kind of its devices when their icon doesn't tell (MTP → phone, gphoto2 → camera).
    pub default_kind: VolumeKind,
}

/// Where to find the remote volume monitors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteMonitorConfig {
    /// Normally the session bus.
    pub bus: Bus,
    /// `None`: discover from the installed `*.monitor` files (on the worker thread).
    pub monitors: Option<Vec<RemoteMonitorInfo>>,
}

impl Default for RemoteMonitorConfig {
    fn default() -> Self {
        RemoteMonitorConfig { bus: Bus::Session, monitors: None }
    }
}

/// The phone/camera monitors installed on this system (blocking: reads a few small files).
pub fn discover_monitors(xdg: &crate::xdg::XdgDirs) -> Vec<RemoteMonitorInfo> {
    let mut out: Vec<RemoteMonitorInfo> = Vec::new();
    let dirs = std::iter::once(&xdg.data_home).chain(xdg.data_dirs.iter());
    for d in dirs {
        let Ok(rd) = std::fs::read_dir(d.join("gvfs/remote-volume-monitors")) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "monitor")).collect();
        files.sort();
        for f in files {
            let Ok(kf) = crate::keyfile::KeyFile::load(&f) else { continue };
            let Some(name) = kf.group("RemoteVolumeMonitor").and_then(|g| g.string("DBusName")) else { continue };
            if let Some((_, kind)) = DEVICE_MONITORS.iter().find(|(n, _)| *n == name)
                && !out.iter().any(|m| m.dbus_name == name)
            {
                out.push(RemoteMonitorInfo { dbus_name: name, default_kind: *kind });
            }
        }
    }
    out
}

/// A drive as GVfs serializes it (`(ssssbbbbbbbbuasa{ss}sa{sv})`); only parsed to keep the
/// `List` reply decodable.
#[derive(Debug, Clone, Serialize, Deserialize, zbus::Type)]
pub struct WireDrive {
    pub id: String,
    pub name: String,
    pub gicon: String,
    pub symbolic_gicon: String,
    pub can_eject: bool,
    pub can_poll_for_media: bool,
    pub has_media: bool,
    pub is_media_removable: bool,
    pub is_media_check_automatic: bool,
    pub can_start: bool,
    pub can_start_degraded: bool,
    pub can_stop: bool,
    pub start_stop_type: u32,
    pub volume_ids: Vec<String>,
    pub identifiers: HashMap<String, String>,
    pub sort_key: String,
    pub expansion: HashMap<String, OwnedVariant>,
}

/// A volume as GVfs serializes it (`(ssssssbbssa{ss}sa{sv})`).
#[derive(Debug, Clone, Serialize, Deserialize, zbus::Type)]
pub struct WireVolume {
    pub id: String,
    pub name: String,
    pub gicon: String,
    pub symbolic_gicon: String,
    pub uuid: String,
    pub activation_uri: String,
    pub can_mount: bool,
    pub should_automount: bool,
    pub drive_id: String,
    pub mount_id: String,
    pub identifiers: HashMap<String, String>,
    pub sort_key: String,
    pub expansion: HashMap<String, OwnedVariant>,
}

/// A mount as GVfs serializes it (`(ssssssbsassa{sv})`).
#[derive(Debug, Clone, Serialize, Deserialize, zbus::Type)]
pub struct WireMount {
    pub id: String,
    pub name: String,
    pub gicon: String,
    pub symbolic_gicon: String,
    pub uuid: String,
    pub root_uri: String,
    pub can_unmount: bool,
    pub volume_id: String,
    pub x_content_types: Vec<String>,
    pub sort_key: String,
    pub expansion: HashMap<String, OwnedVariant>,
}

/// A device volume reported by a remote monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteVolume {
    /// The monitor's bus name.
    pub monitor: String,
    /// GVfs's volume id (opaque).
    pub id: String,
    pub name: String,
    pub kind: VolumeKind,
    /// Freedesktop icon name (`phone`, `camera-photo`, ...).
    pub icon: String,
    /// The URI to mount (`mtp://Google_Pixel_8_SERIAL/`).
    pub activation_uri: String,
    pub can_mount: bool,
    /// The URI of its mount, when mounted.
    pub mount_uri: Option<String>,
    pub sort_key: String,
}

impl RemoteVolume {
    /// The [`Volume::id`] it is listed under while unmounted.
    pub fn volume_id(&self) -> String {
        format!("{ID_PREFIX}{}:{}", self.monitor, self.id)
    }
}

/// The icon names in a serialized `GIcon` (`. GThemedIcon phone multimedia-player` or `phone`).
pub fn icon_names(gicon: &str) -> Vec<String> {
    let s = gicon.trim();
    if s.is_empty() {
        return Vec::new();
    }
    if !s.starts_with(". ") {
        // A single icon name or a file URI.
        return if s.contains('/') { Vec::new() } else { vec![s.to_string()] };
    }
    s.split_whitespace().skip(1).filter(|t| !t.starts_with('G') && *t != "." && !t.contains('/')).map(String::from).collect()
}

/// Phone or camera, from the icon and the monitor's default.
pub fn classify(gicon: &str, default: VolumeKind) -> (VolumeKind, String) {
    let names = icon_names(gicon);
    let has = |w: &str| names.iter().any(|n| n.contains(w));
    let kind = if has("camera") {
        VolumeKind::Camera
    } else if has("phone") || has("multimedia-player") || has("pda") || has("tablet") {
        VolumeKind::Phone
    } else {
        default
    };
    let icon = names.into_iter().find(|n| !n.ends_with("-symbolic")).unwrap_or_else(|| if kind == VolumeKind::Camera { "camera-photo".into() } else { "phone".into() });
    (kind, icon)
}

/// Combine one monitor's `List` reply into [`RemoteVolume`]s.
pub fn remote_volumes(monitor: &RemoteMonitorInfo, volumes: &[WireVolume], mounts: &[WireMount]) -> Vec<RemoteVolume> {
    volumes
        .iter()
        .map(|w| {
            let (kind, icon) = classify(&w.gicon, monitor.default_kind);
            let mount_uri = mounts.iter().find(|m| m.volume_id == w.id || (!w.mount_id.is_empty() && m.id == w.mount_id)).map(|m| m.root_uri.clone());
            RemoteVolume {
                monitor: monitor.dbus_name.clone(),
                id: w.id.clone(),
                name: if w.name.is_empty() { "Untitled".into() } else { w.name.clone() },
                kind,
                icon,
                activation_uri: w.activation_uri.clone(),
                can_mount: w.can_mount,
                mount_uri,
                sort_key: w.sort_key.clone(),
            }
        })
        .collect()
}

fn same_uri(a: &str, b: &str) -> bool {
    !a.is_empty() && a.trim_end_matches('/').eq_ignore_ascii_case(b.trim_end_matches('/'))
}

/// Merge device volumes into the list: a mounted one upgrades the matching GVfs FUSE mount
/// (better name, phone/camera kind and icon); an unmounted one is added as a mountable
/// volume with the id [`RemoteVolume::volume_id`]. Pure.
pub fn merge_into(vols: &mut Vec<Volume>, remote: &[RemoteVolume]) {
    for r in remote {
        let uris: Vec<&str> = [Some(r.activation_uri.as_str()), r.mount_uri.as_deref()].into_iter().flatten().collect();
        if let Some(v) = vols.iter_mut().find(|v| v.uri.as_deref().is_some_and(|u| uris.iter().any(|x| same_uri(x, u)))) {
            v.name = r.name.clone();
            v.kind = r.kind;
            v.icon = r.icon.clone();
            v.removable = true;
            continue;
        }
        let mut v = Volume::blank(r.volume_id(), r.name.clone(), r.kind);
        v.icon = r.icon.clone();
        v.uri = Some(r.activation_uri.clone());
        v.can_mount = r.can_mount;
        v.removable = true;
        v.fs_type = Some("gvfs".into());
        v.sort_key = if r.sort_key.is_empty() { r.name.clone() } else { r.sort_key.clone() };
        vols.push(v);
    }
}

/// Fetch one monitor's list (starting the service by D-Bus activation if needed).
pub async fn list(conn: &Connection, monitor: &RemoteMonitorInfo) -> zbus::Result<Vec<RemoteVolume>> {
    let reply = conn.call_method(Some(monitor.dbus_name.as_str()), PATH, Some(INTERFACE), "List", &()).await?;
    let (_drives, volumes, mounts): (Vec<WireDrive>, Vec<WireVolume>, Vec<WireMount>) = reply.body().deserialize()?;
    Ok(remote_volumes(monitor, &volumes, &mounts))
}

/// Fetch every monitor's list; monitors that aren't available are skipped.
pub async fn list_all(conn: &Connection, monitors: &[RemoteMonitorInfo]) -> Vec<RemoteVolume> {
    let mut out = Vec::new();
    for m in monitors {
        match list(conn, m).await {
            Ok(v) => out.extend(v),
            Err(e) => log::debug!("GVfs monitor {} unavailable: {e}", m.dbus_name),
        }
    }
    out
}

/// Parse a [`Volume::id`] of an unmounted device volume into `(monitor bus name, gvfs id)`.
pub fn parse_volume_id(id: &str) -> Option<(&str, &str)> {
    let rest = id.strip_prefix(ID_PREFIX)?;
    // Bus names contain no ':' (well-known names); the GVfs id may.
    rest.split_once(':')
}

/// The Finder-style error for a failed device mount.
pub fn mount_error(name: &str, detail: &str) -> Error {
    let d = detail.to_lowercase();
    let unlock = format!("Unlock “{name}” and allow access to its files.");
    if d.contains("cancel") {
        Error::new(ErrorKind::Cancelled, format!("Opening “{name}” was cancelled.")).with_detail(detail)
    } else if ["locked", "unlock", "no storage", "access denied", "permission denied", "not allowed", "trust", "pair", "unable to open mtp device"].iter().any(|k| d.contains(k)) {
        Error::new(ErrorKind::PermissionDenied, unlock).with_detail(detail)
    } else if ["busy", "claim", "in use"].iter().any(|k| d.contains(k)) {
        Error::new(ErrorKind::Busy, unlock).with_detail(detail)
    } else if d.contains("timed out") || d.contains("timeout") || d.contains("noreply") {
        Error::new(ErrorKind::Timeout, format!("“{name}” didn’t respond.")).with_detail(detail)
    } else {
        Error::new(ErrorKind::Other, format!("There was a problem opening “{name}”.")).with_detail(detail)
    }
}

/// The local FUSE path of a GVfs location: an entry of `gvfs_dir` whose name decodes to the
/// same URI, else `gio info`.
pub fn local_path_for_uri(uri: &str, gvfs_dir: Option<&Path>) -> Option<PathBuf> {
    if let Some(dir) = gvfs_dir
        && let Ok(rd) = std::fs::read_dir(dir)
    {
        for e in rd.flatten() {
            if let Some(n) = e.file_name().to_str()
                && let Some((_, u, _, _)) = super::mountinfo::parse_gvfs_name(n)
                && same_uri(&u, uri)
            {
                return Some(e.path());
            }
        }
    }
    super::gio::local_path(uri)
}

fn dbus_detail(e: &zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(name, msg, _) => format!("{}: {}", name.as_str(), msg.as_deref().unwrap_or("")),
        other => other.to_string(),
    }
}

fn is_missing_method(e: &zbus::Error) -> bool {
    crate::error::dbus_error_name(e).is_some_and(|n| {
        ["org.freedesktop.DBus.Error.UnknownMethod", "org.freedesktop.DBus.Error.ServiceUnknown", "org.freedesktop.DBus.Error.UnknownObject", "org.freedesktop.DBus.Error.UnknownInterface", "org.freedesktop.DBus.Error.NotSupported"].contains(&n.as_str())
    })
}

/// Mount an unmounted device volume ([`Volume::id`] starting with [`ID_PREFIX`]) and return
/// its local path. Uses the monitor's `VolumeMount`; when the monitor doesn't offer it, falls
/// back to `gio mount <activation URI>`. Blocking (up to `timeout`).
pub fn mount(bus: &Bus, v: &Volume, gvfs_dir: Option<&Path>, timeout: Duration) -> Result<PathBuf> {
    let (monitor, gid) = parse_volume_id(&v.id).ok_or_else(|| Error::new(ErrorKind::NotFound, "The disk can’t be found.").with_detail(v.id.clone()))?;
    let activation = v.uri.clone().unwrap_or_default();
    let r: zbus::Result<Option<String>> = zbus::block_on(async {
        let conn = super::udisks::connect(bus, timeout).await?;
        conn.call_method(Some(monitor), PATH, Some(INTERFACE), "VolumeMount", &(gid, "", 0u32, "")).await?;
        // Find the mount's root URI.
        let info = RemoteMonitorInfo { dbus_name: monitor.to_string(), default_kind: v.kind };
        let vols = list(&conn, &info).await?;
        Ok(vols.into_iter().find(|r| r.id == gid).and_then(|r| r.mount_uri))
    });
    let root = match r {
        Ok(u) => u.unwrap_or_else(|| activation.clone()),
        Err(e) if is_missing_method(&e) && !activation.is_empty() => {
            super::gio::mount_location(&activation, &super::gio::Credentials::default(), timeout).map_err(|g| mount_error(&v.name, g.detail.as_deref().unwrap_or(&g.message)))?;
            activation.clone()
        }
        Err(e) => return Err(mount_error(&v.name, &dbus_detail(&e))),
    };
    local_path_for_uri(&root, gvfs_dir).ok_or_else(|| Error::new(ErrorKind::Other, format!("There was a problem opening “{}”.", v.name)).with_detail(format!("no local path for {root}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_and_kinds() {
        assert_eq!(icon_names(". GThemedIcon phone multimedia-player phone-symbolic"), ["phone", "multimedia-player", "phone-symbolic"]);
        assert_eq!(icon_names("camera-photo"), ["camera-photo"]);
        assert!(icon_names("file:///x.png").is_empty());
        assert_eq!(classify(". GThemedIcon camera-photo", VolumeKind::Phone), (VolumeKind::Camera, "camera-photo".into()));
        assert_eq!(classify(". GThemedIcon multimedia-player", VolumeKind::Camera).0, VolumeKind::Phone);
        assert_eq!(classify("", VolumeKind::Camera), (VolumeKind::Camera, "camera-photo".into()));
        assert_eq!(classify(". GThemedIcon phone-symbolic", VolumeKind::Phone), (VolumeKind::Phone, "phone".into()));
    }

    #[test]
    fn ids_and_errors() {
        let r = RemoteVolume {
            monitor: "org.gtk.vfs.MTPVolumeMonitor".into(),
            id: "0x1:mtp:x".into(),
            name: "Pixel 8".into(),
            kind: VolumeKind::Phone,
            icon: "phone".into(),
            activation_uri: "mtp://Google_Pixel_8_X/".into(),
            can_mount: true,
            mount_uri: None,
            sort_key: String::new(),
        };
        assert_eq!(parse_volume_id(&r.volume_id()), Some(("org.gtk.vfs.MTPVolumeMonitor", "0x1:mtp:x")));
        assert_eq!(mount_error("Pixel 8", "Unable to open MTP device “001,007”").message, "Unlock “Pixel 8” and allow access to its files.");
        assert_eq!(mount_error("Pixel 8", "libmtp: device busy").kind, ErrorKind::Busy);
        assert_eq!(mount_error("Cam", "Connection reset").message, "There was a problem opening “Cam”.");
    }

    #[test]
    fn merge_upgrades_mounted_and_adds_unmounted() {
        let mut vols = super::super::mountinfo::volumes_from_gvfs(Path::new("/run/user/1/gvfs"), &["mtp:host=Google_Pixel_8_X".to_string()]);
        let mk = |id: &str, name: &str, uri: &str, mounted: bool| RemoteVolume {
            monitor: "org.gtk.vfs.MTPVolumeMonitor".into(),
            id: id.into(),
            name: name.into(),
            kind: VolumeKind::Phone,
            icon: "phone".into(),
            activation_uri: uri.into(),
            can_mount: true,
            mount_uri: mounted.then(|| uri.to_string()),
            sort_key: String::new(),
        };
        merge_into(&mut vols, &[mk("a", "Pixel 8", "mtp://Google_Pixel_8_X/", true), mk("b", "Galaxy", "mtp://Samsung_Galaxy_Y/", false)]);
        assert_eq!(vols.len(), 2);
        assert_eq!(vols[0].name, "Pixel 8");
        assert!(vols[0].is_mounted() && vols[0].id.starts_with("gvfs:"));
        assert_eq!(vols[1].id, "gvfs-volume:org.gtk.vfs.MTPVolumeMonitor:b");
        assert!(!vols[1].is_mounted() && vols[1].can_mount && !vols[1].ejectable);
    }

    #[test]
    fn discovers_installed_monitors_only() {
        let t = tempfile::tempdir().unwrap();
        let d = t.path().join("share/gvfs/remote-volume-monitors");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("mtp.monitor"), "[RemoteVolumeMonitor]\nName=GProxyVolumeMonitorMTP\nDBusName=org.gtk.vfs.MTPVolumeMonitor\nIsNative=false\n").unwrap();
        std::fs::write(d.join("udisks2.monitor"), "[RemoteVolumeMonitor]\nName=GProxyVolumeMonitorUDisks2\nDBusName=org.gtk.vfs.UDisks2VolumeMonitor\nIsNative=true\n").unwrap();
        let mut xdg = crate::xdg::XdgDirs::rooted_at(t.path());
        xdg.data_dirs = vec![t.path().join("share")];
        let m = discover_monitors(&xdg);
        assert_eq!(m, vec![RemoteMonitorInfo { dbus_name: "org.gtk.vfs.MTPVolumeMonitor".into(), default_kind: VolumeKind::Phone }]);
    }
}
