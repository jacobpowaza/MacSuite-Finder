//! UDisks2 over D-Bus: fetching objects, applying change signals, and the volume operations.
//!
//! The `pub fn`s here block the calling thread (each opens its own bus connection and runs it
//! with `zbus::block_on`); mounting and unlocking may wait for the user to answer a polkit
//! authentication dialog. Call them from worker threads — `VolumeMonitor` does.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use zbus::{Connection, OwnedObjectPath, OwnedVariant, Variant};

use super::model::{self, BLOCK, DRIVE, ENCRYPTED, FILESYSTEM, Interfaces, LOOP, ObjectMap, Obj, Prop, Volume};
use crate::error::{Error, ErrorKind, Result};

pub const SERVICE: &str = "org.freedesktop.UDisks2";
pub const ROOT: &str = "/org/freedesktop/UDisks2";

/// Which message bus to talk to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Bus {
    /// The system bus (where UDisks2 lives).
    #[default]
    System,
    /// An explicit bus address (tests, containers).
    Address(String),
    /// The user's session bus (GVfs volume monitors, the Secret Service).
    Session,
}

/// Open a connection. `timeout` bounds every method call (long for operations that may wait
/// for polkit authentication).
pub async fn connect(bus: &Bus, timeout: Duration) -> zbus::Result<Connection> {
    let b = match bus {
        Bus::System => zbus::connection::Builder::system(),
        Bus::Address(a) => zbus::connection::Builder::address(a.as_str()),
        Bus::Session => zbus::connection::Builder::session(),
    };
    b.method_timeout(timeout).build().await
}

