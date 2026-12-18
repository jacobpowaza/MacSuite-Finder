//! The volume model and its derivation from UDisks2 objects. Everything here is pure (no I/O),
//! so classification can be tested with hand-written property maps.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// A D-Bus property value, reduced to the shapes UDisks2 uses.
#[derive(Debug, Clone, PartialEq)]
pub enum Prop {
    Bool(bool),
    U64(u64),
    I64(i64),
    Str(String),
    /// An object path (`o`).
    Path(String),
    /// `ay` (device paths are NUL-terminated byte strings).
    Bytes(Vec<u8>),
    /// `aay` (e.g. `MountPoints`).
    ByteArrays(Vec<Vec<u8>>),
    /// `as` / `ao`.
    Strs(Vec<String>),
    Other,
}

/// Interface name -> property name -> value.
pub type Interfaces = HashMap<String, HashMap<String, Prop>>;
/// Object path -> interfaces: the result of `GetManagedObjects`.
pub type ObjectMap = BTreeMap<String, Interfaces>;

pub const BLOCK: &str = "org.freedesktop.UDisks2.Block";
pub const FILESYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
pub const PARTITION: &str = "org.freedesktop.UDisks2.Partition";
pub const DRIVE: &str = "org.freedesktop.UDisks2.Drive";
pub const ENCRYPTED: &str = "org.freedesktop.UDisks2.Encrypted";
pub const LOOP: &str = "org.freedesktop.UDisks2.Loop";

/// Typed access to one object's properties.
#[derive(Clone, Copy)]
pub struct Obj<'a> {
    pub path: &'a str,
    ifaces: &'a Interfaces,
}

impl<'a> Obj<'a> {
    pub fn new(path: &'a str, ifaces: &'a Interfaces) -> Obj<'a> {
        Obj { path, ifaces }
    }

    pub fn has(&self, iface: &str) -> bool {
        self.ifaces.contains_key(iface)
    }

    fn get(&self, iface: &str, prop: &str) -> Option<&'a Prop> {
        self.ifaces.get(iface)?.get(prop)
    }

    pub fn bool(&self, iface: &str, prop: &str) -> bool {
        matches!(self.get(iface, prop), Some(Prop::Bool(true)))
    }

    pub fn u64(&self, iface: &str, prop: &str) -> u64 {
        match self.get(iface, prop) {
            Some(Prop::U64(v)) => *v,
            Some(Prop::I64(v)) => (*v).max(0) as u64,
            _ => 0,
        }
    }

    /// A string or object path; empty strings and the null path `/` are `None`.
    pub fn str(&self, iface: &str, prop: &str) -> Option<&'a str> {
        match self.get(iface, prop) {
            Some(Prop::Str(s)) | Some(Prop::Path(s)) if !s.is_empty() && s != "/" => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn bytes_path(&self, iface: &str, prop: &str) -> Option<PathBuf> {
        match self.get(iface, prop) {
            Some(Prop::Bytes(b)) if b.iter().any(|&c| c != 0) => Some(crate::uri::bytes_to_path(b)),
            _ => None,
        }
    }

    pub fn byte_paths(&self, iface: &str, prop: &str) -> Vec<PathBuf> {
        match self.get(iface, prop) {
            Some(Prop::ByteArrays(v)) => v.iter().filter(|b| b.iter().any(|&c| c != 0)).map(|b| crate::uri::bytes_to_path(b)).collect(),
            _ => Vec::new(),
        }
    }

    pub fn strs(&self, iface: &str, prop: &str) -> Vec<String> {
        match self.get(iface, prop) {
            Some(Prop::Strs(v)) => v.clone(),
            _ => Vec::new(),
        }
    }
}

