//! How this copy of Finder was installed, and therefore how (or whether) it may update itself.
//!
//! | channel | what Finder does |
//! |---------|------------------|
//! | AppImage (`$APPIMAGE`, running from its mount) | replaces the AppImage file, keeps the old one as `<name>.previous` |
//! | user install by `install.sh` (manifest lists this binary, user-writable) | runs the new tarball's `install.sh` for the same prefix, with a backup |
//! | package manager (`/usr`, owned by a package) or any unwritable install | never touches it: shows the notes and the command to run |
//! | anything else | notifies only |
//!
//! Finder never uses `sudo`, `pkexec` or any other elevation for updates.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::release::{FilePlan, Release};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Manager {
    Apt,
    Dnf,
    Zypper,
    Pacman,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ManualKind {
    /// Installed by a package manager (or in a system location of a distribution that uses one).
    Package(Manager),
    /// `install.sh --system` into /usr or another place only root can write.
    SystemTarball,
    /// A user install whose directories are not writable now.
    ReadOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Channel {
    /// Running from an AppImage that can be replaced.
    AppImage { path: PathBuf },
    /// A user install made by `install.sh`.
    UserTarball(TarballInstall),
    /// Update by hand: Finder shows what to do.
    Manual { kind: ManualKind, exe: PathBuf },
    /// Not an installed copy (development build, unknown layout): notify only.
    Unknown { reason: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TarballInstall {
    pub exe: PathBuf,
    pub manifest_path: PathBuf,
    pub manifest: Manifest,
    /// Arguments for the new tarball's `install.sh` that reproduce this install.
    pub install_args: Vec<String>,
}

/// The files `install.sh` recorded (see its header): `version`, `mode`, `R` roots, `D` directories
/// it created, `F` files it installed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub version: String,
    pub mode: String,
    pub roots: Vec<PathBuf>,
    pub dirs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
}

impl Manifest {
    pub fn parse(text: &str) -> Option<Manifest> {
        let mut m = Manifest::default();
        let mut header = false;
        for line in text.lines() {
            if line.starts_with("# macsuite-finder install manifest") {
                header = true;
                continue;
            }
            if let Some(v) = line.strip_prefix("version ") {
                m.version = v.to_string();
            } else if let Some(v) = line.strip_prefix("mode ") {
                m.mode = v.to_string();
            } else if let Some(v) = line.strip_prefix("R ") {
                m.roots.push(PathBuf::from(v));
            } else if let Some(v) = line.strip_prefix("D ") {
                m.dirs.push(PathBuf::from(v));
            } else if let Some(v) = line.strip_prefix("F ") {
                m.files.push(PathBuf::from(v));
            }
        }
        // Every path must be absolute: a manifest is data we replay file operations from.
        let ok = header && !m.mode.is_empty() && m.roots.len() >= 4 && m.files.iter().chain(&m.dirs).chain(&m.roots).all(|p| p.is_absolute() && !p.components().any(|c| matches!(c, std::path::Component::ParentDir)));
        ok.then_some(m)
    }

    pub fn has_portal(&self) -> bool {
        self.files.iter().any(|f| f.file_name().is_some_and(|n| n == "macsuite-portal-integration"))
    }
}

impl Channel {
    /// Whether Finder may download and install an update itself.
    pub fn can_self_update(&self) -> bool {
        matches!(self, Channel::AppImage { .. } | Channel::UserTarball(_))
    }

    /// Short name for logs and the details line.
    pub fn label(&self) -> &'static str {
        match self {
            Channel::AppImage { .. } => "AppImage",
            Channel::UserTarball(_) => "user install",
            Channel::Manual { kind: ManualKind::Package(_), .. } => "package",
            Channel::Manual { kind: ManualKind::SystemTarball, .. } => "system install",
            Channel::Manual { kind: ManualKind::ReadOnly, .. } => "read-only install",
            Channel::Unknown { .. } => "unknown install",
        }
    }
}

/// What detection looks at. `from_env` fills it in from the running process; tests build their own.
pub struct Probe {
    /// `$APPIMAGE`.
    pub appimage: Option<OsString>,
    /// The running executable (`/proc/self/exe`, canonical).
    pub exe: PathBuf,
    pub home: Option<PathBuf>,
    pub xdg_data_home: Option<PathBuf>,
    /// Contents of `/etc/os-release`.
    pub os_release: Option<String>,
    pub uid: u32,
    /// Directories whose contents belong to the system or a package manager.
    pub system_roots: Vec<PathBuf>,
    /// Which package manager owns this file (asks `pacman -Qo`, `dpkg -S`, `rpm -qf`).
    #[allow(clippy::type_complexity)]
    pub owner: Box<dyn Fn(&Path) -> Option<Manager> + Send + Sync>,
}

impl Probe {
    pub fn from_env() -> Probe {
        let exe = std::env::current_exe().and_then(std::fs::canonicalize).unwrap_or_default();
        Probe {
            appimage: std::env::var_os("APPIMAGE"),
            exe,
            home: std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()),
            xdg_data_home: std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()),
            os_release: std::fs::read_to_string("/etc/os-release").ok(),
            uid: unsafe { libc::getuid() },
            system_roots: ["/usr", "/opt", "/bin", "/sbin", "/lib", "/lib64"].iter().map(PathBuf::from).collect(),
            owner: Box::new(package_owner),
        }
    }

    fn data_home(&self) -> Option<PathBuf> {
        self.xdg_data_home.clone().or_else(|| self.home.as_ref().map(|h| h.join(".local/share")))
    }
}