/// Convert a D-Bus value to a [`Prop`].
pub fn to_prop(v: &Variant<'_>) -> Prop {
    match v {
        Variant::Bool(b) => Prop::Bool(*b),
        Variant::U8(x) => Prop::U64(*x as u64),
        Variant::U16(x) => Prop::U64(*x as u64),
        Variant::U32(x) => Prop::U64(*x as u64),
        Variant::U64(x) => Prop::U64(*x),
        Variant::I16(x) => Prop::I64(*x as i64),
        Variant::I32(x) => Prop::I64(*x as i64),
        Variant::I64(x) => Prop::I64(*x),
        Variant::Str(s) => Prop::Str(s.to_string()),
        Variant::ObjectPath(p) => Prop::Path(p.as_str().to_string()),
        Variant::Variant(inner) => to_prop(inner),
        Variant::Array(a) => match a.element_signature().to_string().as_str() {
            "y" => Prop::Bytes(a.inner().iter().filter_map(|e| if let Variant::U8(b) = e { Some(*b) } else { None }).collect()),
            "ay" => Prop::ByteArrays(
                a.inner().iter().filter_map(|e| if let Variant::Array(x) = e { Some(x.inner().iter().filter_map(|b| if let Variant::U8(b) = b { Some(*b) } else { None }).collect()) } else { None }).collect(),
            ),
            "s" | "o" => Prop::Strs(
                a.inner()
                    .iter()
                    .filter_map(|e| match e {
                        Variant::Str(s) => Some(s.to_string()),
                        Variant::ObjectPath(p) => Some(p.as_str().to_string()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => Prop::Other,
        },
        _ => Prop::Other,
    }
}

fn convert_props(raw: &HashMap<String, OwnedVariant>) -> HashMap<String, Prop> {
    raw.iter().map(|(k, v)| (k.clone(), to_prop(v))).collect()
}

fn convert_ifaces(raw: &HashMap<String, HashMap<String, OwnedVariant>>) -> Interfaces {
    raw.iter().filter(|(i, _)| i.starts_with("org.freedesktop.UDisks2.")).map(|(i, p)| (i.clone(), convert_props(p))).collect()
}

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>>;

/// `GetManagedObjects` on the UDisks2 object manager (activates the service if needed).
pub async fn get_managed_objects(conn: &Connection) -> zbus::Result<ObjectMap> {
    let reply = conn.call_method(Some(SERVICE), ROOT, Some("org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()).await?;
    let objs: ManagedObjects = reply.body().deserialize()?;
    Ok(objs.iter().map(|(p, i)| (p.as_str().to_string(), convert_ifaces(i))).collect())
}

/// Apply an `ObjectManager`/`Properties` signal to the model. Returns `Some(true)` if the model
/// changed, `Some(false)` if the signal was irrelevant and `None` if the whole model must be
/// fetched again (UDisks2 restarted).
pub fn apply_signal(objects: &mut ObjectMap, msg: &zbus::Message) -> Option<bool> {
    let hdr = msg.header();
    let member = hdr.member().map(|m| m.to_string()).unwrap_or_default();
    let path = hdr.path().map(|p| p.as_str().to_string()).unwrap_or_default();
    match member.as_str() {
        "InterfacesAdded" => {
            let (p, ifaces): (OwnedObjectPath, HashMap<String, HashMap<String, OwnedVariant>>) = msg.body().deserialize().ok()?;
            let entry = objects.entry(p.as_str().to_string()).or_default();
            entry.extend(convert_ifaces(&ifaces));
            Some(true)
        }
        "InterfacesRemoved" => {
            let (p, names): (OwnedObjectPath, Vec<String>) = msg.body().deserialize().ok()?;
            let key = p.as_str().to_string();
            if let Some(o) = objects.get_mut(&key) {
                for n in names {
                    o.remove(&n);
                }
                if o.is_empty() {
                    objects.remove(&key);
                }
            }
            Some(true)
        }
        "PropertiesChanged" => {
            let (iface, changed, invalidated): (String, HashMap<String, OwnedVariant>, Vec<String>) = msg.body().deserialize().ok()?;
            let Some(props) = objects.get_mut(&path).and_then(|o| o.get_mut(&iface)) else { return Some(false) };
            props.extend(convert_props(&changed));
            for k in invalidated {
                props.remove(&k);
            }
            Some(true)
        }
        "NameOwnerChanged" => None,
        _ => Some(false),
    }
}

/// The operation an error message is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Mount,
    Unmount,
    Eject,
    Rename,
    Unlock,
    Lock,
}

impl Op {
    fn verb(self) -> &'static str {
        match self {
            Op::Mount => "mount",
            Op::Unmount => "unmount",
            Op::Eject => "eject",
            Op::Rename => "rename",
            Op::Unlock => "unlock",
            Op::Lock => "lock",
        }
    }

    fn past(self) -> &'static str {
        match self {
            Op::Mount => "mounted",
            Op::Unmount => "unmounted",
            Op::Eject => "ejected",
            Op::Rename => "renamed",
            Op::Unlock => "unlocked",
            Op::Lock => "locked",
        }
    }
}

/// Map a D-Bus failure to a Finder-style error. `mount_points` are scanned for busy processes
/// when the device is busy.
pub fn map_error(e: &zbus::Error, op: Op, name: &str, mount_points: &[PathBuf]) -> Error {
    let (ename, desc) = match e {
        zbus::Error::MethodError(n, d, _) => (n.as_str().to_string(), d.clone().unwrap_or_default()),
        other => (String::new(), other.to_string()),
    };
    let ldesc = desc.to_lowercase();
    let kind = if ename.ends_with(".DeviceBusy") || ldesc.contains("target is busy") || ldesc.contains("device is busy") || ldesc.contains("resource busy") {
        ErrorKind::Busy
    } else if ename.ends_with(".NotAuthorizedDismissed") || ename.ends_with(".Cancelled") {
        ErrorKind::Cancelled
    } else if ename.ends_with(".NotAuthorized") || ename.ends_with(".NotAuthorizedCanObtain") || ename.ends_with(".AccessDenied") {
        ErrorKind::PermissionDenied
    } else if op == Op::Unlock && (ldesc.contains("no key available") || ldesc.contains("passphrase") || ldesc.contains("operation not permitted")) {
        ErrorKind::WrongPassphrase
    } else if ename.ends_with(".ServiceUnknown") || ename.ends_with(".NameHasNoOwner") || ename.ends_with(".UnknownMethod") || ename.ends_with(".NotSupported") {
        ErrorKind::Unsupported
    } else if ename.ends_with(".NoReply") || ename.ends_with(".Timeout") || ename.ends_with(".TimedOut") || ename.ends_with(".Timedout") {
        ErrorKind::Timeout
    } else {
        ErrorKind::DBus
    };
    let message = match kind {
        ErrorKind::Busy => format!("The disk “{name}” wasn’t {} because one or more programs may be using it.", op.past()),
        ErrorKind::Cancelled => format!("The disk “{name}” wasn’t {}.", op.past()),
        ErrorKind::PermissionDenied => format!("You don’t have permission to {} “{name}”.", op.verb()),
        ErrorKind::WrongPassphrase => format!("The password for “{name}” is incorrect."),
        _ => format!("The disk “{name}” couldn’t be {}.", op.past()),
    };
    let mut err = Error::new(kind, message).with_detail(if ename.is_empty() { desc } else { format!("{ename}: {desc}") });
    if kind == ErrorKind::Busy {
        err.busy_processes = super::busy::processes_using(mount_points);
    }
    err
}

fn interactive_options() -> HashMap<&'static str, OwnedVariant> {
    HashMap::from([("auth.no_user_interaction", OwnedVariant::from(false))])
}

/// Long timeout for calls that may wait for a polkit dialog.
const OP_TIMEOUT: Duration = Duration::from_secs(600);

async fn call(conn: &Connection, path: &str, iface: &str, method: &str, body: &(impl zbus::export::serde::Serialize + zbus::DynamicType)) -> zbus::Result<zbus::Message> {
    conn.call_method(Some(SERVICE), path, Some(iface), method, body).await
}

fn unknown(v: &Volume, op: Op) -> Error {
    Error::new(ErrorKind::Unsupported, format!("The disk “{}” couldn’t be {}.", v.name, op.past())).with_detail("not a UDisks2 volume")
}

async fn mount_block(conn: &Connection, block: &str) -> zbus::Result<PathBuf> {
    let reply = call(conn, block, FILESYSTEM, "Mount", &(interactive_options(),)).await?;
    let p: String = reply.body().deserialize()?;
    Ok(PathBuf::from(p))
}

async fn unmount_block(conn: &Connection, block: &str) -> zbus::Result<()> {
    match call(conn, block, FILESYSTEM, "Unmount", &(interactive_options(),)).await {
        Err(zbus::Error::MethodError(n, _, _)) if n.as_str().ends_with(".NotMounted") => Ok(()),
        r => r.map(|_| ()),
    }
}

/// Mount a volume's filesystem. Returns the mount point. Blocking.
pub fn mount(bus: &Bus, v: &Volume) -> Result<PathBuf> {
    let block = v.block_object.clone().ok_or_else(|| unknown(v, Op::Mount))?;
    zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        match mount_block(&conn, &block).await {
            Err(zbus::Error::MethodError(n, _, _)) if n.as_str().ends_with(".AlreadyMounted") => {
                let objs = get_managed_objects(&conn).await?;
                Ok(objs.get(&block).map(|i| Obj::new(&block, i).byte_paths(FILESYSTEM, "MountPoints")).and_then(|m| m.into_iter().next()).unwrap_or_default())
            }
            r => r,
        }
    })
    .map_err(|e| map_error(&e, Op::Mount, &v.name, &[]))
}

