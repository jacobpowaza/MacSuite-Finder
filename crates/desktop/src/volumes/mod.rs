//! Volumes: disks, partitions, removable media, disk images and network shares, with mount,
//! unmount, eject, rename and LUKS unlock.
//!
//! [`VolumeMonitor::start`] returns immediately; worker threads talk to UDisks2 on the system
//! bus (falling back to `/proc/self/mountinfo` when UDisks2 is unavailable), watch the mount
//! table, and deliver the coalesced volume list to a callback (on a worker thread — wake the
//! UI's event loop from it). [`VolumeMonitor::volumes`] returns the latest list without I/O.
//! Operations (`mount`, `eject`, ...) run on their own threads and report through a one-shot
//! callback; the blocking versions are the free functions [`mount_volume`],
//! [`unmount_volume`], [`eject_volume`], [`rename_volume`], [`unlock_volume`] and
//! [`lock_volume`].

pub mod busy;
pub mod gio;
pub mod model;
pub mod mountinfo;
pub mod remote;
pub mod udisks;

#[cfg(test)]
pub(crate) mod mock_tests;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::task::{Poll, Waker};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use zbus::export::futures_core::Stream;

pub use model::{ClassifyContext, ObjectMap, Prop, Volume, VolumeKind, format_size};
pub use mountinfo::MountEntry;
pub use remote::{RemoteMonitorConfig, RemoteMonitorInfo, RemoteVolume};
pub use udisks::Bus;

use crate::error::{Error, ErrorKind, Result};

/// Monitor settings.
#[derive(Debug, Clone)]
pub struct MonitorConfig {
    /// Where UDisks2 is (normally the system bus).
    pub bus: Bus,
    /// Try UDisks2 at all (otherwise mountinfo only).
    pub use_udisks: bool,
    /// The mount table to watch.
    pub mountinfo: PathBuf,
    /// The GVfs FUSE directory whose entries are listed as network volumes.
    pub gvfs_dir: Option<PathBuf>,
    /// Quiet period that coalesces bursts of change notifications.
    pub coalesce: Duration,
    pub context: ClassifyContext,
    /// GVfs remote volume monitors for phones and cameras that aren't mounted yet (`None`
    /// disables them).
    pub gvfs_monitors: Option<RemoteMonitorConfig>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        MonitorConfig {
            bus: Bus::System,
            use_udisks: true,
            mountinfo: PathBuf::from("/proc/self/mountinfo"),
            gvfs_dir: gio::gvfs_dir(),
            coalesce: Duration::from_millis(150),
            context: ClassifyContext::default(),
            gvfs_monitors: Some(RemoteMonitorConfig::default()),
        }
    }
}

/// Where the volume list currently comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MonitorBackend {
    /// No list yet.
    Starting,
    /// UDisks2 objects plus network/FUSE mounts from the mount table.
    UDisks2,
    /// The mount table only (UDisks2 unavailable).
    MountInfo,
}

type Callback = Box<dyn Fn(&[Volume]) + Send + Sync>;

struct State {
    /// `None` while UDisks2 is unavailable.
    objects: Option<ObjectMap>,
    udisks_settled: bool,
    mounts: Vec<MountEntry>,
    /// Phones and cameras from GVfs's remote volume monitors.
    remote: Vec<RemoteVolume>,
    volumes: Vec<Volume>,
    backend: MonitorBackend,
}

struct Shared {
    config: MonitorConfig,
    state: Mutex<State>,
    stop: AtomicBool,
    dirty: Mutex<mpsc::Sender<()>>,
    /// The wakers of the D-Bus threads' futures (one per thread), woken on drop.
    wakers: Mutex<Vec<(std::thread::ThreadId, Waker)>>,
    callback: Callback,
}

impl Shared {
    fn mark_dirty(&self) {
        let _ = self.dirty.lock().send(());
    }
}

/// Watches volumes; see the module documentation. Dropping it stops the worker threads
/// (without blocking).
pub struct VolumeMonitor {
    shared: Arc<Shared>,
}

