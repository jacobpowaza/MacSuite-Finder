//! End-to-end tests against the local mock server, in temporary directories: check, download,
//! verify, install, revert, and everything that can go wrong on the way.

use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::download::Phase;
use crate::install::NoHooks;
use crate::mock::{Mock, ReleaseSpec, Signing};
use crate::release::{appimage_name, arch};

const REPO: &str = "owner/finder-test";

fn elf(tag: &str, n: usize) -> Vec<u8> {
    let mut v = b"\x7fELF".to_vec();
    v.extend_from_slice(tag.as_bytes());
    v.extend((0..n).map(|i| (i % 251) as u8));
    v
}

struct Env {
    mock: Mock,
    root: tempfile::TempDir,
    img: PathBuf,
    up: Updater,
}

fn env_with(current: &str, cfg_edit: impl FnOnce(&mut Config)) -> Env {
    let mock = Mock::start(REPO);
    let root = tempfile::tempdir().unwrap();
    let apps = root.path().join("apps");
    std::fs::create_dir_all(&apps).unwrap();
    let img = std::fs::canonicalize(&apps).unwrap().join("Finder.AppImage");
    std::fs::write(&img, elf("old", 100)).unwrap();
    let mut cfg = mock.config();
    cfg_edit(&mut cfg);
    let up = Updater::new(cfg, Dirs::under(root.path()), current, Channel::AppImage { path: img.clone() }).unwrap();
    Env { mock, root, img, up }
}

fn env() -> Env {
    env_with("0.1.0", |_| {})
}

fn spec(tag: &str) -> ReleaseSpec {
    let v = tag.trim_start_matches('v');
    ReleaseSpec::new(tag, vec![(appimage_name(v, arch()), elf(tag, 300_000))])
}

fn available(c: Checked) -> Box<Offer> {
    match c {
        Checked::Available(o) => o,
        other => panic!("expected an update, got {other:?}"),
    }
}

fn no_cancel() -> AtomicBool {
    AtomicBool::new(false)
}

fn download(e: &Env, o: &Offer) -> Result<Verified> {
    e.up.download(o, &no_cancel(), &mut |_| {})
}

#[test]
fn full_lifecycle_check_download_verify_install_revert() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 1_000).unwrap());
    assert_eq!(offer.release.version, "0.2.0");
    assert_eq!(offer.current, "0.1.0");
    assert!(offer.release.notes.contains("Release v0.2.0"));
    let Action::Install { asset } = &offer.action else { panic!("{:?}", offer.action) };
    assert_eq!(asset.name, appimage_name("0.2.0", arch()));

    let mut phases = Vec::new();
    let mut last = None;
    let v = e.up.download(&offer, &no_cancel(), &mut |p| {
        if phases.last() != Some(&p.phase) {
            phases.push(p.phase);
        }
        last = Some(p);
    })
    .unwrap();
    assert_eq!(phases, [Phase::Preparing, Phase::Downloading, Phase::Verifying]);
    assert_eq!(last.unwrap().done, asset.size);
    // The signed list was fetched before the big file.
    let hits = e.mock.hits();
    let pos = |needle: &str| hits.iter().position(|h| h.contains(needle)).unwrap_or_else(|| panic!("{needle} in {hits:?}"));
    assert!(pos("SHA256SUMS.sig") < pos(".AppImage"));
    assert!(pos("/SHA256SUMS") < pos(".AppImage"));
    // Cache files are private.
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&v.path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(v.path.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
    }

    let report = e.up.install(&offer, &v, &NoHooks, &mut |_| {}, &no_cancel()).unwrap();
    assert_eq!(report.to, "0.2.0");
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("v0.2.0", 300_000));
    assert_eq!(e.up.revert_target().as_deref(), Some("previous"));
    assert!(!e.up.dirs.cache.join("0.2.0").exists(), "the cached download is removed after installing");
    let restart = e.up.revert().unwrap();
    assert_eq!(restart, e.img);
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old", 100));
    assert!(e.up.revert_target().is_none());
    // Nothing of the updater lives outside its three directories and the AppImage's folder.
    let apps: Vec<_> = std::fs::read_dir(e.img.parent().unwrap()).unwrap().flatten().map(|d| d.file_name()).collect();
    assert_eq!(apps.len(), 1);
}