/// Unmount a volume (every mount point). Blocking.
pub fn unmount(bus: &Bus, v: &Volume) -> Result<()> {
    let block = v.block_object.clone().ok_or_else(|| unknown(v, Op::Unmount))?;
    zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        unmount_block(&conn, &block).await
    })
    .map_err(|e| map_error(&e, Op::Unmount, &v.name, &v.mount_points))
}

/// Eject like Finder: unmount every filesystem on the volume's drive, lock its unlocked LUKS
/// containers, then detach a disk image (`Loop.Delete`), eject removable media
/// (`Drive.Eject`) or power the drive off (`Drive.PowerOff`, for USB disks and sticks).
/// Blocking.
pub fn eject(bus: &Bus, v: &Volume) -> Result<()> {
    let block = v.block_object.clone().ok_or_else(|| unknown(v, Op::Eject))?;
    let name = v.name.clone();
    let mut busy_paths: Vec<PathBuf> = Vec::new();
    let res = zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        let objs = get_managed_objects(&conn).await?;
        let blocks: Vec<String> = match &v.drive_object {
            Some(d) => model::blocks_of_drive(&objs, d),
            None => [Some(block.clone()), v.crypto_object.clone()].into_iter().flatten().collect(),
        };
        // Cleartext filesystems first, then the rest.
        let mut order = blocks.clone();
        order.sort_by_key(|b| objs.get(b).is_some_and(|i| !Obj::new(b, i).str(BLOCK, "CryptoBackingDevice").is_some()));
        for b in &order {
            let Some(i) = objs.get(b) else { continue };
            let o = Obj::new(b, i);
            let mps = o.byte_paths(FILESYSTEM, "MountPoints");
            if !mps.is_empty() {
                busy_paths = mps;
                unmount_block(&conn, b).await?;
            }
        }
        busy_paths.clear();
        for b in &blocks {
            let Some(i) = objs.get(b) else { continue };
            if Obj::new(b, i).str(ENCRYPTED, "CleartextDevice").is_some() {
                call(&conn, b, ENCRYPTED, "Lock", &(interactive_options(),)).await?;
            }
        }
        if let Some(i) = objs.get(&block)
            && i.contains_key(LOOP)
        {
            call(&conn, &block, LOOP, "Delete", &(interactive_options(),)).await?;
            return Ok(());
        }
        if let Some(d) = &v.drive_object
            && let Some(i) = objs.get(d)
        {
            let o = Obj::new(d, i);
            let removable_media = o.bool(DRIVE, "MediaRemovable") || o.bool(DRIVE, "Optical");
            if o.bool(DRIVE, "Ejectable") && removable_media {
                match call(&conn, d, DRIVE, "Eject", &(interactive_options(),)).await {
                    // Some card readers claim to be ejectable but refuse; the media is
                    // unmounted, which is what matters.
                    Err(zbus::Error::MethodError(n, _, _)) if n.as_str().ends_with(".NotSupported") => {}
                    r => {
                        r?;
                    }
                }
            } else if o.bool(DRIVE, "CanPowerOff") {
                call(&conn, d, DRIVE, "PowerOff", &(interactive_options(),)).await?;
            }
        }
        Ok::<(), zbus::Error>(())
    });
    res.map_err(|e| {
        let paths = if busy_paths.is_empty() { v.mount_points.clone() } else { busy_paths.clone() };
        map_error(&e, Op::Eject, &name, &paths)
    })
}