impl VolumeMonitor {
    /// Start monitoring. `on_change` receives the complete, sorted volume list whenever it
    /// changes (including the first time), on a worker thread.
    pub fn start(config: MonitorConfig, on_change: impl Fn(&[Volume]) + Send + Sync + 'static) -> VolumeMonitor {
        let (tx, rx) = mpsc::channel();
        let use_udisks = config.use_udisks;
        let shared = Arc::new(Shared {
            config,
            state: Mutex::new(State { objects: None, udisks_settled: !use_udisks, mounts: Vec::new(), remote: Vec::new(), volumes: Vec::new(), backend: MonitorBackend::Starting }),
            stop: AtomicBool::new(false),
            dirty: Mutex::new(tx),
            wakers: Mutex::new(Vec::new()),
            callback: Box::new(on_change),
        });
        let spawn = |name: &str, f: fn(Arc<Shared>), s: &Arc<Shared>| {
            let s = s.clone();
            std::thread::Builder::new().name(name.into()).spawn(move || f(s)).expect("spawn volume monitor thread");
        };
        if use_udisks {
            spawn("udisks-monitor", udisks_thread, &shared);
        }
        spawn("mount-monitor", mountinfo_thread, &shared);
        if shared.config.gvfs_monitors.is_some() {
            spawn("gvfs-monitor", gvfs_thread, &shared);
        }
        {
            let s = shared.clone();
            std::thread::Builder::new().name("volume-coalesce".into()).spawn(move || coalesce_thread(s, rx)).expect("spawn volume monitor thread");
        }
        VolumeMonitor { shared }
    }

    /// The latest volume list (no I/O).
    pub fn volumes(&self) -> Vec<Volume> {
        self.shared.state.lock().volumes.clone()
    }

    /// The volume with this [`Volume::id`] (no I/O).
    pub fn volume(&self, id: &str) -> Option<Volume> {
        self.shared.state.lock().volumes.iter().find(|v| v.id == id).cloned()
    }

    /// The volume whose mount point contains `path` (longest match; no I/O).
    pub fn volume_for_path(&self, path: &Path) -> Option<Volume> {
        let st = self.shared.state.lock();
        st.volumes.iter().filter_map(|v| v.mount_points.iter().filter(|m| path.starts_with(m)).map(|m| m.as_os_str().len()).max().map(|l| (l, v))).max_by_key(|(l, _)| *l).map(|(_, v)| v.clone())
    }

    pub fn backend(&self) -> MonitorBackend {
        self.shared.state.lock().backend
    }

    /// Rebuild the list now (e.g. to refresh free space).
    pub fn refresh(&self) {
        self.shared.mark_dirty();
    }