/// How a volume is attached; decides its icon, section and whether it can be ejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VolumeKind {
    /// A built-in disk.
    Internal,
    /// An external disk (USB/FireWire/Thunderbolt hard drive).
    External,
    /// Removable media: USB sticks, memory cards.
    Removable,
    /// A phone or media player reached through GVfs (MTP, Apple AFC).
    Phone,
    /// A camera reached through GVfs (PTP / gphoto2).
    Camera,
    /// CD/DVD/Blu-ray.
    Optical,
    /// A loop-mounted disk image.
    DiskImage,
    /// A network share (SMB, NFS, SFTP, WebDAV, ...).
    Network,
}

/// A volume as shown in the sidebar and on the desktop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    /// Stable identifier: `udisks:<block object path>`, `mount:<mount point>` or `gvfs:<path>`.
    pub id: String,
    /// Display name (label, partition name, "Untitled" or "<size> Volume").
    pub name: String,
    pub kind: VolumeKind,
    /// Freedesktop icon name.
    pub icon: String,
    /// Device node (`/dev/sdb1`) or remote source (`//server/share`).
    pub device: Option<PathBuf>,
    /// Mount points; the first is the one to show.
    pub mount_points: Vec<PathBuf>,
    pub fs_type: Option<String>,
    pub label: Option<String>,
    pub uuid: Option<String>,
    /// Capacity in bytes (0 if unknown).
    pub size: u64,
    /// Free space available to the user in bytes, when mounted and known.
    pub free: Option<u64>,
    pub read_only: bool,
    /// The medium can be removed (stick, card, disc).
    pub removable: bool,
    /// Finder shows an eject button.
    pub ejectable: bool,
    pub can_mount: bool,
    pub can_unmount: bool,
    /// The drive can be powered off after ejecting (USB).
    pub can_power_off: bool,
    pub encrypted: bool,
    /// An encrypted volume that must be unlocked before it can be mounted.
    pub locked: bool,
    /// `usb`, `sdio`, `ieee1394` or empty.
    pub connection_bus: Option<String>,
    /// Vendor and model of the drive.
    pub drive_model: Option<String>,
    /// UDisks2 object paths (for operations).
    pub block_object: Option<String>,
    pub drive_object: Option<String>,
    /// For an unlocked encrypted volume: the LUKS container's block object.
    pub crypto_object: Option<String>,
    /// For network volumes mounted through GVfs: the URI (`smb://server/share`).
    pub uri: Option<String>,
    /// Drive sort key from UDisks2 (keeps partitions of one disk together).
    pub sort_key: String,
}

impl Volume {
    pub fn mount_point(&self) -> Option<&Path> {
        self.mount_points.first().map(|p| p.as_path())
    }

    pub fn is_mounted(&self) -> bool {
        !self.mount_points.is_empty()
    }

    pub(crate) fn blank(id: String, name: String, kind: VolumeKind) -> Volume {
        Volume {
            id,
            name,
            kind,
            icon: String::new(),
            device: None,
            mount_points: Vec::new(),
            fs_type: None,
            label: None,
            uuid: None,
            size: 0,
            free: None,
            read_only: false,
            removable: false,
            ejectable: false,
            can_mount: false,
            can_unmount: false,
            can_power_off: false,
            encrypted: false,
            locked: false,
            connection_bus: None,
            drive_model: None,
            block_object: None,
            drive_object: None,
            crypto_object: None,
            uri: None,
            sort_key: String::new(),
        }
    }
}

/// Finder-style decimal size: `16 GB`, `15.5 GB`, `500.1 GB`, `2 TB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["bytes", "KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return format!("{bytes} bytes");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1000.0 && u < UNITS.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    let r = (v * 10.0).round() / 10.0;
    if r.fract() == 0.0 { format!("{} {}", r as u64, UNITS[u]) } else { format!("{r:.1} {}", UNITS[u]) }
}

/// Whether a mount point is somewhere users expect to see volumes: `/media/…`, `/run/media/…`,
/// `/mnt/…`, inside the home directory, or in the GVfs FUSE directory. Paths with a dot-hidden
/// component are excluded, as GLib does.
pub fn is_user_visible_mount(mount: &Path, home: &Path) -> bool {
    if mount.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with('.') && s != "." && s != "..")) {
        return false;
    }
    let under = |p: &str| mount.starts_with(p) && mount != Path::new(p);
    if under("/media") || under("/run/media") || under("/mnt") {
        return true;
    }
    home != Path::new("/") && mount.starts_with(home) && mount != home
}