#[test]
fn up_to_date_and_downgrade_offers_are_not_updates() {
    let e = env();
    e.mock.publish(spec("v0.1.0"));
    assert_eq!(e.up.check(false, 10).unwrap(), Checked::UpToDate { latest: Some("0.1.0".into()) });
    // A server that offers an older version (rollback attack or mistake) is not followed.
    let e = env_with("0.3.0", |_| {});
    e.mock.publish(spec("v0.2.0"));
    assert_eq!(e.up.check(false, 10).unwrap(), Checked::UpToDate { latest: Some("0.2.0".into()) });
    // And a release that is not newer cannot be forced through download().
    let older = Updater::new(e.up.cfg.as_ref().clone(), Dirs::under(e.root.path()), "0.1.0", e.up.channel.clone()).unwrap();
    let o = available(older.check(false, 10).unwrap());
    assert_eq!(e.up.download(&o, &no_cancel(), &mut |_| {}).unwrap_err().kind, ErrorKind::Downgrade);
}

#[test]
fn a_repository_without_releases_is_just_up_to_date() {
    let e = env();
    assert_eq!(e.up.check(false, 10).unwrap(), Checked::UpToDate { latest: None });
}

#[test]
fn prereleases_and_drafts_only_when_asked() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let mut pre = spec("v0.3.0-rc.1");
    pre.prerelease = true;
    e.mock.publish(pre);
    let mut draft = spec("v0.4.0");
    draft.draft = true;
    e.mock.publish(draft);
    assert_eq!(available(e.up.check(false, 10).unwrap()).release.version, "0.2.0");
    assert_eq!(available(e.up.check(true, 20).unwrap()).release.version, "0.3.0-rc.1");
    // Back to stable: a different request kind does not reuse the other's ETag.
    assert_eq!(available(e.up.check(false, 30).unwrap()).release.version, "0.2.0");
}

#[test]
fn etag_makes_unchanged_checks_conditional() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let first = available(e.up.check(false, 100).unwrap());
    let second = available(e.up.check(false, 100 + 86_400).unwrap());
    assert_eq!(first.release, second.release, "a 304 answers from the cached release");
    assert_eq!(e.mock.hits_matching("releases/latest conditional"), 1);
    let st = e.up.state();
    assert_eq!(st.last_checked, 100 + 86_400);
    assert!(st.etag.is_some());
    // A new release changes the ETag: the next check sees it.
    e.mock.publish(spec("v0.2.1"));
    assert_eq!(available(e.up.check(false, 100 + 2 * 86_400).unwrap()).release.version, "0.2.1");
}

#[test]
fn rate_limit_is_honoured_without_more_requests() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    e.mock.rate_limit_api(5_000);
    let err = e.up.check(false, 1_000).unwrap_err();
    assert_eq!(err.kind, ErrorKind::RateLimited);
    assert_eq!(err.retry_at, Some(5_000));
    assert_eq!(e.up.state().backoff_until, 5_000);
    let hits = e.mock.hits().len();
    let again = e.up.check(false, 2_000).unwrap_err();
    assert_eq!(again.kind, ErrorKind::RateLimited);
    assert_eq!(e.mock.hits().len(), hits, "no request while backing off");
    assert!(!e.up.state().auto_check_due(true, 2_000));
}

#[test]
fn bad_signatures_never_reach_the_download() {
    for (signing, kind) in [(Signing::WrongKey, ErrorKind::Signature), (Signing::Tampered, ErrorKind::Signature)] {
        let e = env();
        let mut s = spec("v0.2.0");
        s.signing = signing;
        e.mock.publish(s);
        let offer = available(e.up.check(false, 10).unwrap());
        let err = download(&e, &offer).unwrap_err();
        assert_eq!(err.kind, kind, "{signing:?}");
        assert_eq!(e.mock.hits_matching(".AppImage"), 0, "{signing:?}: the program is never fetched");
        assert_eq!(std::fs::read(&e.img).unwrap(), elf("old", 100));
    }
}

#[test]
fn a_release_without_signature_is_not_offered_for_self_update() {
    let e = env();
    let mut s = spec("v0.2.0");
    s.signing = Signing::Missing;
    e.mock.publish(s);
    let err = e.up.check(false, 10).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Checksum);
    assert!(err.message.contains("signature"));
}