    fn run_op<T: Send + 'static>(&self, id: &str, op: impl FnOnce(&Bus, &Volume) -> Result<T> + Send + 'static, done: impl FnOnce(Result<T>) + Send + 'static) {
        let shared = self.shared.clone();
        let vol = self.volume(id);
        let id = id.to_string();
        std::thread::Builder::new()
            .name("volume-op".into())
            .spawn(move || {
                let r = match vol {
                    Some(v) => op(&shared.config.bus, &v),
                    None => Err(Error::new(ErrorKind::NotFound, "The disk can’t be found.").with_detail(id)),
                };
                shared.mark_dirty();
                done(r);
            })
            .expect("spawn volume operation thread");
    }

    /// Mount a volume; `done` receives the mount point. Phones and cameras listed by GVfs
    /// (ids starting with `gvfs-volume:`) are mounted through their GVfs monitor.
    pub fn mount(&self, id: &str, done: impl FnOnce(Result<PathBuf>) + Send + 'static) {
        if id.starts_with(remote::ID_PREFIX) {
            let cfg = self.shared.config.gvfs_monitors.clone().unwrap_or_default();
            let gvfs_dir = self.shared.config.gvfs_dir.clone();
            self.run_op(id, move |_, v| remote::mount(&cfg.bus, v, gvfs_dir.as_deref(), Duration::from_secs(120)), done);
        } else {
            self.run_op(id, mount_volume, done);
        }
    }

    pub fn unmount(&self, id: &str, done: impl FnOnce(Result<()>) + Send + 'static) {
        self.run_op(id, unmount_volume, done);
    }

    /// Eject like Finder (see [`eject_volume`]).
    pub fn eject(&self, id: &str, done: impl FnOnce(Result<()>) + Send + 'static) {
        self.run_op(id, eject_volume, done);
    }

    pub fn rename(&self, id: &str, label: String, done: impl FnOnce(Result<()>) + Send + 'static) {
        self.run_op(id, move |b, v| rename_volume(b, v, &label), done);
    }

    /// Unlock an encrypted volume with a passphrase from the UI and mount it.
    pub fn unlock(&self, id: &str, passphrase: String, done: impl FnOnce(Result<Option<PathBuf>>) + Send + 'static) {
        self.run_op(id, move |b, v| unlock_volume(b, v, &passphrase, true), done);
    }

    pub fn lock(&self, id: &str, done: impl FnOnce(Result<()>) + Send + 'static) {
        self.run_op(id, lock_volume, done);
    }

    /// "Connect to Server": mount a URI through GVfs. `done` receives the local path.
    pub fn connect_to_server(&self, uri: String, creds: gio::Credentials, done: impl FnOnce(Result<Option<PathBuf>>) + Send + 'static) {
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("connect-server".into())
            .spawn(move || {
                let r = gio::mount_location(&uri, &creds, Duration::from_secs(120));
                shared.mark_dirty();
                done(r);
            })
            .expect("spawn connect thread");
    }

    /// "Connect to Server" with the keychain (see [`gio::connect`]): `creds = None` tries the
    /// saved password silently and otherwise reports [`gio::ConnectOutcome::NeedsCredentials`]
    /// with what the credentials sheet should show; call again with the sheet's answers and
    /// `remember` from its checkbox. Runs on its own thread.
    pub fn connect_server(&self, uri: String, creds: Option<gio::Credentials>, remember: bool, done: impl FnOnce(Result<gio::ConnectOutcome>) + Send + 'static) {
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("connect-server".into())
            .spawn(move || {
                let keychain = crate::secrets::SecretStore::session();
                let r = gio::connect(&uri, creds.as_ref(), remember, Some(&keychain), Duration::from_secs(120));
                shared.mark_dirty();
                done(r);
            })
            .expect("spawn connect thread");
    }
}

impl Drop for VolumeMonitor {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for (_, w) in std::mem::take(&mut *self.shared.wakers.lock()) {
            w.wake();
        }
        self.shared.mark_dirty();
    }
}

fn is_udisks(v: &Volume) -> bool {
    v.id.starts_with("udisks:")
}

fn not_supported(v: &Volume, what: &str) -> Error {
    Error::new(ErrorKind::Unsupported, format!("The disk “{}” can’t be {what}.", v.name))
}

/// Mount a volume (UDisks2 volumes on `bus`; GVfs phones and cameras through the session
/// bus; mount-table volumes are mounted already). Blocking.
pub fn mount_volume(bus: &Bus, v: &Volume) -> Result<PathBuf> {
    if let Some(m) = v.mount_point() {
        return Ok(m.to_path_buf());
    }
    if is_udisks(v) {
        udisks::mount(bus, v)
    } else if v.id.starts_with(remote::ID_PREFIX) {
        remote::mount(&Bus::Session, v, gio::gvfs_dir().as_deref(), Duration::from_secs(120))
    } else {
        Err(not_supported(v, "mounted"))
    }
}