/// Partition types that never appear as volumes (GPT GUIDs and MBR ids): EFI system, BIOS boot,
/// Microsoft reserved, Windows recovery, swap, extended containers, and similar.
pub fn is_hidden_partition_type(t: &str) -> bool {
    const HIDDEN: &[&str] = &[
        "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", // EFI system
        "21686148-6449-6e6f-744e-656564454649", // BIOS boot
        "e3c9e316-0b5c-4db8-817d-f92df00215ae", // Microsoft reserved
        "de94bba4-06d1-4d40-a16a-bfd50179d6ac", // Windows recovery
        "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", // Linux swap
        "bc13c2ff-59e6-4262-a352-b275fd6f7172", // XBOOTLDR / Linux extended boot
        "9e1a2d38-c612-4316-aa26-8b49521e5a8b", // PReP boot
        "024dee41-33e7-11d3-9d69-0008c781f39f", // MBR partition scheme
        "426f6f74-0000-11aa-aa11-00306543ecac", // Apple boot
        "5265636f-7665-11aa-aa11-00306543ecac", // Apple recovery
        "0xef", "0x82", "0x05", "0x0f", "0x85", "0x27", "0x12", "0x84", "0xde",
    ];
    let t = t.to_ascii_lowercase();
    HIDDEN.contains(&t.as_str())
}

/// Inputs to classification besides the UDisks2 objects.
#[derive(Debug, Clone)]
pub struct ClassifyContext {
    pub home: PathBuf,
    pub uid: u32,
}

impl Default for ClassifyContext {
    fn default() -> Self {
        // SAFETY: getuid has no failure modes.
        ClassifyContext { home: crate::xdg::home_dir(), uid: unsafe { libc::getuid() } }
    }
}

fn drive_info<'a>(objects: &'a ObjectMap, drive_path: Option<&str>) -> Option<(String, Obj<'a>)> {
    let (k, ifaces) = objects.get_key_value(drive_path?)?;
    ifaces.contains_key(DRIVE).then(|| (k.clone(), Obj::new(k.as_str(), ifaces)))
}

