//! End-to-end tests against a mock UDisks2 service on a private `dbus-daemon` (skipped when
//! `dbus-daemon` is not installed). Nothing is ever mounted for real.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use zbus::object_server::SignalEmitter;
use zbus::{OwnedObjectPath, OwnedVariant};

use super::*;

pub(crate) struct PrivateBus {
    child: std::process::Child,
    pub(crate) address: String,
    _dir: tempfile::TempDir,
}

impl PrivateBus {
    pub(crate) fn start() -> Option<PrivateBus> {
        let daemon = crate::xdg::find_executable("dbus-daemon")?;
        let dir = tempfile::tempdir().ok()?;
        let cfg = dir.path().join("bus.conf");
        std::fs::write(
            &cfg,
            format!(
                r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN" "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path={}</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#,
                dir.path().join("bus").display()
            ),
        )
        .ok()?;
        let mut child = std::process::Command::new(daemon)
            .arg(format!("--config-file={}", cfg.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(PrivateBus { child, address: line.trim().to_string(), _dir: dir })
    }
}

impl Drop for PrivateBus {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct MockState {
    busy: bool,
    log: Vec<String>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.UDisks2.Error")]
enum UdErr {
    #[zbus(error)]
    ZBus(zbus::Error),
    DeviceBusy(String),
}

struct MockBlock {
    device: String,
    drive: OwnedObjectPath,
    label: String,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
impl MockBlock {
    #[zbus(property)]
    fn device(&self) -> Vec<u8> {
        let mut b = self.device.as_bytes().to_vec();
        b.push(0);
        b
    }
    #[zbus(property)]
    fn drive(&self) -> OwnedObjectPath {
        self.drive.clone()
    }
    #[zbus(property)]
    fn id_usage(&self) -> String {
        "filesystem".into()
    }
    #[zbus(property)]
    fn id_type(&self) -> String {
        "vfat".into()
    }
    #[zbus(property)]
    fn id_label(&self) -> String {
        self.label.clone()
    }
    #[zbus(property)]
    fn size(&self) -> u64 {
        8_000_000_000
    }
    #[zbus(property)]
    fn hint_ignore(&self) -> bool {
        false
    }
}

struct MockFs {
    mount_points: Vec<Vec<u8>>,
    mount_at: String,
    state: Arc<Mutex<MockState>>,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
impl MockFs {
    #[zbus(property)]
    fn mount_points(&self) -> Vec<Vec<u8>> {
        self.mount_points.clone()
    }

    async fn mount(&mut self, options: HashMap<String, OwnedVariant>, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> String {
        self.state.lock().unwrap().log.push(format!("Mount interactive={}", options.contains_key("auth.no_user_interaction")));
        let mut b = self.mount_at.as_bytes().to_vec();
        b.push(0);
        self.mount_points = vec![b];
        let _ = self.mount_points_changed(&emitter).await;
        self.mount_at.clone()
    }

    async fn unmount(&mut self, _options: HashMap<String, OwnedVariant>, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> Result<(), UdErr> {
        if self.state.lock().unwrap().busy {
            return Err(UdErr::DeviceBusy("target is busy".into()));
        }
        self.state.lock().unwrap().log.push("Unmount".into());
        self.mount_points.clear();
        let _ = self.mount_points_changed(&emitter).await;
        Ok(())
    }

    async fn set_label(&mut self, label: String, _options: HashMap<String, OwnedVariant>) {
        self.state.lock().unwrap().log.push(format!("SetLabel {label}"));
    }
}

struct MockDrive {
    state: Arc<Mutex<MockState>>,
}

#[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
impl MockDrive {
    #[zbus(property)]
    fn connection_bus(&self) -> String {
        "usb".into()
    }
    #[zbus(property)]
    fn removable(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn can_power_off(&self) -> bool {
        true
    }
    #[zbus(property)]
    fn ejectable(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn model(&self) -> String {
        "Mock Stick".into()
    }
    async fn power_off(&self, _options: HashMap<String, OwnedVariant>) {
        self.state.lock().unwrap().log.push("PowerOff".into());
    }
}

const DRIVE_PATH: &str = "/org/freedesktop/UDisks2/drives/Mock";
const BLOCK1: &str = "/org/freedesktop/UDisks2/block_devices/sdx1";
const BLOCK2: &str = "/org/freedesktop/UDisks2/block_devices/sdx2";

fn wait_for(rx: &mpsc::Receiver<Vec<Volume>>, what: &str, pred: impl Fn(&[Volume]) -> bool) -> Vec<Volume> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        match rx.recv_timeout(left) {
            Ok(v) if pred(&v) => return v,
            Ok(_) => continue,
            Err(_) => break,
        }
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn mock_udisks_end_to_end() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("dbus-daemon not available; skipping");
        return;
    };
    let state = Arc::new(Mutex::new(MockState::default()));
    let drive_path: OwnedObjectPath = OwnedObjectPath::try_from(DRIVE_PATH).unwrap();
    let st = state.clone();
    let address = bus.address.clone();
    let service = zbus::block_on(async move {
        zbus::connection::Builder::address(address.as_str())
            .serve_at(udisks::ROOT, zbus::fdo::ObjectManager)
            .serve_at(DRIVE_PATH, MockDrive { state: st.clone() })
            .serve_at(BLOCK1, MockBlock { device: "/dev/sdx1".into(), drive: drive_path.clone(), label: "MOCKSTICK".into() })
            .serve_at(BLOCK1, MockFs { mount_points: Vec::new(), mount_at: "/media/u/MOCKSTICK".into(), state: st.clone() })
            .name(udisks::SERVICE)
            .build()
            .await
    })
    .expect("mock service");

    let t = tempfile::tempdir().unwrap();
    let mi = t.path().join("mountinfo");
    std::fs::write(&mi, "").unwrap();
    let (tx, rx) = mpsc::channel::<Vec<Volume>>();
    let tx = Mutex::new(tx);
    let cfg = MonitorConfig {
        bus: Bus::Address(bus.address.clone()),
        use_udisks: true,
        mountinfo: mi,
        gvfs_dir: None,
        coalesce: Duration::from_millis(30),
        context: ClassifyContext { home: PathBuf::from("/home/u"), uid: 1000 },
        gvfs_monitors: None,
    };
    let mon = VolumeMonitor::start(cfg, move |v| {
        let _ = tx.lock().unwrap().send(v.to_vec());
    });

    let v = wait_for(&rx, "initial list", |v| v.len() == 1);
    assert_eq!(mon.backend(), MonitorBackend::UDisks2);
    let stick = v[0].clone();
    assert_eq!(stick.name, "MOCKSTICK");
    assert_eq!(stick.kind, VolumeKind::Removable);
    assert_eq!(stick.drive_model.as_deref(), Some("Mock Stick"));
    assert!(stick.can_mount && !stick.is_mounted());

    // Mount: the call returns the mount point and PropertiesChanged updates the list.
    let b = Bus::Address(bus.address.clone());
    assert_eq!(mount_volume(&b, &stick).unwrap(), Path::new("/media/u/MOCKSTICK"));
    let v = wait_for(&rx, "mounted state", |v| v.first().is_some_and(|x| x.is_mounted()));
    let mounted = v[0].clone();
    assert!(mounted.ejectable && mounted.can_unmount);
    assert!(state.lock().unwrap().log.contains(&"Mount interactive=true".to_string()));

    // Busy: the Finder message, and no power-off.
    state.lock().unwrap().busy = true;
    let e = eject_volume(&b, &mounted).unwrap_err();
    assert_eq!(e.kind, ErrorKind::Busy);
    assert_eq!(e.message, "The disk “MOCKSTICK” wasn’t ejected because one or more programs may be using it.");
    assert!(!state.lock().unwrap().log.contains(&"PowerOff".to_string()));

    // Eject: unmount, then power off the USB drive.
    state.lock().unwrap().busy = false;
    let (dtx, drx) = mpsc::channel();
    mon.eject(&mounted.id, move |r| dtx.send(r).unwrap());
    drx.recv_timeout(Duration::from_secs(10)).unwrap().unwrap();
    let log = state.lock().unwrap().log.clone();
    let un = log.iter().position(|l| l == "Unmount").unwrap();
    let off = log.iter().position(|l| l == "PowerOff").unwrap();
    assert!(un < off, "unmount before power-off: {log:?}");

    rename_volume(&b, &mounted, "NEWNAME").unwrap();
    assert!(state.lock().unwrap().log.contains(&"SetLabel NEWNAME".to_string()));

    // Hot-plug: InterfacesAdded/Removed through the ObjectManager.
    zbus::block_on(async {
        let srv = service.object_server();
        srv.at(BLOCK2, MockBlock { device: "/dev/sdx2".into(), drive: OwnedObjectPath::try_from(DRIVE_PATH).unwrap(), label: "SECOND".into() }).await.unwrap();
        srv.at(BLOCK2, MockFs { mount_points: Vec::new(), mount_at: "/media/u/SECOND".into(), state: state.clone() }).await.unwrap();
    });
    wait_for(&rx, "added volume", |v| v.iter().any(|x| x.name == "SECOND"));
    zbus::block_on(async {
        let srv = service.object_server();
        srv.remove::<MockFs, _>(BLOCK2).await.unwrap();
        srv.remove::<MockBlock, _>(BLOCK2).await.unwrap();
    });
    wait_for(&rx, "removed volume", |v| !v.iter().any(|x| x.name == "SECOND"));
    drop(mon);
    drop(service);
}

// ---------------------------------------------------------------------------------------------
// A mock GVfs MTP volume monitor (org.gtk.Private.RemoteVolumeMonitor).

use super::remote::{WireDrive, WireMount, WireVolume};

const MTP: &str = "org.gtk.vfs.MTPVolumeMonitor";

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.gtk.GDBus.UnmappedGError.Quark._g_2dio_2derror_2dquark")]
enum GioErr {
    #[zbus(error)]
    ZBus(zbus::Error),
    Code0(String),
}

struct MonState {
    volumes: Vec<WireVolume>,
    mounts: Vec<WireMount>,
    locked: bool,
    gvfs_dir: PathBuf,
}

struct MockMonitor {
    state: Arc<Mutex<MonState>>,
}

fn wire_volume(id: &str, name: &str, gicon: &str, uri: &str) -> WireVolume {
    WireVolume {
        id: id.into(),
        name: name.into(),
        gicon: gicon.into(),
        symbolic_gicon: String::new(),
        uuid: String::new(),
        activation_uri: uri.into(),
        can_mount: true,
        should_automount: true,
        drive_id: String::new(),
        mount_id: String::new(),
        identifiers: HashMap::new(),
        sort_key: String::new(),
        expansion: HashMap::new(),
    }
}

#[zbus::interface(name = "org.gtk.Private.RemoteVolumeMonitor")]
impl MockMonitor {
    fn is_supported(&self) -> bool {
        true
    }

    fn list(&self) -> (Vec<WireDrive>, Vec<WireVolume>, Vec<WireMount>) {
        let st = self.state.lock().unwrap();
        (Vec::new(), st.volumes.clone(), st.mounts.clone())
    }

    async fn volume_mount(&self, id: String, _cancellation_id: String, _flags: u32, _mount_op_id: String, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> Result<(), GioErr> {
        let mount = {
            let mut st = self.state.lock().unwrap();
            if st.locked {
                return Err(GioErr::Code0("Unable to open MTP device “001,007”".into()));
            }
            let v = st.volumes.iter().find(|v| v.id == id).cloned().ok_or_else(|| GioErr::Code0("No such volume".into()))?;
            std::fs::create_dir_all(st.gvfs_dir.join("mtp:host=Google_Pixel_8_X")).unwrap();
            let m = WireMount {
                id: "mount-1".into(),
                name: v.name.clone(),
                gicon: v.gicon.clone(),
                symbolic_gicon: String::new(),
                uuid: String::new(),
                root_uri: v.activation_uri.clone(),
                can_unmount: true,
                volume_id: v.id.clone(),
                x_content_types: Vec::new(),
                sort_key: String::new(),
                expansion: HashMap::new(),
            };
            st.mounts.push(m.clone());
            m
        };
        let _ = MockMonitor::mount_added(&emitter, MTP, &mount.id, mount.clone()).await;
        Ok(())
    }

    #[zbus(signal)]
    async fn mount_added(emitter: &SignalEmitter<'_>, dbus_name: &str, id: &str, mount: WireMount) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn volume_added(emitter: &SignalEmitter<'_>, dbus_name: &str, id: &str, volume: WireVolume) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn volume_removed(emitter: &SignalEmitter<'_>, dbus_name: &str, id: &str, volume: WireVolume) -> zbus::Result<()>;
}

#[test]
fn mock_gvfs_phone_monitor() {
    let Some(bus) = PrivateBus::start() else {
        eprintln!("dbus-daemon not available; skipping");
        return;
    };
    let t = tempfile::tempdir().unwrap();
    let gvfs = t.path().join("gvfs");
    std::fs::create_dir(&gvfs).unwrap();
    let state = Arc::new(Mutex::new(MonState {
        volumes: vec![wire_volume("vol-pixel", "Pixel 8", ". GThemedIcon phone multimedia-player", "mtp://Google_Pixel_8_X/")],
        mounts: Vec::new(),
        locked: true,
        gvfs_dir: gvfs.clone(),
    }));
    let address = bus.address.clone();
    let st = state.clone();
    let service = zbus::block_on(async move { zbus::connection::Builder::address(address.as_str()).serve_at(remote::PATH, MockMonitor { state: st }).name(MTP).build().await }).expect("mock monitor");

    let mi = t.path().join("mountinfo");
    std::fs::write(&mi, format!("40 1 0:50 / {} rw,nosuid,nodev - fuse.gvfsd-fuse gvfsd-fuse rw\n", gvfs.display())).unwrap();
    let (tx, rx) = mpsc::channel::<Vec<Volume>>();
    let tx = Mutex::new(tx);
    let cfg = MonitorConfig {
        bus: Bus::Address(format!("unix:path={}", t.path().join("no-system-bus").display())),
        use_udisks: false,
        mountinfo: mi,
        gvfs_dir: Some(gvfs.clone()),
        coalesce: Duration::from_millis(30),
        context: ClassifyContext { home: PathBuf::from("/home/u"), uid: 1000 },
        gvfs_monitors: Some(RemoteMonitorConfig { bus: Bus::Address(bus.address.clone()), monitors: Some(vec![RemoteMonitorInfo { dbus_name: MTP.into(), default_kind: VolumeKind::Phone }]) }),
    };
    let mon = VolumeMonitor::start(cfg, move |v| {
        let _ = tx.lock().unwrap().send(v.to_vec());
    });

    // Listed before mounting, as a phone.
    let v = wait_for(&rx, "unmounted phone", |v| v.iter().any(|x| x.name == "Pixel 8"));
    let phone = v.iter().find(|x| x.name == "Pixel 8").unwrap().clone();
    assert_eq!(phone.kind, VolumeKind::Phone);
    assert_eq!(phone.icon, "phone");
    assert_eq!(phone.id, format!("gvfs-volume:{MTP}:vol-pixel"));
    assert!(phone.can_mount && !phone.is_mounted() && !phone.ejectable);

    let mount = |id: &str| {
        let (dtx, drx) = mpsc::channel();
        mon.mount(id, move |r| dtx.send(r).unwrap());
        drx.recv_timeout(Duration::from_secs(10)).unwrap()
    };
    // Locked phone: the Finder hint.
    let e = mount(&phone.id).unwrap_err();
    assert_eq!(e.kind, ErrorKind::PermissionDenied);
    assert_eq!(e.message, "Unlock “Pixel 8” and allow access to its files.");

    // Unlocked: mounts, resolves the FUSE path, and the list shows one mounted phone.
    state.lock().unwrap().locked = false;
    let path = mount(&phone.id).unwrap();
    assert_eq!(path, gvfs.join("mtp:host=Google_Pixel_8_X"));
    let v = wait_for(&rx, "mounted phone", |v| v.iter().any(|x| x.name == "Pixel 8" && x.is_mounted()));
    let phones: Vec<&Volume> = v.iter().filter(|x| x.kind == VolumeKind::Phone).collect();
    assert_eq!(phones.len(), 1, "{v:#?}");
    assert!(phones[0].id.starts_with("gvfs:") && phones[0].ejectable && phones[0].can_unmount);

    // Hot-plug a camera through the VolumeAdded signal, then remove it.
    let cam = wire_volume("vol-cam", "EOS R", ". GThemedIcon camera-photo", "gphoto2://Canon_EOS_R/");
    state.lock().unwrap().volumes.push(cam.clone());
    zbus::block_on(async {
        let em = SignalEmitter::new(&service, remote::PATH).unwrap();
        MockMonitor::volume_added(&em, MTP, "vol-cam", cam.clone()).await.unwrap();
    });
    let v = wait_for(&rx, "camera", |v| v.iter().any(|x| x.name == "EOS R"));
    let c = v.iter().find(|x| x.name == "EOS R").unwrap();
    assert_eq!((c.kind, c.icon.as_str()), (VolumeKind::Camera, "camera-photo"));
    state.lock().unwrap().volumes.retain(|v| v.id != "vol-cam");
    zbus::block_on(async {
        let em = SignalEmitter::new(&service, remote::PATH).unwrap();
        MockMonitor::volume_removed(&em, MTP, "vol-cam", cam).await.unwrap();
    });
    wait_for(&rx, "camera removed", |v| !v.iter().any(|x| x.name == "EOS R"));
    drop(mon);
    drop(service);
}

#[test]
fn missing_gvfs_changes_nothing() {
    // A bus without any monitor: the list is just the mount table's.
    let Some(bus) = PrivateBus::start() else { return };
    let t = tempfile::tempdir().unwrap();
    let mi = t.path().join("mountinfo");
    std::fs::write(&mi, "2 1 0:40 / /mnt/nas rw - nfs4 server:/export rw\n").unwrap();
    let (tx, rx) = mpsc::channel::<Vec<Volume>>();
    let tx = Mutex::new(tx);
    let cfg = MonitorConfig {
        bus: Bus::Address(format!("unix:path={}", t.path().join("none").display())),
        use_udisks: false,
        mountinfo: mi,
        gvfs_dir: None,
        coalesce: Duration::from_millis(20),
        context: ClassifyContext { home: PathBuf::from("/home/u"), uid: 1000 },
        gvfs_monitors: Some(RemoteMonitorConfig { bus: Bus::Address(bus.address.clone()), monitors: Some(vec![RemoteMonitorInfo { dbus_name: MTP.into(), default_kind: VolumeKind::Phone }]) }),
    };
    let _mon = VolumeMonitor::start(cfg, move |v| {
        let _ = tx.lock().unwrap().send(v.to_vec());
    });
    let v = wait_for(&rx, "list", |v| !v.is_empty());
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].name, "export");
}