/// Unmount through `umount`/`fusermount` (volumes found in the mount table only).
fn unmount_mount_entry(v: &Volume) -> Result<()> {
    let mp = v.mount_point().ok_or_else(|| not_supported(v, "unmounted"))?.to_string_lossy().into_owned();
    let fuse = v.fs_type.as_deref().is_some_and(|t| t.starts_with("fuse"));
    let candidates: &[(&str, &[&str])] = if fuse { &[("fusermount3", &["-u"]), ("fusermount", &["-u"]), ("umount", &[])] } else { &[("umount", &[])] };
    let (prog, args) = candidates
        .iter()
        .find_map(|(p, a)| crate::xdg::find_executable(p).map(|p| (p, *a)))
        .ok_or_else(|| Error::new(ErrorKind::Unsupported, format!("The disk “{}” couldn’t be ejected.", v.name)).with_detail("umount not found"))?;
    let out = crate::process::run(std::process::Command::new(prog).args(args).arg(&mp).env("LC_ALL", "C"), Duration::from_secs(60), None, None)
        .map_err(|e| Error::new(ErrorKind::Other, format!("The disk “{}” couldn’t be ejected.", v.name)).with_detail(e.to_string()))?;
    if out.status.success() {
        return Ok(());
    }
    let detail = out.stderr_str();
    let l = detail.to_lowercase();
    if l.contains("busy") {
        let mut e = Error::new(ErrorKind::Busy, format!("The disk “{}” wasn’t ejected because one or more programs may be using it.", v.name)).with_detail(detail);
        e.busy_processes = busy::processes_using(&v.mount_points);
        return Err(e);
    }
    let kind = if l.contains("permission") || l.contains("not permitted") || l.contains("must be superuser") { ErrorKind::PermissionDenied } else { ErrorKind::Other };
    let msg = if kind == ErrorKind::PermissionDenied { format!("You don’t have permission to eject “{}”.", v.name) } else { format!("The disk “{}” couldn’t be ejected.", v.name) };
    Err(Error::new(kind, msg).with_detail(detail))
}

/// Unmount a volume. Blocking.
pub fn unmount_volume(bus: &Bus, v: &Volume) -> Result<()> {
    if is_udisks(v) {
        udisks::unmount(bus, v)
    } else if v.id.starts_with("gvfs:") {
        gio::unmount_location(v.uri.as_deref().unwrap_or(&v.mount_point().unwrap_or(Path::new("")).to_string_lossy()), &v.name)
    } else {
        unmount_mount_entry(v)
    }
}

/// Eject a volume like Finder: for UDisks2 volumes unmount everything on the drive, lock
/// encrypted containers and eject or power off the drive ([`udisks::eject`]); for network and
/// other mounts, unmount. Blocking.
pub fn eject_volume(bus: &Bus, v: &Volume) -> Result<()> {
    if is_udisks(v) { udisks::eject(bus, v) } else { unmount_volume(bus, v) }
}

/// Rename a volume (UDisks2 only). Blocking.
pub fn rename_volume(bus: &Bus, v: &Volume, label: &str) -> Result<()> {
    if is_udisks(v) { udisks::set_label(bus, v, label) } else { Err(not_supported(v, "renamed")) }
}

/// Unlock a LUKS volume (UDisks2 only). Blocking.
pub fn unlock_volume(bus: &Bus, v: &Volume, passphrase: &str, mount_after: bool) -> Result<Option<PathBuf>> {
    if is_udisks(v) && v.locked { udisks::unlock(bus, v, passphrase, mount_after) } else { Err(not_supported(v, "unlocked")) }
}

/// Lock an unlocked LUKS volume (unmounting it first). Blocking.
pub fn lock_volume(bus: &Bus, v: &Volume) -> Result<()> {
    if is_udisks(v) && v.encrypted { udisks::lock(bus, v) } else { Err(not_supported(v, "locked")) }
}

// ---------------------------------------------------------------------------------------------
// Worker threads

/// Wait for the next message of any stream, or `None` when stopping or a stream ended.
async fn next_message(shared: &Shared, streams: &mut [zbus::MessageStream]) -> Option<zbus::Message> {
    std::future::poll_fn(|cx| {
        {
            let me = std::thread::current().id();
            let mut ws = shared.wakers.lock();
            match ws.iter_mut().find(|(t, _)| *t == me) {
                Some(slot) => slot.1 = cx.waker().clone(),
                None => ws.push((me, cx.waker().clone())),
            }
        }
        if shared.stop.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        for s in streams.iter_mut() {
            match Pin::new(s).poll_next(cx) {
                Poll::Ready(Some(Ok(m))) => return Poll::Ready(Some(m)),
                Poll::Ready(Some(Err(_))) => continue,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => {}
            }
        }
        Poll::Pending
    })
    .await
}