/// Volumes for the UDisks2 objects, filtered the way GNOME Files does:
///
/// * `HintIgnore` devices are never shown;
/// * only filesystems, LUKS containers (locked; an unlocked one is represented by its cleartext
///   filesystem) and optical media (audio/blank discs) qualify — swap, RAID/LVM members and
///   partition tables don't;
/// * EFI, BIOS boot, recovery, reserved and swap partition types are hidden;
/// * mounted filesystems are shown only if a mount point is user-visible
///   ([`is_user_visible_mount`]), which hides `/`, `/boot`, `/home` and friends;
/// * unmounted filesystems are shown (they can be mounted), except loop devices set up by
///   other users or by snapd.
pub fn volumes_from_objects(objects: &ObjectMap, ctx: &ClassifyContext) -> Vec<Volume> {
    let mut out = Vec::new();
    for (path, ifaces) in objects {
        let o = Obj::new(path, ifaces);
        if !o.has(BLOCK) || o.bool(BLOCK, "HintIgnore") {
            continue;
        }
        let usage = o.str(BLOCK, "IdUsage").unwrap_or("");
        // For a cleartext device, drive/partition information lives on the LUKS container.
        let crypto_backing = o.str(BLOCK, "CryptoBackingDevice").and_then(|p| objects.get_key_value(p)).map(|(k, v)| Obj::new(k, v));
        let physical = crypto_backing.unwrap_or(o);
        let drive = drive_info(objects, physical.str(BLOCK, "Drive"));
        let drive_obj = drive.as_ref().map(|(_, d)| *d);
        let optical_drive = drive_obj.is_some_and(|d| d.bool(DRIVE, "Optical") || d.strs(DRIVE, "MediaCompatibility").iter().any(|m| m.starts_with("optical")));

        let mut locked = false;
        let encrypted = usage == "crypto" || crypto_backing.is_some();
        match usage {
            "filesystem" => {}
            "crypto" => {
                // Unlocked containers are represented by their cleartext device.
                if o.str(ENCRYPTED, "CleartextDevice").is_some_and(|c| objects.contains_key(c)) {
                    continue;
                }
                locked = true;
            }
            "" if optical_drive && !physical.has(PARTITION) => {
                // Audio CD or blank disc: no filesystem, but it can be ejected.
                let d = drive_obj.expect("optical drive");
                if !d.bool(DRIVE, "OpticalBlank") && d.u64(DRIVE, "OpticalNumAudioTracks") == 0 {
                    continue;
                }
            }
            _ => continue,
        }
        if physical.has(PARTITION) && (physical.bool(PARTITION, "IsContainer") || physical.str(PARTITION, "Type").is_some_and(is_hidden_partition_type)) {
            continue;
        }
        if usage == "filesystem" && o.str(BLOCK, "IdType") == Some("swap") {
            continue;
        }
        let is_loop = physical.has(LOOP);
        if is_loop {
            let backing = physical.bytes_path(LOOP, "BackingFile");
            if physical.u64(LOOP, "SetupByUID") != ctx.uid as u64 && physical.bool(BLOCK, "HintSystem") {
                continue;
            }
            if backing.as_deref().is_some_and(|b| b.starts_with("/var/lib/snapd") || b.starts_with("/snap")) {
                continue;
            }
        }
        let mount_points = o.byte_paths(FILESYSTEM, "MountPoints");
        if !mount_points.is_empty() && !mount_points.iter().any(|m| is_user_visible_mount(m, &ctx.home)) {
            continue;
        }

        let bus = drive_obj.and_then(|d| d.str(DRIVE, "ConnectionBus")).map(String::from);
        let drive_removable = drive_obj.is_some_and(|d| d.bool(DRIVE, "Removable") || d.bool(DRIVE, "MediaRemovable"));
        let kind = if optical_drive {
            VolumeKind::Optical
        } else if is_loop {
            VolumeKind::DiskImage
        } else if drive_removable || bus.as_deref() == Some("sdio") {
            VolumeKind::Removable
        } else if matches!(bus.as_deref(), Some("usb") | Some("ieee1394")) {
            VolumeKind::External
        } else {
            VolumeKind::Internal
        };
        let media = drive_obj.and_then(|d| d.str(DRIVE, "Media")).unwrap_or("");
        let icon = o
            .str(BLOCK, "HintIconName")
            .or_else(|| physical.str(BLOCK, "HintIconName"))
            .map(String::from)
            .unwrap_or_else(|| {
                match kind {
                    VolumeKind::Optical => "media-optical",
                    VolumeKind::DiskImage => "media-optical",
                    VolumeKind::Removable if media.starts_with("flash") || bus.as_deref() == Some("sdio") => "media-flash",
                    VolumeKind::Removable if bus.as_deref() == Some("usb") => "drive-removable-media-usb",
                    VolumeKind::Removable => "drive-removable-media",
                    VolumeKind::External => "drive-harddisk-usb",
                    VolumeKind::Phone => "phone",
                    VolumeKind::Camera => "camera-photo",
                    VolumeKind::Internal | VolumeKind::Network => "drive-harddisk",
                }
                .to_string()
            });

        let size = [o.u64(BLOCK, "Size"), o.u64(FILESYSTEM, "Size"), physical.u64(BLOCK, "Size")].into_iter().find(|&s| s > 0).unwrap_or(0);
        let label = o.str(BLOCK, "IdLabel").or_else(|| o.str(BLOCK, "HintName")).map(String::from);
        let part_name = physical.str(PARTITION, "Name").map(String::from);
        let name = if let Some(l) = &label {
            l.clone()
        } else if let Some(n) = &part_name {
            n.clone()
        } else if kind == VolumeKind::Optical && usage.is_empty() {
            let d = drive_obj.expect("optical drive");
            if d.u64(DRIVE, "OpticalNumAudioTracks") > 0 { "Audio CD".into() } else { "Blank Disc".into() }
        } else if locked {
            if size > 0 { format!("{} Encrypted", format_size(size)) } else { "Encrypted Volume".into() }
        } else if matches!(kind, VolumeKind::Removable | VolumeKind::External | VolumeKind::Optical) || size == 0 {
            "Untitled".into()
        } else {
            format!("{} Volume", format_size(size))
        };

        let has_fs = o.has(FILESYSTEM);
        let mounted = !mount_points.is_empty();
        let can_power_off = drive_obj.is_some_and(|d| d.bool(DRIVE, "CanPowerOff"));
        let drive_ejectable = drive_obj.is_some_and(|d| d.bool(DRIVE, "Ejectable"));
        let mut v = Volume::blank(format!("udisks:{path}"), name, kind);
        v.icon = icon;
        v.device = o.bytes_path(BLOCK, "PreferredDevice").or_else(|| o.bytes_path(BLOCK, "Device"));
        v.mount_points = mount_points;
        v.fs_type = o.str(BLOCK, "IdType").map(String::from);
        v.label = label;
        v.uuid = o.str(BLOCK, "IdUUID").map(String::from);
        v.size = size;
        v.read_only = o.bool(BLOCK, "ReadOnly");
        v.removable = drive_removable || optical_drive;
        v.ejectable = kind != VolumeKind::Internal && (mounted || drive_ejectable || can_power_off || is_loop || locked || optical_drive);
        v.can_mount = has_fs && !mounted;
        v.can_unmount = mounted;
        v.can_power_off = can_power_off;
        v.encrypted = encrypted;
        v.locked = locked;
        v.connection_bus = bus;
        v.drive_model = drive_obj.map(|d| {
            [d.str(DRIVE, "Vendor"), d.str(DRIVE, "Model")].into_iter().flatten().map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")
        });
        v.block_object = Some(path.clone());
        v.drive_object = drive.as_ref().map(|(p, _)| p.clone());
        v.crypto_object = crypto_backing.map(|c| c.path.to_string());
        v.sort_key = drive_obj.and_then(|d| d.str(DRIVE, "SortKey")).unwrap_or("").to_string() + path;
        out.push(v);
    }
    out
}