#[test]
fn wrong_checksum_is_discarded() {
    let e = env();
    let mut s = spec("v0.2.0");
    s.bad_hash = true;
    e.mock.publish(s);
    let offer = available(e.up.check(false, 10).unwrap());
    let err = download(&e, &offer).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Checksum);
    let dir = e.up.dirs.cache.join("0.2.0");
    assert!(std::fs::read_dir(&dir).unwrap().next().is_none(), "no partial or final file is kept");
}

#[test]
fn truncated_or_resized_downloads_are_refused() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let path = e.mock.asset_path("v0.2.0", &appimage_name("0.2.0", arch()));
    // The server now sends fewer bytes than the release metadata announced.
    e.mock.raw_body(&path, elf("short", 1000));
    assert_eq!(download(&e, &offer).unwrap_err().kind, ErrorKind::Size);
    // ... or more.
    e.mock.raw_body(&path, elf("long", 900_000));
    assert_eq!(download(&e, &offer).unwrap_err().kind, ErrorKind::Size);
}

#[test]
fn dropped_connection_fails_cleanly_and_resumes() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let name = appimage_name("0.2.0", arch());
    e.mock.drop_download("v0.2.0", &name, 100_000, 1);
    let err = download(&e, &offer).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Network, "{err}");
    assert!(err.retryable());
    let part = e.up.dirs.cache.join("0.2.0").join(format!("{name}.part"));
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(kept > 0 && kept < 300_000, "partial file kept for resuming: {kept}");
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old", 100), "the installed version is untouched");
    // Retry continues where it stopped and ends verified.
    let v = download(&e, &offer).unwrap();
    assert!(e.mock.hits().iter().any(|h| h.contains(".AppImage range=bytes=")), "{:?}", e.mock.hits());
    assert!(!part.exists());
    assert_eq!(std::fs::read(&v.path).unwrap(), elf("v0.2.0", 300_000));
}

#[test]
fn a_damaged_partial_file_can_never_be_installed() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let name = appimage_name("0.2.0", arch());
    let dir = e.up.dirs.cache.join("0.2.0");
    std::fs::create_dir_all(&dir).unwrap();
    // A leftover .part with the right prefix length but wrong bytes: resume, then fail the hash.
    std::fs::write(dir.join(format!("{name}.part")), vec![0xAAu8; 50_000]).unwrap();
    assert_eq!(download(&e, &offer).unwrap_err().kind, ErrorKind::Checksum);
    assert!(!dir.join(format!("{name}.part")).exists());
    // Retrying from scratch works.
    assert!(download(&e, &offer).is_ok());
    // A .part larger than the file is discarded.
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let dir = e.up.dirs.cache.join("0.2.0");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{name}.part")), vec![1u8; 400_000]).unwrap();
    assert!(download(&e, &offer).is_ok());
}

#[test]
fn cancel_stops_the_download_and_keeps_the_partial_file() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let name = appimage_name("0.2.0", arch());
    e.mock.slow_download("v0.2.0", &name, 100_000);
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let c2 = cancel.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        c2.store(true, Ordering::Relaxed);
    });
    let started = std::time::Instant::now();
    let err = e.up.download(&offer, &cancel, &mut |_| {}).unwrap_err();
    t.join().unwrap();
    assert!(err.is_cancelled(), "{err}");
    assert!(started.elapsed() < std::time::Duration::from_secs(2));
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old", 100));
}

#[test]
fn redirects_stay_on_allowed_hosts() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let name = appimage_name("0.2.0", arch());
    let path = e.mock.asset_path("v0.2.0", &name);
    let real = e.mock.asset_path("v0.2.0", "real-copy");
    // Move the body to another path on the same host and redirect to it: allowed.
    let body = elf("v0.2.0", 300_000);
    e.mock.raw_body(&real, body);
    e.mock.redirect(&path, &real);
    assert!(download(&e, &offer).is_ok());
    // Redirects to other hosts, other schemes or other ports of other hosts are refused, and
    // the target is never contacted.
    for bad in ["http://127.0.0.2:1/x", "https://evil.example/x", "ftp://127.0.0.1/x", "http://localhost:1/x", "//evil.example/x"] {
        let _ = std::fs::remove_dir_all(&e.up.dirs.cache);
        e.mock.redirect(&path, bad);
        let err = download(&e, &offer).unwrap_err();
        assert_eq!(err.kind, ErrorKind::Policy, "{bad}: {err}");
    }
    // A redirect loop ends.
    let _ = std::fs::remove_dir_all(&e.up.dirs.cache);
    e.mock.redirect(&path, &path);
    assert_eq!(download(&e, &offer).unwrap_err().kind, ErrorKind::Server);
}