fn set_objects(shared: &Shared, objects: Option<ObjectMap>) {
    let mut st = shared.state.lock();
    st.objects = objects;
    st.udisks_settled = true;
    drop(st);
    shared.mark_dirty();
}

fn udisks_thread(shared: Arc<Shared>) {
    let res: zbus::Result<()> = zbus::block_on(async {
        let conn = udisks::connect(&shared.config.bus, Duration::from_secs(30)).await?;
        let signal = zbus::message::Type::Signal;
        let om = zbus::MatchRule::builder().msg_type(signal).interface("org.freedesktop.DBus.ObjectManager").path_namespace(udisks::ROOT).build()?;
        let props = zbus::MatchRule::builder().msg_type(signal).interface("org.freedesktop.DBus.Properties").member("PropertiesChanged").path_namespace(udisks::ROOT).build()?;
        let owner = zbus::MatchRule::builder()
            .msg_type(signal)
            .sender("org.freedesktop.DBus")
            .interface("org.freedesktop.DBus")
            .member("NameOwnerChanged")
            .arg(0, udisks::SERVICE)
            .build()?;
        let mut streams = vec![
            zbus::MessageStream::for_match_rule(om, &conn, None).await?,
            zbus::MessageStream::for_match_rule(props, &conn, None).await?,
            zbus::MessageStream::for_match_rule(owner, &conn, None).await?,
        ];
        match udisks::get_managed_objects(&conn).await {
            Ok(o) => set_objects(&shared, Some(o)),
            Err(e) => {
                log::info!("UDisks2 unavailable, using the mount table: {e}");
                set_objects(&shared, None);
            }
        }
        while let Some(msg) = next_message(&shared, &mut streams).await {
            let outcome = {
                let mut st = shared.state.lock();
                match st.objects.as_mut() {
                    Some(objs) => udisks::apply_signal(objs, &msg),
                    None => None,
                }
            };
            match outcome {
                Some(true) => shared.mark_dirty(),
                Some(false) => {}
                None => {
                    // UDisks2 (re)started or went away: fetch everything again.
                    let objs = udisks::get_managed_objects(&conn).await.ok();
                    set_objects(&shared, objs);
                }
            }
        }
        Ok(())
    });
    if let Err(e) = res {
        log::info!("UDisks2 monitor unavailable, using the mount table: {e}");
        set_objects(&shared, None);
    }
}

/// Watches GVfs's phone/camera volume monitors on the session bus: lists them at start and
/// again after any of their signals or a restart. Quietly does nothing without GVfs.
fn gvfs_thread(shared: Arc<Shared>) {
    let Some(cfg) = shared.config.gvfs_monitors.clone() else { return };
    let monitors = cfg.monitors.clone().unwrap_or_else(|| remote::discover_monitors(&crate::xdg::XdgDirs::from_env()));
    if monitors.is_empty() {
        return;
    }
    let res: zbus::Result<()> = zbus::block_on(async {
        let conn = udisks::connect(&cfg.bus, Duration::from_secs(30)).await?;
        let signal = zbus::message::Type::Signal;
        let mut streams = vec![zbus::MessageStream::for_match_rule(zbus::MatchRule::builder().msg_type(signal).interface(remote::INTERFACE).path(remote::PATH).build()?, &conn, None).await?];
        for m in &monitors {
            let rule = zbus::MatchRule::builder().msg_type(signal).sender("org.freedesktop.DBus").interface("org.freedesktop.DBus").member("NameOwnerChanged").arg(0, m.dbus_name.as_str()).build()?;
            streams.push(zbus::MessageStream::for_match_rule(rule, &conn, None).await?);
        }
        loop {
            let list = remote::list_all(&conn, &monitors).await;
            let changed = {
                let mut st = shared.state.lock();
                let changed = st.remote != list;
                st.remote = list;
                changed
            };
            if changed {
                shared.mark_dirty();
            }
            if next_message(&shared, &mut streams).await.is_none() {
                return Ok(());
            }
        }
    });
    if let Err(e) = res {
        log::info!("GVfs volume monitors unavailable: {e}");
    }
}