/// Rename a volume (`Filesystem.SetLabel`). Blocking.
pub fn set_label(bus: &Bus, v: &Volume, label: &str) -> Result<()> {
    let block = v.block_object.clone().ok_or_else(|| unknown(v, Op::Rename))?;
    zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        call(&conn, &block, FILESYSTEM, "SetLabel", &(label, interactive_options())).await.map(|_| ())
    })
    .map_err(|e| map_error(&e, Op::Rename, &v.name, &[]))
}

/// Unlock a locked LUKS volume with `passphrase` and, if `mount_after`, mount the cleartext
/// filesystem. Returns the mount point when mounted. Blocking.
pub fn unlock(bus: &Bus, v: &Volume, passphrase: &str, mount_after: bool) -> Result<Option<PathBuf>> {
    let block = v.block_object.clone().ok_or_else(|| unknown(v, Op::Unlock))?;
    let cleartext = zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        let reply = call(&conn, &block, ENCRYPTED, "Unlock", &(passphrase, interactive_options())).await?;
        let p: OwnedObjectPath = reply.body().deserialize()?;
        Ok::<String, zbus::Error>(p.as_str().to_string())
    })
    .map_err(|e| map_error(&e, Op::Unlock, &v.name, &[]))?;
    if !mount_after {
        return Ok(None);
    }
    zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        // The cleartext object may get its Filesystem interface a moment after Unlock returns.
        let mut last = None;
        for _ in 0..20 {
            match mount_block(&conn, &cleartext).await {
                Ok(p) => return Ok(Some(p)),
                Err(zbus::Error::MethodError(n, d, m)) if n.as_str().ends_with(".UnknownMethod") || n.as_str().ends_with(".UnknownInterface") => {
                    last = Some(zbus::Error::MethodError(n, d, m));
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e),
            }
        }
        Err(last.unwrap_or(zbus::Error::Unsupported))
    })
    .map_err(|e| map_error(&e, Op::Mount, &v.name, &[]))
}