#[test]
fn oversized_assets_are_refused_before_any_download() {
    let e = env_with("0.1.0", |c| c.max_asset_bytes = 1000);
    e.mock.publish(spec("v0.2.0"));
    let err = e.up.check(false, 10).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Size);
    assert_eq!(e.mock.hits_matching(".AppImage"), 0);
}

#[test]
fn package_installs_get_instructions_and_nothing_is_downloaded() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let up = Updater::new(e.up.cfg.as_ref().clone(), Dirs::under(e.root.path()), "0.1.0", Channel::Manual { kind: crate::channel::ManualKind::Package(crate::channel::Manager::Apt), exe: "/usr/bin/macsuite-finder".into() }).unwrap();
    let offer = available(up.check(false, 10).unwrap());
    let Action::Manual(i) = &offer.action else { panic!() };
    assert!(i.command.as_deref().unwrap().starts_with("sudo apt install ./"), "{i:?}");
    assert!(i.page.contains(&format!("{REPO}/releases/tag/v0.2.0")));
    assert_eq!(up.download(&offer, &no_cancel(), &mut |_| {}).unwrap_err().kind, ErrorKind::Unsupported);
    assert_eq!(up.install(&offer, &Verified { path: "/x".into(), name: "x".into(), size: 1, digest: [0; 32] }, &NoHooks, &mut |_| {}, &no_cancel()).unwrap_err().kind, ErrorKind::Unsupported);
    assert_eq!(e.mock.hits_matching(".AppImage"), 0);
    // Even a release without signatures can be announced to such an install.
    let mut s = spec("v0.2.1");
    s.signing = Signing::Missing;
    e.mock.publish(s);
    assert_eq!(available(up.check(false, 20).unwrap()).release.version, "0.2.1");
}

#[test]
fn unreachable_server_is_a_retryable_network_error() {
    let e = env();
    let mut cfg = e.up.cfg.as_ref().clone();
    // A port nothing listens on.
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    drop(l);
    cfg.api_base = format!("http://127.0.0.1:{port}");
    let up = Updater::new(cfg, Dirs::under(e.root.path()), "0.1.0", e.up.channel.clone()).unwrap();
    let err = up.check(false, 10).unwrap_err();
    assert_eq!(err.kind, ErrorKind::Network);
    assert!(err.retryable());
    assert_eq!(up.state().last_attempt, 10);
    assert_eq!(up.state().last_checked, 0, "a failed check is not a completed check");
}

#[test]
fn production_configuration_refuses_plain_http_servers() {
    // The mock listens on plain HTTP on loopback; the real configuration must not talk to it.
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let mut cfg = Config::production();
    cfg.api_base = e.mock.base();
    let up = Updater::new(cfg, Dirs::under(e.root.path()), "0.1.0", e.up.channel.clone()).unwrap();
    assert_eq!(up.check(false, 10).unwrap_err().kind, ErrorKind::Policy);
    assert_eq!(e.mock.hits().len(), 0, "not even a connection attempt");
}

#[test]
fn recover_through_the_updater_facade() {
    let e = env();
    e.mock.publish(spec("v0.2.0"));
    let offer = available(e.up.check(false, 10).unwrap());
    let v = download(&e, &offer).unwrap();
    struct Crash;
    impl Hooks for Crash {
        fn at(&self, p: &str) -> crate::install::Hook {
            if p == "before_commit" { crate::install::Hook::Crash } else { crate::install::Hook::Continue }
        }
    }
    e.up.install(&offer, &v, &Crash, &mut |_| {}, &no_cancel()).unwrap_err();
    assert!(matches!(e.up.recover(), Some(Recovered::RolledBack { .. })));
    assert_eq!(std::fs::read(&e.img).unwrap(), elf("old", 100));
    assert!(e.up.recover().is_none());
}
