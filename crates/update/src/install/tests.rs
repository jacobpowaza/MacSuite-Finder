use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use super::*;
use crate::channel::{Probe, detect};
use crate::download::Verified;
use crate::verify::sha256;

struct At {
    point: &'static str,
    what: Hook,
    seen: RefCell<Vec<String>>,
}

impl At {
    fn new(point: &'static str, what: Hook) -> At {
        At { point, what, seen: RefCell::new(vec![]) }
    }
}

impl Hooks for At {
    fn at(&self, p: &str) -> Hook {
        self.seen.borrow_mut().push(p.to_string());
        if p == self.point { self.what.clone() } else { Hook::Continue }
    }
}

fn no_progress(_: Progress) {}

fn elf(tag: &str) -> Vec<u8> {
    let mut v = b"\x7fELF".to_vec();
    v.extend_from_slice(tag.as_bytes());
    v.extend(std::iter::repeat_n(7u8, 5000));
    v
}

fn verified(dir: &Path, name: &str, bytes: &[u8]) -> Verified {
    let path = dir.join(name);
    std::fs::write(&path, bytes).unwrap();
    Verified { path, name: name.into(), size: bytes.len() as u64, digest: sha256(bytes) }
}

fn listing(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

// ---- AppImage ----------------------------------------------------------------------------------

struct AppImageEnv {
    _root: tempfile::TempDir,
    data: PathBuf,
    img: PathBuf,
    new: Verified,
}

fn appimage_env() -> AppImageEnv {
    let root = tempfile::tempdir().unwrap();
    let apps = root.path().join("apps");
    std::fs::create_dir(&apps).unwrap();
    let img = apps.join("Finder.AppImage");
    std::fs::write(&img, elf("old")).unwrap();
    std::fs::set_permissions(&img, std::fs::Permissions::from_mode(0o755)).unwrap();
    let dl = root.path().join("dl");
    std::fs::create_dir(&dl).unwrap();
    let new = verified(&dl, "macsuite-finder-0.2.0-x86_64.AppImage", &elf("new"));
    AppImageEnv { data: root.path().join("data"), img, new, _root: root }
}

#[test]
fn appimage_install_replaces_and_keeps_previous() {
    let e = appimage_env();
    let r = install_appimage(&e.data, &NoHooks, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap();
    assert!(r.can_revert);
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("new"));
    assert_eq!(std::fs::read(previous_path(&e.img)).unwrap(), elf("old"));
    assert_eq!(std::fs::metadata(&e.img).unwrap().permissions().mode() & 0o111, 0o111, "executable");
    assert_eq!(listing(e.img.parent().unwrap()), ["Finder.AppImage", "Finder.AppImage.previous"], "no temp files left");
    assert_eq!(Journal::load(&e.data).unwrap().state, JState::Done);
    // Revert puts the old file back.
    revert_appimage(&e.data, &e.img).unwrap();
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
    assert_eq!(listing(e.img.parent().unwrap()), ["Finder.AppImage"]);
    assert!(revert_appimage(&e.data, &e.img).is_err(), "nothing left to revert to");
}

#[test]
fn appimage_refuses_downgrade_same_version_and_non_programs() {
    let e = appimage_env();
    for (from, to) in [("0.2.0", "0.1.0"), ("0.2.0", "0.2.0"), ("0.1.0", "0.1.0-rc.1"), ("bogus", "0.2.0")] {
        let err = install_appimage(&e.data, &NoHooks, &e.new, &e.img, from, to, &mut no_progress).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Downgrade, "{from} -> {to}");
    }
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
    let dl = e.new.path.parent().unwrap().to_path_buf();
    let text = verified(&dl, "notelf.AppImage", b"#!/bin/sh\necho hi\n");
    let err = install_appimage(&e.data, &NoHooks, &text, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Install);
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
    assert_eq!(listing(e.img.parent().unwrap()), ["Finder.AppImage"]);
}