pub fn writable(p: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(p.as_os_str().as_bytes()).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
}

fn owned_by(p: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).is_ok_and(|m| m.uid() == uid)
}

/// A path component the AppImage runtime puts in the path of the mounted (or extracted) image.
fn inside_appimage(exe: &Path) -> bool {
    exe.components().any(|c| c.as_os_str().to_str().is_some_and(|s| s.starts_with(".mount_") || s.starts_with("appimage_extracted_")))
}

fn manager_from_os_release(os: &str) -> Option<Manager> {
    let mut ids = Vec::new();
    for line in os.lines() {
        if let Some(v) = line.strip_prefix("ID=").or_else(|| line.strip_prefix("ID_LIKE=")) {
            ids.extend(v.trim_matches('"').split_whitespace().map(str::to_ascii_lowercase));
        }
    }
    ids.iter().find_map(|i| match i.as_str() {
        "debian" | "ubuntu" => Some(Manager::Apt),
        "fedora" | "rhel" | "centos" => Some(Manager::Dnf),
        "suse" | "opensuse" | "opensuse-leap" | "opensuse-tumbleweed" => Some(Manager::Zypper),
        "arch" | "manjaro" | "endeavouros" => Some(Manager::Pacman),
        _ => None,
    })
}

/// Ask the system's package databases who owns `file`. Runs read-only queries with a short
/// time limit; call it from a worker thread.
pub fn package_owner(file: &Path) -> Option<Manager> {
    for (tool, args, mgr) in [("pacman", &["-Qo"][..], Manager::Pacman), ("dpkg", &["-S"][..], Manager::Apt), ("rpm", &["-qf"][..], Manager::Dnf)] {
        let Some(exe) = ["/usr/bin", "/bin", "/usr/sbin"].iter().map(|d| Path::new(d).join(tool)).find(|p| p.is_file()) else { continue };
        let child = std::process::Command::new(exe).args(args).arg(file).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn();
        let Ok(mut child) = child else { continue };
        let start = std::time::Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    if st.success() {
                        // rpm exits 0 only when a package owns the file; on rpm-based systems
                        // that may be zypper's world.
                        let os = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
                        return Some(if mgr == Manager::Dnf { manager_from_os_release(&os).filter(|m| matches!(m, Manager::Dnf | Manager::Zypper)).unwrap_or(Manager::Dnf) } else { mgr });
                    }
                    break;
                }
                Ok(None) if start.elapsed() < std::time::Duration::from_secs(4) => std::thread::sleep(std::time::Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
    None
}

pub fn detect(p: &Probe) -> Channel {
    // 1. AppImage: the variable names a replaceable file and we are running from its mount.
    if let Some(var) = &p.appimage {
        let path = PathBuf::from(var);
        if path.is_absolute() && inside_appimage(&p.exe) {
            let real = std::fs::canonicalize(&path).unwrap_or(path);
            let dir = real.parent().map(Path::to_path_buf).unwrap_or_default();
            let is_file = std::fs::symlink_metadata(&real).is_ok_and(|m| m.file_type().is_file());
            return if is_file && writable(&dir) && writable(&real) && owned_by(&real, p.uid) {
                Channel::AppImage { path: real }
            } else if is_file {
                Channel::Manual { kind: ManualKind::ReadOnly, exe: real }
            } else {
                Channel::Unknown { reason: "$APPIMAGE does not name a file".into() }
            };
        }
    }
    // 2. An install made by install.sh: its manifest lists this very binary.
    let mut manifests = Vec::new();
    if let Some(prefix) = p.exe.parent().and_then(Path::parent) {
        manifests.push(prefix.join("share/macsuite-finder-install/install-manifest"));
    }
    if let Some(d) = p.data_home() {
        manifests.push(d.join("macsuite-finder-install/install-manifest"));
    }
    for mp in manifests {
        let Some(m) = std::fs::read_to_string(&mp).ok().and_then(|t| Manifest::parse(&t)) else { continue };
        let lists_exe = m.files.iter().any(|f| std::fs::canonicalize(f).is_ok_and(|c| c == p.exe));
        if !lists_exe {
            continue;
        }
        if m.mode != "user" {
            return Channel::Manual { kind: ManualKind::SystemTarball, exe: p.exe.clone() };
        }
        let (prefix, bindir, datadir) = (&m.roots[0], &m.roots[1], &m.roots[2]);
        let dirs_writable = writable(bindir) && writable(&mp.parent().map(Path::to_path_buf).unwrap_or_default()) && m.files.iter().all(|f| f.parent().is_none_or(|d| !d.exists() || writable(d)));
        if !dirs_writable || !owned_by(&p.exe, p.uid) {
            return Channel::Manual { kind: ManualKind::ReadOnly, exe: p.exe.clone() };
        }
        let default_prefix = p.home.as_ref().map(|h| h.join(".local"));
        let mut args = Vec::new();
        if Some(prefix) == default_prefix.as_ref() && *bindir == prefix.join("bin") && Some(datadir.clone()) == p.data_home() {
            // Default user install: no arguments reproduce it.
        } else if *bindir == prefix.join("bin") && *datadir == prefix.join("share") {
            args.push("--prefix".to_string());
            args.push(prefix.to_string_lossy().into_owned());
        } else {
            return Channel::Unknown { reason: "the install uses a custom directory layout".into() };
        }
        if m.has_portal() {
            args.push("--with-portal".into());
        }
        return Channel::UserTarball(TarballInstall { exe: p.exe.clone(), manifest_path: mp, manifest: m, install_args: args });
    }
    // 3. System locations: a package manager's.
    if p.system_roots.iter().any(|r| p.exe.starts_with(r)) {
        let by_db = (p.owner)(&p.exe);
        let mgr = by_db.or_else(|| p.os_release.as_deref().and_then(manager_from_os_release));
        // /usr/local and /opt are not package-owned by default; without an owner they stay manual.
        return match mgr {
            Some(m) if by_db.is_some() || p.exe.starts_with("/usr") && !p.exe.starts_with("/usr/local") => Channel::Manual { kind: ManualKind::Package(m), exe: p.exe.clone() },
            _ => Channel::Manual { kind: ManualKind::SystemTarball, exe: p.exe.clone() },
        };
    }
    Channel::Unknown { reason: format!("{} is not an installed copy of Finder", p.exe.display()) }
}

/// What to tell the user for channels Finder does not update itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instructions {
    /// One or two sentences.
    pub text: String,
    /// A command to copy (never run by Finder).
    pub command: Option<String>,
    /// The release page.
    pub page: String,
}