fn mountinfo_thread(shared: Arc<Shared>) {
    use std::os::fd::AsRawFd;
    let path = shared.config.mountinfo.clone();
    let mut last: Option<Vec<MountEntry>> = None;
    let file = std::fs::File::open(&path).ok();
    while !shared.stop.load(Ordering::SeqCst) {
        if let Ok(m) = mountinfo::read_mountinfo(&path)
            && last.as_ref() != Some(&m)
        {
            shared.state.lock().mounts = m.clone();
            last = Some(m);
            shared.mark_dirty();
        }
        match &file {
            Some(f) => {
                // The kernel flags POLLPRI|POLLERR on mountinfo when the mount table changes.
                let mut pfd = libc::pollfd { fd: f.as_raw_fd(), events: libc::POLLPRI, revents: 0 };
                // SAFETY: pfd is a valid pollfd for the duration of the call.
                unsafe {
                    libc::poll(&mut pfd, 1, 250);
                }
            }
            None => std::thread::sleep(Duration::from_secs(2)),
        }
    }
}

/// Run `f` on a helper thread and give up after `timeout` (for calls that can hang on dead
/// network mounts). The helper is left to finish on its own.
fn with_timeout<T: Send + 'static>(timeout: Duration, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("volume-stat".into())
        .spawn(move || {
            let _ = tx.send(f());
        })
        .ok()?;
    rx.recv_timeout(timeout).ok()
}

/// `(capacity, available)` of a mounted filesystem via `statvfs`.
pub fn fs_usage(path: &Path) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: statvfs writes into the zeroed struct we own.
    unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut s) != 0 {
            return None;
        }
        let frsize = if s.f_frsize > 0 { s.f_frsize } else { s.f_bsize } as u64;
        Some((s.f_blocks as u64 * frsize, s.f_bavail as u64 * frsize))
    }
}

fn build_volumes(shared: &Shared) -> Option<(Vec<Volume>, MonitorBackend)> {
    let (objects, mounts, remote_vols, settled) = {
        let st = shared.state.lock();
        (st.objects.clone(), st.mounts.clone(), st.remote.clone(), st.udisks_settled)
    };
    if !settled {
        return None;
    }
    let cfg = &shared.config;
    let backend = if objects.is_some() { MonitorBackend::UDisks2 } else { MonitorBackend::MountInfo };
    let mut vols = objects.as_ref().map(|o| model::volumes_from_objects(o, &cfg.context)).unwrap_or_default();
    let mut exclude: HashSet<PathBuf> = vols.iter().flat_map(|v| v.mount_points.iter().cloned()).collect();
    if let Some(g) = &cfg.gvfs_dir {
        exclude.insert(g.clone());
    }
    vols.extend(mountinfo::volumes_from_mounts(&mounts, &cfg.context, objects.is_none(), &exclude, &mountinfo::sysfs_block_kind));
    if let Some(g) = cfg.gvfs_dir.clone()
        && mounts.iter().any(|m| m.mount_point == g && m.fs_type == "fuse.gvfsd-fuse")
    {
        let dir = g.clone();
        let names: Vec<String> = with_timeout(Duration::from_secs(1), move || {
            std::fs::read_dir(&dir).map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect()).unwrap_or_default()
        })
        .unwrap_or_default();
        vols.extend(mountinfo::volumes_from_gvfs(&g, &names));
    }
    remote::merge_into(&mut vols, &remote_vols);
    for v in vols.iter_mut() {
        if let Some(mp) = v.mount_point().map(Path::to_path_buf) {
            let t = if v.kind == VolumeKind::Network { Duration::from_millis(800) } else { Duration::from_millis(400) };
            if let Some(Some((cap, avail))) = with_timeout(t, move || fs_usage(&mp)) {
                v.free = Some(avail);
                if v.size == 0 {
                    v.size = cap;
                }
            }
        }
    }
    model::sort_volumes(&mut vols);
    Some((vols, backend))
}