#[test]
fn appimage_file_changed_after_verification_is_caught() {
    let e = appimage_env();
    // The cached file was swapped after it was verified: the staged copy is re-hashed.
    std::fs::write(&e.new.path, elf("evil")).unwrap();
    let err = install_appimage(&e.data, &NoHooks, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Checksum);
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
    assert_eq!(listing(e.img.parent().unwrap()), ["Finder.AppImage"]);
}

#[test]
fn appimage_failed_restore_keeps_backup_and_recovery_can_retry() {
    struct BlockRestore(PathBuf);
    impl Hooks for BlockRestore {
        fn at(&self, point: &str) -> Hook {
            if point == "after_commit" {
                std::fs::remove_file(&self.0).unwrap();
                std::fs::create_dir(&self.0).unwrap();
                Hook::Fail
            } else {
                Hook::Continue
            }
        }
    }
    let e = appimage_env();
    let err = install_appimage(&e.data, &BlockRestore(e.img.clone()), &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert!(err.message.contains("couldn’t be restored"));
    let journal = Journal::load(&e.data).unwrap();
    assert_eq!(journal.state, JState::Committed);
    assert_eq!(std::fs::read(journal.prev_tmp.unwrap()).unwrap(), elf("old"));
    assert!(recover(&e.data, &e.data).is_none(), "restore remains blocked");
    std::fs::remove_dir(&e.img).unwrap();
    assert!(matches!(recover(&e.data, &e.data), Some(Recovered::RolledBack { .. })));
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
}

const APPIMAGE_POINTS: &[&str] = &["begin", "after_stage", "after_link", "before_commit", "after_commit", "after_verify"];

#[test]
fn appimage_injected_failure_at_every_step_leaves_the_old_version() {
    for point in APPIMAGE_POINTS {
        let e = appimage_env();
        let h = At::new(point, Hook::Fail);
        let err = install_appimage(&e.data, &h, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Install, "{point}");
        assert!(err.message.contains("previous version was kept"), "{point}: {}", err.message);
        assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"), "old version must be in place after failure at {point}");
        assert_eq!(listing(e.img.parent().unwrap()), ["Finder.AppImage"], "no leftovers after failure at {point}");
        assert_eq!(Journal::load(&e.data).unwrap().state, JState::RolledBack, "{point}");
        assert!(h.seen.borrow().contains(&point.to_string()));
    }
}

#[test]
fn appimage_crash_at_every_step_is_repaired_by_recovery() {
    for point in APPIMAGE_POINTS {
        let e = appimage_env();
        let h = At::new(point, Hook::Crash);
        let err = install_appimage(&e.data, &h, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
        assert_eq!(err.detail, "simulated crash");
        // Whatever the state on disk, the AppImage is a complete file: old or new.
        let now = std::fs::read(&e.img).unwrap();
        assert!(now == elf("old") || now == elf("new"), "{point}");
        let rec = recover(&e.data, &e.data).unwrap_or_else(|| panic!("journal must need recovery after a crash at {point}"));
        let after = std::fs::read(&e.img).unwrap();
        match rec {
            Recovered::RolledBack { .. } => assert_eq!(after, elf("old"), "{point}"),
            Recovered::Completed { .. } => {
                assert_eq!(after, elf("new"), "{point}");
                assert_eq!(std::fs::read(previous_path(&e.img)).unwrap(), elf("old"), "{point}: previous kept after roll-forward");
            }
        }
        let names = listing(e.img.parent().unwrap());
        assert!(names.iter().all(|n| !n.starts_with('.')), "{point}: leftovers {names:?}");
        assert!(recover(&e.data, &e.data).is_none(), "{point}: recovery is idempotent");
    }
}

#[test]
fn appimage_crash_before_commit_rolls_back_and_after_commit_completes() {
    let e = appimage_env();
    install_appimage(&e.data, &At::new("before_commit", Hook::Crash), &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert!(matches!(recover(&e.data, &e.data), Some(Recovered::RolledBack { .. })));
    let e = appimage_env();
    install_appimage(&e.data, &At::new("after_commit", Hook::Crash), &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert!(matches!(recover(&e.data, &e.data), Some(Recovered::Completed { .. })));
}

#[test]
fn appimage_recovery_rolls_back_a_committed_file_that_does_not_match() {
    let e = appimage_env();
    install_appimage(&e.data, &At::new("after_commit", Hook::Crash), &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    // The new file got damaged before recovery ran.
    std::fs::write(&e.img, elf("damaged")).unwrap();
    assert!(matches!(recover(&e.data, &e.data), Some(Recovered::RolledBack { .. })));
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
}

#[test]
fn appimage_second_update_replaces_the_previous_copy() {
    let e = appimage_env();
    install_appimage(&e.data, &NoHooks, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap();
    let v3 = verified(e.new.path.parent().unwrap(), "macsuite-finder-0.3.0-x86_64.AppImage", &elf("v3"));
    install_appimage(&e.data, &NoHooks, &v3, &e.img, "0.2.0", "0.3.0", &mut no_progress).unwrap();
    assert_eq!(std::fs::read(previous_path(&e.img)).unwrap(), elf("new"));
}

#[test]
fn a_second_update_cannot_start_while_one_runs() {
    let e = appimage_env();
    let _lock = Lock::acquire(&e.data).unwrap();
    let err = install_appimage(&e.data, &NoHooks, &e.new, &e.img, "0.1.0", "0.2.0", &mut no_progress).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Install);
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old"));
}

// ---- Tarball -----------------------------------------------------------------------------------

fn arch() -> &'static str {
    crate::release::arch()
}

/// A release tarball like `packaging/make-tarball.sh` builds, around the repository's real
/// `install.sh`. `bin_version` is what the payload program prints for `--version`.
fn make_tarball(dir: &Path, version: &str, bin_version: &str, extra: &[(&str, &[u8])]) -> PathBuf {
    let top = format!("macsuite-finder-{version}-linux-{}", arch());
    let path = dir.join(format!("{top}.tar.xz"));
    let enc = liblzma::write::XzEncoder::new(std::fs::File::create(&path).unwrap(), 1);
    let mut b = tar::Builder::new(enc);
    let bin = format!("#!/bin/sh\ncase \"$1\" in --version|-V) echo 'macsuite-finder {bin_version}';; *) echo 'usage';; esac\n");
    let mut files: Vec<(String, Vec<u8>, u32)> = vec![
        (format!("{top}/VERSION"), format!("{version}\n").into_bytes(), 0o644),
        (format!("{top}/install.sh"), include_bytes!("../../../../install.sh").to_vec(), 0o755),
        (format!("{top}/uninstall.sh"), include_bytes!("../../../../uninstall.sh").to_vec(), 0o755),
        (format!("{top}/payload/usr/bin/macsuite-finder"), bin.into_bytes(), 0o755),
        (format!("{top}/payload/usr/share/doc/macsuite-finder/version.txt"), format!("data of {version}\n").into_bytes(), 0o644),
    ];
    for (p, d) in extra {
        files.push((format!("{top}/{p}"), d.to_vec(), 0o644));
    }
    for (p, d, mode) in files {
        let mut h = tar::Header::new_gnu();
        h.set_size(d.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        b.append_data(&mut h, &p, &d[..]).unwrap();
    }
    b.into_inner().unwrap().finish().unwrap();
    path
}

fn install_sh(tarball: &Path, work: &Path, prefix: &Path) {
    let top = extract_tarball(tarball, work).unwrap();
    let st = Command::new("bash").arg(top.join("install.sh")).args(["--prefix", prefix.to_str().unwrap()]).env("HOME", work).stdout(Stdio::null()).status().unwrap();
    assert!(st.success());
}

struct TarEnv {
    root: tempfile::TempDir,
    data: PathBuf,
    cache: PathBuf,
    prefix: PathBuf,
    channel: TarballInstall,
}

fn tarball_env() -> TarEnv {
    let root = tempfile::tempdir().unwrap();
    let r = std::fs::canonicalize(root.path()).unwrap();
    let prefix = r.join("prefix");
    let old = make_tarball(&r, "0.1.0", "0.1.0", &[]);
    install_sh(&old, &r.join("old-stage"), &prefix);
    let exe = std::fs::canonicalize(prefix.join("bin/macsuite-finder")).unwrap();
    let probe = Probe { appimage: None, exe, home: None, xdg_data_home: None, os_release: None, uid: unsafe { libc::getuid() }, system_roots: vec![], owner: Box::new(|_| None) };
    let Channel::UserTarball(channel) = detect(&probe) else { panic!("install not detected as a user install") };
    assert_eq!(channel.install_args, ["--prefix", prefix.to_str().unwrap()]);
    TarEnv { data: r.join("data"), cache: r.join("cache"), prefix, channel, root }
}

fn snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    fn walk(d: &Path, base: &Path, out: &mut Vec<(String, Vec<u8>)>) {
        for e in std::fs::read_dir(d).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, base, out);
            } else {
                out.push((p.strip_prefix(base).unwrap().to_string_lossy().into_owned(), std::fs::read(&p).unwrap()));
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn run_exe(e: &TarEnv) -> String {
    let out = Command::new(&e.channel.exe).arg("--version").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn do_install(e: &TarEnv, tarball: &Path, hooks: &dyn Hooks) -> Result<InstallReport> {
    let bytes = std::fs::read(tarball).unwrap();
    let v = Verified { path: tarball.to_path_buf(), name: tarball.file_name().unwrap().to_string_lossy().into_owned(), size: bytes.len() as u64, digest: sha256(&bytes) };
    let cancel = AtomicBool::new(false);
    install_tarball(&e.data, &e.cache, hooks, &v, &e.channel, "0.1.0", "0.2.0", &mut no_progress, &cancel)
}

#[test]
fn tarball_install_updates_files_keeps_user_config_and_can_revert() {
    let e = tarball_env();
    // A user config directory next to the install: must stay byte-identical.
    let cfg = e.root.path().join("config/macsuite-finder");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(cfg.join("settings.toml"), "[general]\nvim = true\n").unwrap();
    let before_cfg = snapshot(&e.root.path().join("config"));
    assert_eq!(run_exe(&e), "macsuite-finder 0.1.0");
    let before = snapshot(&e.prefix);
    let new = make_tarball(e.root.path(), "0.2.0", "0.2.0", &[("payload/usr/share/doc/macsuite-finder/only-in-new.txt", b"new file\n")]);
    let r = do_install(&e, &new, &NoHooks).unwrap();
    assert_eq!(r.restart_exe, e.channel.exe);
    assert!(r.can_revert);
    assert_eq!(run_exe(&e), "macsuite-finder 0.2.0");
    assert!(e.prefix.join("share/doc/macsuite-finder/only-in-new.txt").exists());
    assert!(std::fs::read_to_string(e.prefix.join("share/macsuite-finder-install/install-manifest")).unwrap().contains("version 0.2.0"));
    assert_eq!(snapshot(&e.root.path().join("config")), before_cfg, "user config untouched");
    assert!(std::fs::read_dir(e.cache.clone()).map(|d| d.flatten().all(|e| !e.file_name().to_string_lossy().starts_with("stage-"))).unwrap_or(true), "staging directory removed");
    assert_eq!(revert_target(&e.data, &Channel::UserTarball(e.channel.clone()), "0.2.0").as_deref(), Some("0.1.0"));
    // Revert: the old files are back byte for byte and the new one's extra file is gone.
    revert_tarball(&e.data).unwrap();
    assert_eq!(snapshot(&e.prefix), before);
    assert_eq!(run_exe(&e), "macsuite-finder 0.1.0");
    assert!(revert_target(&e.data, &Channel::UserTarball(e.channel.clone()), "0.1.0").is_none());
    assert_eq!(snapshot(&e.root.path().join("config")), before_cfg);
}

#[test]
fn tarball_file_changed_after_verification_is_caught() {
    let e = tarball_env();
    let new = make_tarball(e.root.path(), "0.2.0", "0.2.0", &[]);
    let bytes = std::fs::read(&new).unwrap();
    let v = Verified { path: new.clone(), name: "release.tar.xz".into(), size: bytes.len() as u64, digest: sha256(&bytes) };
    std::fs::write(&new, b"tampered").unwrap();
    let before = snapshot(&e.prefix);
    let err = install_tarball(&e.data, &e.cache, &NoHooks, &v, &e.channel, "0.1.0", "0.2.0", &mut no_progress, &AtomicBool::new(false)).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Checksum);
    assert_eq!(snapshot(&e.prefix), before);
}

const TARBALL_POINTS: &[&str] = &["begin", "after_extract", "after_backup", "before_install", "after_install", "after_verify"];

#[test]
fn tarball_injected_failure_at_every_step_restores_the_old_version() {
    for point in TARBALL_POINTS {
        let e = tarball_env();
        let before = snapshot(&e.prefix);
        let new = make_tarball(e.root.path(), "0.2.0", "0.2.0", &[("payload/usr/share/doc/macsuite-finder/only-in-new.txt", b"new\n")]);
        let h = At::new(point, Hook::Fail);
        let err = do_install(&e, &new, &h).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Install, "{point}");
        assert_eq!(snapshot(&e.prefix), before, "install tree must be identical after a failure at {point}");
        assert_eq!(run_exe(&e), "macsuite-finder 0.1.0", "{point}");
        assert_eq!(Journal::load(&e.data).unwrap().state, JState::RolledBack, "{point}");
    }
}

#[test]
fn tarball_crash_at_every_step_is_repaired_by_recovery() {
    for point in TARBALL_POINTS {
        let e = tarball_env();
        let before = snapshot(&e.prefix);
        let new = make_tarball(e.root.path(), "0.2.0", "0.2.0", &[("payload/usr/share/doc/macsuite-finder/only-in-new.txt", b"new\n")]);
        let err = do_install(&e, &new, &At::new(point, Hook::Crash)).unwrap_err();
        assert_eq!(err.detail, "simulated crash");
        let rec = recover(&e.data, &e.cache);
        assert!(matches!(rec, Some(Recovered::RolledBack { .. })), "{point}: {rec:?}");
        assert_eq!(snapshot(&e.prefix), before, "{point}");
        assert!(recover(&e.data, &e.cache).is_none());
    }
}

#[test]
fn tarball_whose_binary_reports_the_wrong_version_is_rolled_back() {
    let e = tarball_env();
    let before = snapshot(&e.prefix);
    let new = make_tarball(e.root.path(), "0.2.0", "9.9.9", &[]);
    let err = do_install(&e, &new, &NoHooks).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Install);
    assert_eq!(snapshot(&e.prefix), before);
}

#[test]
fn tarball_whose_installer_fails_changes_nothing() {
    let e = tarball_env();
    let before = snapshot(&e.prefix);
    // An unexpected file in the payload makes install.sh stop before copying anything.
    let new = make_tarball(e.root.path(), "0.2.0", "0.2.0", &[("payload/usr/opt/evil", b"x")]);
    let err = do_install(&e, &new, &NoHooks).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Install);
    assert!(err.detail.contains("unexpected file in payload"), "{}", err.detail);
    assert_eq!(snapshot(&e.prefix), before);
}

#[test]
fn tarball_with_a_wrong_version_file_is_refused() {
    let e = tarball_env();
    let before = snapshot(&e.prefix);
    // The archive is named and checksummed as 0.2.0 but says it is 0.5.0 inside.
    let wrong = make_tarball(e.root.path(), "0.5.0", "0.5.0", &[]);
    let err = do_install(&e, &wrong, &NoHooks).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Install);
    assert_eq!(snapshot(&e.prefix), before);
}

// ---- Extraction safety -------------------------------------------------------------------------

fn raw_tar_xz(dir: &Path, name: &str, build: impl FnOnce(&mut tar::Builder<liblzma::write::XzEncoder<std::fs::File>>)) -> PathBuf {
    let path = dir.join(name);
    let mut b = tar::Builder::new(liblzma::write::XzEncoder::new(std::fs::File::create(&path).unwrap(), 1));
    build(&mut b);
    b.into_inner().unwrap().finish().unwrap();
    path
}

fn append(b: &mut tar::Builder<liblzma::write::XzEncoder<std::fs::File>>, path: &str, data: &[u8], ty: tar::EntryType, link: Option<&str>) {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(ty);
    h.set_size(data.len() as u64);
    h.set_mode(0o644);
    // Write the path bytes directly: `set_path` would refuse `..` and absolute names.
    let name = path.as_bytes();
    h.as_old_mut().name[..name.len()].copy_from_slice(name);
    if let Some(l) = link {
        h.set_link_name(l).unwrap();
    }
    h.set_cksum();
    b.append(&h, data).unwrap();
}

#[test]
fn extraction_rejects_traversal_links_devices_and_multiple_roots() {
    let dir = tempfile::tempdir().unwrap();
    let cases: Vec<(&str, Box<dyn FnOnce(&mut tar::Builder<liblzma::write::XzEncoder<std::fs::File>>)>)> = vec![
        ("dotdot", Box::new(|b| append(b, "top/../../escape", b"x", tar::EntryType::Regular, None))),
        ("absolute", Box::new(|b| append(b, "/tmp/escape-abs", b"x", tar::EntryType::Regular, None))),
        ("symlink", Box::new(|b| append(b, "top/link", b"", tar::EntryType::Symlink, Some("/etc/passwd")))),
        ("hardlink", Box::new(|b| append(b, "top/hl", b"", tar::EntryType::Link, Some("/etc/passwd")))),
        ("fifo", Box::new(|b| append(b, "top/fifo", b"", tar::EntryType::Fifo, None))),
        ("two roots", Box::new(|b| {
            append(b, "a/x", b"x", tar::EntryType::Regular, None);
            append(b, "b/y", b"y", tar::EntryType::Regular, None);
        })),
        ("empty", Box::new(|_| {})),
    ];
    for (name, build) in cases {
        let archive = raw_tar_xz(dir.path(), &format!("{name}.tar.xz"), build);
        let dest = dir.path().join(format!("out-{name}"));
        let err = extract_tarball(&archive, &dest).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Install, "{name}");
        assert!(!dir.path().join("escape").exists() && !Path::new("/tmp/escape-abs").exists(), "{name}: nothing escaped");
    }
    // Garbage and truncated archives are errors, not panics.
    std::fs::write(dir.path().join("junk.tar.xz"), b"not an archive").unwrap();
    assert!(extract_tarball(&dir.path().join("junk.tar.xz"), &dir.path().join("out-junk")).is_err());
    let good = make_tarball(dir.path(), "0.2.0", "0.2.0", &[]);
    let bytes = std::fs::read(&good).unwrap();
    std::fs::write(dir.path().join("trunc.tar.xz"), &bytes[..bytes.len() / 2]).unwrap();
    assert!(extract_tarball(&dir.path().join("trunc.tar.xz"), &dir.path().join("out-trunc")).is_err());
}

#[test]
fn extraction_drops_special_permission_bits() {
    let dir = tempfile::tempdir().unwrap();
    let archive = raw_tar_xz(dir.path(), "perm.tar.xz", |b| {
        let mut h = tar::Header::new_gnu();
        h.set_size(1);
        h.set_mode(0o6777);
        h.set_cksum();
        b.append_data(&mut h, "top/f", &b"x"[..]).unwrap();
    });
    let top = extract_tarball(&archive, &dir.path().join("out")).unwrap();
    let mode = std::fs::metadata(top.join("f")).unwrap().permissions().mode();
    assert_eq!(mode & 0o7000, 0, "no setuid/setgid/sticky: {mode:o}");
    assert_eq!(mode & 0o022, 0, "no group/other write: {mode:o}");
}