/// Order volumes as Finder lists them: by kind, then disk, then name.
pub fn sort_volumes(v: &mut [Volume]) {
    v.sort_by(|a, b| a.kind.cmp(&b.kind).then_with(|| a.sort_key.cmp(&b.sort_key)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
}

/// Block object paths that belong to the same drive as `block` (all its partitions, the
/// cleartext devices of its LUKS containers), including `block` itself.
pub fn blocks_of_drive(objects: &ObjectMap, drive: &str) -> Vec<String> {
    let mut v: Vec<String> = objects.iter().filter(|(_, i)| Obj::new("", i).str(BLOCK, "Drive") == Some(drive)).map(|(p, _)| p.clone()).collect();
    let cleartext: Vec<String> = objects.iter().filter(|(_, i)| Obj::new("", i).str(BLOCK, "CryptoBackingDevice").is_some_and(|b| v.iter().any(|x| x == b))).map(|(p, _)| p.clone()).collect();
    v.extend(cleartext);
    v
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn bytes(s: &str) -> Prop {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        Prop::Bytes(b)
    }

    pub fn mounts(m: &[&str]) -> Prop {
        Prop::ByteArrays(
            m.iter()
                .map(|s| {
                    let mut b = s.as_bytes().to_vec();
                    b.push(0);
                    b
                })
                .collect(),
        )
    }

    pub fn s(v: &str) -> Prop {
        Prop::Str(v.into())
    }

    pub fn obj(entries: &[(&str, &[(&str, Prop)])]) -> Interfaces {
        entries.iter().map(|(i, props)| (i.to_string(), props.iter().map(|(k, v)| (k.to_string(), v.clone())).collect())).collect()
    }

    const BD: &str = "/org/freedesktop/UDisks2/block_devices/";
    const DR: &str = "/org/freedesktop/UDisks2/drives/";

    /// A laptop with an NVMe disk (EFI, root, home, Windows), a USB stick, a USB hard disk with
    /// a LUKS partition, an SD card, a DVD drive with an audio CD and a snap loop device.
    pub fn sample() -> ObjectMap {
        let mut m = ObjectMap::new();
        let mut add = |p: String, i: Interfaces| {
            m.insert(p, i);
        };
        let nvme = format!("{DR}Samsung_SSD");
        add(nvme.clone(), obj(&[(DRIVE, &[("Vendor", s("")), ("Model", s("Samsung SSD 980")), ("ConnectionBus", s("")), ("Removable", Prop::Bool(false)), ("SortKey", s("00coldplug/00fixed/nvme0n1"))])]));
        let part = |dev: &str, drive: &str, usage: &str, ty: &str, label: &str, ptype: &str, mps: &[&str], size: u64| {
            let mut i = obj(&[
                (BLOCK, &[("Device", bytes(&format!("/dev/{dev}"))), ("Drive", Prop::Path(drive.into())), ("IdUsage", s(usage)), ("IdType", s(ty)), ("IdLabel", s(label)), ("Size", Prop::U64(size)), ("HintSystem", Prop::Bool(drive.contains("Samsung")))]),
                (PARTITION, &[("Type", s(ptype)), ("Name", s(""))]),
            ]);
            if usage == "filesystem" {
                i.insert(FILESYSTEM.into(), [("MountPoints".to_string(), mounts(mps))].into_iter().collect());
            }
            i
        };
        add(format!("{BD}nvme0n1p1"), part("nvme0n1p1", &nvme, "filesystem", "vfat", "", "c12a7328-f81f-11d2-ba4b-00a0c93ec93b", &["/boot/efi"], 500_000_000));
        add(format!("{BD}nvme0n1p2"), part("nvme0n1p2", &nvme, "filesystem", "ext4", "", "0fc63daf-8483-4772-8e79-3d69d8477de4", &["/"], 100_000_000_000));
        add(format!("{BD}nvme0n1p3"), part("nvme0n1p3", &nvme, "filesystem", "ext4", "home", "0fc63daf-8483-4772-8e79-3d69d8477de4", &["/home"], 300_000_000_000));
        add(format!("{BD}nvme0n1p4"), part("nvme0n1p4", &nvme, "filesystem", "ntfs", "", "ebd0a0a2-b9e5-4433-87c0-68b6b72699c7", &[], 120_000_000_000));
        add(format!("{BD}nvme0n1p5"), part("nvme0n1p5", &nvme, "other", "swap", "", "0657fd6d-a4ab-43c4-84e5-0933c84b4f4f", &[], 8_000_000_000));
        add(format!("{BD}nvme0n1"), obj(&[(BLOCK, &[("Drive", Prop::Path(nvme.clone())), ("IdUsage", s("")), ("Size", Prop::U64(512_000_000_000))])]));

        let stick = format!("{DR}SanDisk_Cruzer");
        add(stick.clone(), obj(&[(DRIVE, &[("Vendor", s("SanDisk")), ("Model", s("Cruzer")), ("ConnectionBus", s("usb")), ("Removable", Prop::Bool(true)), ("CanPowerOff", Prop::Bool(true)), ("SortKey", s("01hotplug/sdb"))])]));
        add(format!("{BD}sdb1"), part("sdb1", &stick, "filesystem", "vfat", "", "0x0c", &["/run/media/user/1234-ABCD"], 16_000_000_000));

        let hdd = format!("{DR}WD_Passport");
        add(hdd.clone(), obj(&[(DRIVE, &[("Vendor", s("WD")), ("Model", s("My Passport")), ("ConnectionBus", s("usb")), ("Removable", Prop::Bool(false)), ("CanPowerOff", Prop::Bool(true)), ("SortKey", s("01hotplug/sdc"))])]));
        let mut luks = part("sdc1", &hdd, "crypto", "crypto_LUKS", "", "0fc63daf-8483-4772-8e79-3d69d8477de4", &[], 1_000_000_000_000);
        luks.insert(ENCRYPTED.into(), [("CleartextDevice".to_string(), Prop::Path("/".into()))].into_iter().collect());
        add(format!("{BD}sdc1"), luks);
        let mut luks2 = part("sdc2", &hdd, "crypto", "crypto_LUKS", "", "0fc63daf-8483-4772-8e79-3d69d8477de4", &[], 1_000_000_000_000);
        luks2.insert(ENCRYPTED.into(), [("CleartextDevice".to_string(), Prop::Path(format!("{BD}dm_2d0")))].into_iter().collect());
        add(format!("{BD}sdc2"), luks2);
        add(
            format!("{BD}dm_2d0"),
            obj(&[
                (BLOCK, &[("Device", bytes("/dev/dm-0")), ("Drive", Prop::Path("/".into())), ("IdUsage", s("filesystem")), ("IdType", s("ext4")), ("IdLabel", s("Backup")), ("Size", Prop::U64(999_000_000_000)), ("CryptoBackingDevice", Prop::Path(format!("{BD}sdc2")))]),
                (FILESYSTEM, &[("MountPoints", mounts(&["/run/media/user/Backup"]))]),
            ]),
        );

        let card = format!("{DR}Card_Reader");
        add(card.clone(), obj(&[(DRIVE, &[("ConnectionBus", s("sdio")), ("Media", s("flash_sd")), ("MediaRemovable", Prop::Bool(true)), ("Ejectable", Prop::Bool(false))])]));
        add(format!("{BD}mmcblk0p1"), part("mmcblk0p1", &card, "filesystem", "exfat", "CAMERA", "0x07", &[], 64_000_000_000));

        let dvd = format!("{DR}DVD");
        add(dvd.clone(), obj(&[(DRIVE, &[("Optical", Prop::Bool(true)), ("MediaAvailable", Prop::Bool(true)), ("OpticalNumAudioTracks", Prop::U64(12)), ("Ejectable", Prop::Bool(true)), ("MediaRemovable", Prop::Bool(true))])]));
        add(format!("{BD}sr0"), obj(&[(BLOCK, &[("Device", bytes("/dev/sr0")), ("Drive", Prop::Path(dvd.clone())), ("IdUsage", s(""))])]));

        add(
            format!("{BD}loop0"),
            obj(&[
                (BLOCK, &[("Device", bytes("/dev/loop0")), ("IdUsage", s("filesystem")), ("IdType", s("squashfs")), ("HintSystem", Prop::Bool(true))]),
                (LOOP, &[("BackingFile", bytes("/var/lib/snapd/snaps/core_1.snap")), ("SetupByUID", Prop::U64(0))]),
                (FILESYSTEM, &[("MountPoints", mounts(&["/snap/core/1"]))]),
            ]),
        );
        add(
            format!("{BD}loop1"),
            obj(&[
                (BLOCK, &[("Device", bytes("/dev/loop1")), ("IdUsage", s("filesystem")), ("IdType", s("iso9660")), ("IdLabel", s("Ubuntu 24.04")), ("HintSystem", Prop::Bool(true))]),
                (LOOP, &[("BackingFile", bytes("/home/user/Downloads/ubuntu.iso")), ("SetupByUID", Prop::U64(1000))]),
                (FILESYSTEM, &[("MountPoints", mounts(&[]))]),
            ]),
        );
        m
    }

    #[test]
    fn classification() {
        let ctx = ClassifyContext { home: "/home/user".into(), uid: 1000 };
        let mut v = volumes_from_objects(&sample(), &ctx);
        sort_volumes(&mut v);
        let summary: Vec<(String, VolumeKind)> = v.iter().map(|v| (v.name.clone(), v.kind)).collect();
        let expected: Vec<(String, VolumeKind)> = [
            ("120 GB Volume", VolumeKind::Internal),
            ("Backup", VolumeKind::External),
            ("1 TB Encrypted", VolumeKind::External),
            ("CAMERA", VolumeKind::Removable),
            ("Untitled", VolumeKind::Removable),
            ("Audio CD", VolumeKind::Optical),
            ("Ubuntu 24.04", VolumeKind::DiskImage),
        ]
        .into_iter()
        .map(|(n, k)| (n.to_string(), k))
        .collect();
        assert_eq!(summary, expected);
        let by = |n: &str| v.iter().find(|x| x.name == n).unwrap();
        let win = by("120 GB Volume");
        assert!(win.can_mount && !win.ejectable && !win.can_unmount);
        let stick = v.iter().find(|x| x.kind == VolumeKind::Removable && x.name == "Untitled").unwrap();
        assert_eq!(stick.icon, "drive-removable-media-usb");
        assert!(stick.ejectable && stick.can_unmount && stick.can_power_off && stick.removable);
        assert_eq!(stick.mount_point(), Some(Path::new("/run/media/user/1234-ABCD")));
        assert_eq!(stick.device.as_deref(), Some(Path::new("/dev/sdb1")));
        assert_eq!(stick.drive_model.as_deref(), Some("SanDisk Cruzer"));
        let backup = by("Backup");
        assert!(backup.encrypted && !backup.locked);
        assert_eq!(backup.crypto_object.as_deref(), Some("/org/freedesktop/UDisks2/block_devices/sdc2"));
        assert_eq!(backup.drive_object.as_deref(), Some("/org/freedesktop/UDisks2/drives/WD_Passport"));
        assert_eq!(backup.icon, "drive-harddisk-usb");
        let locked = by("1 TB Encrypted");
        assert!(locked.locked && locked.ejectable && !locked.can_mount);
        assert_eq!(by("CAMERA").icon, "media-flash");
        assert!(by("Audio CD").ejectable);
        let iso = by("Ubuntu 24.04");
        assert!(iso.ejectable && iso.can_mount);

        let blocks = blocks_of_drive(&sample(), "/org/freedesktop/UDisks2/drives/WD_Passport");
        assert_eq!(blocks.len(), 3);
    }

    #[test]
    fn visibility_and_sizes() {
        let home = Path::new("/home/u");
        assert!(is_user_visible_mount(Path::new("/media/u/STICK"), home));
        assert!(is_user_visible_mount(Path::new("/run/media/u/STICK"), home));
        assert!(is_user_visible_mount(Path::new("/mnt/data"), home));
        assert!(is_user_visible_mount(Path::new("/home/u/remote"), home));
        assert!(!is_user_visible_mount(Path::new("/home/u"), home));
        assert!(!is_user_visible_mount(Path::new("/home/u/.cache/x"), home));
        assert!(!is_user_visible_mount(Path::new("/"), home));
        assert!(!is_user_visible_mount(Path::new("/boot"), home));
        assert!(!is_user_visible_mount(Path::new("/mnt"), home));
        assert_eq!(format_size(16_000_000_000), "16 GB");
        assert_eq!(format_size(15_540_000_000), "15.5 GB");
        assert_eq!(format_size(999), "999 bytes");
        assert_eq!(format_size(2_000_000_000_000), "2 TB");
        assert!(is_hidden_partition_type("C12A7328-F81F-11D2-BA4B-00A0C93EC93B"));
        assert!(!is_hidden_partition_type("0fc63daf-8483-4772-8e79-3d69d8477de4"));
    }
}