pub fn instructions(channel: &Channel, rel: &Release, plan: Option<&FilePlan>) -> Instructions {
    let page = rel.page.clone();
    let v = &rel.version;
    let arch = crate::release::arch();
    match channel {
        Channel::Manual { kind: ManualKind::Package(m), .. } => {
            let (file, cmd) = match m {
                Manager::Apt => {
                    let f = plan.and_then(|p| p.deb.as_ref().map(|a| a.name.clone())).unwrap_or_else(|| crate::release::deb_name(v, arch));
                    (f.clone(), format!("sudo apt install ./{f}"))
                }
                Manager::Dnf => {
                    let f = plan.and_then(|p| p.rpm.as_ref().map(|a| a.name.clone())).unwrap_or_else(|| crate::release::rpm_name(v, arch));
                    (f.clone(), format!("sudo dnf install ./{f}"))
                }
                Manager::Zypper => {
                    let f = plan.and_then(|p| p.rpm.as_ref().map(|a| a.name.clone())).unwrap_or_else(|| crate::release::rpm_name(v, arch));
                    (f.clone(), format!("sudo zypper install ./{f}"))
                }
                Manager::Pacman => (String::new(), "sudo pacman -Syu macsuite-finder".to_string()),
            };
            let text = if file.is_empty() {
                "Finder was installed by your package manager, so it can’t update itself. Update it with the command below, or build the new PKGBUILD.".to_string()
            } else {
                format!("Finder was installed by your package manager, so it can’t update itself. Download {file} from the release page, then run the command below in the folder it is in.")
            };
            Instructions { text, command: Some(cmd), page }
        }
        Channel::Manual { kind: ManualKind::SystemTarball, .. } => Instructions {
            text: "Finder was installed for all users, so it can’t update itself. Download the .tar.xz from the release page, extract it, and run the installer yourself with administrator rights.".into(),
            command: Some("sudo ./install.sh --system".into()),
            page,
        },
        Channel::Manual { kind: ManualKind::ReadOnly, .. } => Instructions { text: "Finder’s files can’t be changed by your account, so it can’t update itself. Download the new version from the release page.".into(), command: None, page },
        _ => Instructions { text: "Finder can’t tell how it was installed, so it can’t update itself. Download the new version from the release page.".into(), command: None, page },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn probe(exe: &Path) -> Probe {
        Probe { appimage: None, exe: exe.to_path_buf(), home: None, xdg_data_home: None, os_release: None, uid: unsafe { libc::getuid() }, system_roots: vec![PathBuf::from("/usr")], owner: Box::new(|_| None) }
    }

    fn manifest_text(prefix: &Path, mode: &str, files: &[&Path], portal: bool) -> String {
        let mut s = format!("# macsuite-finder install manifest v1\nversion 0.1.0\nmode {mode}\nR {p}\nR {p}/bin\nR {p}/share\nR {p}/lib/systemd/user\n", p = prefix.display());
        for f in files {
            s.push_str(&format!("F {}\n", f.display()));
        }
        if portal {
            s.push_str(&format!("F {}/bin/macsuite-portal-integration\n", prefix.display()));
        }
        s
    }

    fn make_install(root: &Path, mode: &str) -> (PathBuf, PathBuf) {
        let prefix = root.join("opt-prefix");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("share/macsuite-finder-install")).unwrap();
        let exe = prefix.join("bin/macsuite-finder");
        std::fs::write(&exe, b"\x7fELF").unwrap();
        let exe = std::fs::canonicalize(exe).unwrap();
        let prefix = std::fs::canonicalize(prefix).unwrap();
        std::fs::write(prefix.join("share/macsuite-finder-install/install-manifest"), manifest_text(&prefix, mode, &[&exe], false)).unwrap();
        (prefix, exe)
    }

    #[test]
    fn manifest_parser() {
        let dir = tempfile::tempdir().unwrap();
        let t = manifest_text(dir.path(), "user", &[Path::new("/a/b")], true);
        let m = Manifest::parse(&t).unwrap();
        assert_eq!(m.mode, "user");
        assert_eq!(m.version, "0.1.0");
        assert_eq!(m.roots.len(), 4);
        assert!(m.has_portal());
        assert!(Manifest::parse("garbage").is_none());
        assert!(Manifest::parse(&t.replace("F /a/b", "F relative/path")).is_none());
        assert!(Manifest::parse(&t.replace("F /a/b", "F /a/../b")).is_none());
        assert!(Manifest::parse(&t.replace("# macsuite-finder install manifest v1\n", "")).is_none());
    }

    #[test]
    fn appimage_running_from_its_mount_is_updatable() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("Finder.AppImage");
        std::fs::write(&img, b"\x7fELF").unwrap();
        let mut p = probe(Path::new("/tmp/.mount_FinderAb12/usr/bin/macsuite-finder"));
        p.appimage = Some(img.clone().into());
        assert_eq!(detect(&p), Channel::AppImage { path: std::fs::canonicalize(&img).unwrap() });
    }

    #[test]
    fn appimage_variable_without_a_mount_is_not_trusted() {
        // $APPIMAGE set by something else while running an ordinary binary.
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("Other.AppImage");
        std::fs::write(&img, b"x").unwrap();
        let mut p = probe(Path::new("/home/someone/bin/macsuite-finder"));
        p.appimage = Some(img.into());
        assert!(matches!(detect(&p), Channel::Unknown { .. }));
        // A relative or missing path is not accepted either.
        p.exe = PathBuf::from("/tmp/.mount_x/usr/bin/macsuite-finder");
        p.appimage = Some("relative.AppImage".into());
        assert!(matches!(detect(&p), Channel::Unknown { .. }));
        p.appimage = Some(dir.path().join("missing.AppImage").into());
        assert!(matches!(detect(&p), Channel::Unknown { .. }));
    }

    #[test]
    fn unwritable_appimage_directory_is_manual() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("ro");
        std::fs::create_dir(&sub).unwrap();
        let img = sub.join("Finder.AppImage");
        std::fs::write(&img, b"\x7fELF").unwrap();
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o555)).unwrap();
        let mut p = probe(Path::new("/tmp/.mount_FinderAb12/usr/bin/macsuite-finder"));
        p.appimage = Some(img.into());
        let c = detect(&p);
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(c, Channel::Manual { kind: ManualKind::ReadOnly, .. }), "{c:?}");
        assert!(!c.can_self_update());
    }

    #[test]
    fn user_install_is_found_through_its_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let (prefix, exe) = make_install(dir.path(), "user");
        let c = detect(&probe(&exe));
        let Channel::UserTarball(t) = c else { panic!("{c:?}") };
        assert_eq!(t.install_args, ["--prefix", prefix.to_str().unwrap()]);
        assert_eq!(t.manifest.version, "0.1.0");
    }

    #[test]
    fn default_user_install_needs_no_arguments_and_portal_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let prefix = home.join(".local");
        std::fs::create_dir_all(prefix.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("share/macsuite-finder-install")).unwrap();
        let exe = prefix.join("bin/macsuite-finder");
        std::fs::write(&exe, b"\x7fELF").unwrap();
        std::fs::write(prefix.join("share/macsuite-finder-install/install-manifest"), manifest_text(&prefix, "user", &[&exe], true)).unwrap();
        let mut p = probe(&exe);
        p.home = Some(home);
        let Channel::UserTarball(t) = detect(&p) else { panic!() };
        assert_eq!(t.install_args, ["--with-portal"]);
    }

    #[test]
    fn manifest_that_does_not_list_this_binary_is_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let (prefix, _exe) = make_install(dir.path(), "user");
        let other = prefix.join("bin/other-copy");
        std::fs::write(&other, b"\x7fELF").unwrap();
        assert!(matches!(detect(&probe(&std::fs::canonicalize(other).unwrap())), Channel::Unknown { .. }));
    }

    #[test]
    fn system_install_by_tarball_is_manual_and_never_elevated() {
        let dir = tempfile::tempdir().unwrap();
        let (_p, exe) = make_install(dir.path(), "system");
        let c = detect(&probe(&exe));
        assert!(matches!(c, Channel::Manual { kind: ManualKind::SystemTarball, .. }));
        assert!(!c.can_self_update());
    }

    #[test]
    fn package_installs_get_the_right_command() {
        let mut p = probe(Path::new("/usr/bin/macsuite-finder"));
        p.owner = Box::new(|_| Some(Manager::Apt));
        let c = detect(&p);
        assert!(matches!(c, Channel::Manual { kind: ManualKind::Package(Manager::Apt), .. }));
        let mut p = probe(Path::new("/usr/bin/macsuite-finder"));
        p.os_release = Some("ID=arch\n".into());
        assert!(matches!(detect(&p), Channel::Manual { kind: ManualKind::Package(Manager::Pacman), .. }));
        let mut p = probe(Path::new("/usr/bin/macsuite-finder"));
        p.os_release = Some("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\"\n".into());
        assert!(matches!(detect(&p), Channel::Manual { kind: ManualKind::Package(Manager::Zypper), .. }));
        // /usr/local without a package owner is a manual (tarball-style) install.
        let mut p = probe(Path::new("/usr/local/bin/macsuite-finder"));
        p.os_release = Some("ID=debian\n".into());
        p.system_roots.push(PathBuf::from("/usr/local"));
        assert!(matches!(detect(&p), Channel::Manual { kind: ManualKind::SystemTarball, .. }));
    }

    #[test]
    fn development_builds_and_strangers_are_notify_only() {
        let c = detect(&probe(Path::new("/home/dev/src/target/debug/macsuite-finder")));
        assert!(matches!(c, Channel::Unknown { .. }));
        assert!(!c.can_self_update());
    }

    fn release() -> Release {
        crate::release::parse_latest(
            &crate::config::Config::production(),
            serde_json::json!({"tag_name": "v0.2.0", "name": "Finder 0.2.0", "body": "x", "assets": []}).to_string().as_bytes(),
            false,
        )
        .unwrap()
        .unwrap()
    }

    #[test]
    fn instructions_are_commands_to_copy_not_to_run() {
        let r = release();
        let apt = instructions(&Channel::Manual { kind: ManualKind::Package(Manager::Apt), exe: "/usr/bin/x".into() }, &r, None);
        assert!(apt.command.as_deref().unwrap().starts_with("sudo apt install ./macsuite-finder_0.2.0-1_"));
        let dnf = instructions(&Channel::Manual { kind: ManualKind::Package(Manager::Dnf), exe: "/usr/bin/x".into() }, &r, None);
        assert!(dnf.command.unwrap().starts_with("sudo dnf install ./macsuite-finder-0.2.0-1."));
        let pac = instructions(&Channel::Manual { kind: ManualKind::Package(Manager::Pacman), exe: "/usr/bin/x".into() }, &r, None);
        assert_eq!(pac.command.as_deref(), Some("sudo pacman -Syu macsuite-finder"));
        let sys = instructions(&Channel::Manual { kind: ManualKind::SystemTarball, exe: "/usr/bin/x".into() }, &r, None);
        assert_eq!(sys.command.as_deref(), Some("sudo ./install.sh --system"));
        assert!(sys.page.starts_with("https://github.com/"));
    }
}