fn coalesce_thread(shared: Arc<Shared>, rx: mpsc::Receiver<()>) {
    let mut first = true;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(()) => {}
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if shared.stop.load(Ordering::SeqCst) {
                    return;
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
        // Wait until the burst is over (bounded, so a constant stream still updates).
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(1) {
            match rx.recv_timeout(shared.config.coalesce) {
                Ok(()) => continue,
                Err(_) => break,
            }
        }
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let Some((vols, backend)) = build_volumes(&shared) else { continue };
        let changed = {
            let mut st = shared.state.lock();
            st.backend = backend;
            let changed = st.volumes != vols || first;
            st.volumes = vols.clone();
            changed
        };
        first = false;
        if changed && !shared.stop.load(Ordering::SeqCst) {
            (shared.callback)(&vols);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mountinfo_fallback_monitor() {
        // UDisks2 disabled: the monitor lists mounts from a fake mount table and notices changes.
        let t = tempfile::tempdir().unwrap();
        let mi = t.path().join("mountinfo");
        std::fs::write(&mi, "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:40 / /mnt/nas rw - cifs //nas/share rw\n").unwrap();
        let (tx, rx) = mpsc::channel::<Vec<Volume>>();
        let tx = Mutex::new(tx);
        let cfg = MonitorConfig {
            bus: Bus::Address("unix:path=/nonexistent".into()),
            use_udisks: false,
            mountinfo: mi.clone(),
            gvfs_dir: None,
            coalesce: Duration::from_millis(20),
            context: ClassifyContext { home: "/home/u".into(), uid: 1000 },
            gvfs_monitors: None,
        };
        let mon = VolumeMonitor::start(cfg, move |v| {
            let _ = tx.lock().send(v.to_vec());
        });
        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].name, "share");
        assert_eq!(first[0].kind, VolumeKind::Network);
        assert_eq!(mon.backend(), MonitorBackend::MountInfo);
        assert_eq!(mon.volume_for_path(Path::new("/mnt/nas/a/b")).unwrap().id, "mount:/mnt/nas");
        // A regular file never signals POLLPRI; the monitor re-reads it on its poll timeout.
        std::fs::write(&mi, "1 0 8:1 / / rw - ext4 /dev/sda1 rw\n2 1 0:40 / /mnt/nas rw - cifs //nas/share rw\n3 1 8:17 / /media/u/STICK rw - vfat /dev/sdb1 rw\n").unwrap();
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(second.len(), 2);
        assert!(second.iter().any(|v| v.name == "STICK" && v.can_unmount));
        let missing = Arc::new(Mutex::new(None));
        let m2 = missing.clone();
        mon.mount("udisks:/nope", move |r| *m2.lock() = Some(r));
        let deadline = Instant::now() + Duration::from_secs(5);
        while missing.lock().is_none() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(missing.lock().as_ref().unwrap().as_ref().unwrap_err().kind, ErrorKind::NotFound);
        drop(mon);
    }

    #[test]
    fn unreachable_udisks_falls_back() {
        let t = tempfile::tempdir().unwrap();
        let mi = t.path().join("mountinfo");
        std::fs::write(&mi, "2 1 0:40 / /mnt/nas rw - nfs4 server:/export rw\n").unwrap();
        let (tx, rx) = mpsc::channel::<Vec<Volume>>();
        let tx = Mutex::new(tx);
        let cfg = MonitorConfig {
            bus: Bus::Address(format!("unix:path={}", t.path().join("no-bus").display())),
            use_udisks: true,
            mountinfo: mi,
            gvfs_dir: None,
            coalesce: Duration::from_millis(20),
            context: ClassifyContext { home: "/home/u".into(), uid: 1000 },
            gvfs_monitors: None,
        };
        let mon = VolumeMonitor::start(cfg, move |v| {
            let _ = tx.lock().send(v.to_vec());
        });
        let v = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(v.len(), 1);
        assert_eq!(mon.backend(), MonitorBackend::MountInfo);
        assert!(fs_usage(Path::new("/")).is_some_and(|(cap, _)| cap > 0));
    }
}