/// Unmount an unlocked encrypted volume and lock its container. Blocking.
pub fn lock(bus: &Bus, v: &Volume) -> Result<()> {
    let crypto = v.crypto_object.clone().or_else(|| v.locked.then(|| v.block_object.clone()).flatten()).ok_or_else(|| unknown(v, Op::Lock))?;
    let block = v.block_object.clone();
    zbus::block_on(async {
        let conn = connect(bus, OP_TIMEOUT).await?;
        if let Some(b) = block.filter(|_| v.is_mounted()) {
            unmount_block(&conn, &b).await?;
        }
        call(&conn, &crypto, ENCRYPTED, "Lock", &(interactive_options(),)).await.map(|_| ())
    })
    .map_err(|e| map_error(&e, Op::Lock, &v.name, &v.mount_points))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_variants() {
        assert_eq!(to_prop(&Variant::Bool(true)), Prop::Bool(true));
        assert_eq!(to_prop(&Variant::U32(7)), Prop::U64(7));
        assert_eq!(to_prop(&Variant::from(zbus::Str::from("x"))), Prop::Str("x".into()));
        let bytes = Variant::from(vec![47u8, 100, 0]);
        assert_eq!(to_prop(&bytes), Prop::Bytes(vec![47, 100, 0]));
        let aay = Variant::from(vec![vec![47u8, 109, 0], vec![47u8, 110, 0]]);
        assert_eq!(to_prop(&aay), Prop::ByteArrays(vec![vec![47, 109, 0], vec![47, 110, 0]]));
        let strs = Variant::from(vec!["a".to_string(), "b".to_string()]);
        assert_eq!(to_prop(&strs), Prop::Strs(vec!["a".into(), "b".into()]));
        let empty: Vec<Vec<u8>> = Vec::new();
        assert_eq!(to_prop(&Variant::from(empty)), Prop::ByteArrays(vec![]));
    }

    #[test]
    fn error_messages() {
        let mk = |name: &str, desc: &str| {
            let msg = zbus::Message::method_call("/", "X").build(&()).unwrap();
            zbus::Error::MethodError(zbus::names::OwnedErrorName::try_from(name.to_string()).unwrap(), Some(desc.into()), msg)
        };
        let e = map_error(&mk("org.freedesktop.UDisks2.Error.DeviceBusy", "target is busy"), Op::Eject, "STICK", &[]);
        assert_eq!(e.kind, ErrorKind::Busy);
        assert_eq!(e.message, "The disk “STICK” wasn’t ejected because one or more programs may be using it.");
        let e = map_error(&mk("org.freedesktop.UDisks2.Error.NotAuthorizedDismissed", ""), Op::Mount, "X", &[]);
        assert_eq!(e.kind, ErrorKind::Cancelled);
        let e = map_error(&mk("org.freedesktop.UDisks2.Error.Failed", "Error unlocking /dev/sdc1: Failed to activate device: Operation not permitted"), Op::Unlock, "Vault", &[]);
        assert_eq!(e.kind, ErrorKind::WrongPassphrase);
        assert_eq!(e.message, "The password for “Vault” is incorrect.");
        let e = map_error(&mk("org.freedesktop.UDisks2.Error.NotAuthorizedCanObtain", ""), Op::Rename, "X", &[]);
        assert_eq!(e.message, "You don’t have permission to rename “X”.");
        let e = map_error(&mk("org.freedesktop.UDisks2.Error.Failed", "boom"), Op::Mount, "X", &[]);
        assert_eq!((e.kind, e.message.as_str()), (ErrorKind::DBus, "The disk “X” couldn’t be mounted."));
    }
}

#[cfg(test)]
mod live_tests {
    /// Read-only: lists the volumes of the running system's UDisks2 (no operations).
    /// Run with `cargo test -p desktop -- --ignored live_udisks`.
    #[test]
    #[ignore]
    fn live_udisks_snapshot() {
        let objs = zbus::block_on(async {
            let conn = super::connect(&super::Bus::System, std::time::Duration::from_secs(10)).await?;
            super::get_managed_objects(&conn).await
        })
        .expect("UDisks2 on the system bus");
        for (p, i) in &objs {
            let o = super::Obj::new(p, i);
            if o.has(super::BLOCK) {
                eprintln!("block {p} usage={:?} type={:?} mounts={:?} ignore={}", o.str(super::BLOCK, "IdUsage"), o.str(super::BLOCK, "IdType"), o.byte_paths(super::FILESYSTEM, "MountPoints"), o.bool(super::BLOCK, "HintIgnore"));
            }
        }
        let vols = super::model::volumes_from_objects(&objs, &Default::default());
        for v in &vols {
            eprintln!("{:?} {:?} {:?} mounted={:?} eject={} size={}", v.name, v.kind, v.icon, v.mount_points, v.ejectable, v.size);
        }
        assert!(!objs.is_empty());
    }
}
