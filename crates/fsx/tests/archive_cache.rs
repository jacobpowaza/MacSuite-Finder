//! The archive cache for Quick Look / Open. One test, because it points `XDG_CACHE_HOME` at a
//! temporary folder for the whole process.

use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use fsx::ErrorCode;
use fsx::archive::{archive_cache_dir, clear_archive_cache, extract_to_cache, extract_to_cache_with};

#[test]
fn extract_to_cache_and_clear() {
    let t = tempfile::tempdir().expect("tmp");
    let cache = t.path().join("cache");
    // SAFETY: this test binary has a single test, so no other thread reads the environment.
    unsafe { std::env::set_var("XDG_CACHE_HOME", &cache) };
    assert_eq!(archive_cache_dir(), cache.join("macsuite-finder/archive"));
    let a = t.path().join("a.zip");
    {
        let mut z = zip::ZipWriter::new(std::fs::File::create(&a).expect("create"));
        let o = zip::write::SimpleFileOptions::default().unix_permissions(0o644);
        z.start_file("docs/readme.txt", o).expect("start");
        z.write_all(b"hello").expect("w");
        z.start_file("docs/other.txt", o).expect("start");
        z.write_all(b"other").expect("w");
        z.start_file("secret.txt", o.with_aes_encryption(zip::AesMode::Aes256, "pw")).expect("start");
        z.write_all(b"s").expect("w");
        z.finish().expect("finish");
    }
    let p = extract_to_cache(&a, Path::new("docs/readme.txt")).expect("cached");
    assert!(p.starts_with(archive_cache_dir()));
    assert!(p.ends_with("readme.txt"));
    assert_eq!(std::fs::read_to_string(&p).expect("read"), "hello");
    assert_eq!(std::fs::metadata(&p).expect("meta").permissions().mode() & 0o222, 0, "read-only");
    // Only the requested item is there; a second call reuses it.
    assert!(!p.with_file_name("other.txt").exists());
    assert_eq!(extract_to_cache(&a, Path::new("docs/readme.txt")).expect("again"), p);
    // Folders work too.
    let d = extract_to_cache(&a, Path::new("docs")).expect("folder");
    assert!(d.join("other.txt").exists());
    // Encrypted items need the password.
    assert_eq!(extract_to_cache(&a, Path::new("secret.txt")).expect_err("pw").code, ErrorCode::PasswordRequired);
    assert_eq!(extract_to_cache_with(&a, Path::new("secret.txt"), Some("bad"), None).expect_err("pw").code, ErrorCode::WrongPassword);
    let s = extract_to_cache_with(&a, Path::new("secret.txt"), Some("pw"), None).expect("secret");
    assert_eq!(std::fs::read_to_string(s).expect("read"), "s");
    assert_eq!(extract_to_cache(&a, Path::new("missing.txt")).expect_err("missing").code, ErrorCode::NotFound);
    let cancel = Arc::new(AtomicBool::new(true));
    assert_eq!(extract_to_cache_with(&a, Path::new("docs/other.txt"), None, Some(cancel)).expect_err("cancel").code, ErrorCode::Cancelled);
    let first = fsx::archive::PreviewCache::new().unwrap();
    let second = fsx::archive::PreviewCache::new().unwrap();
    let a1 = first.extract(&a, Path::new("docs/readme.txt"), None, None).unwrap();
    let a2 = second.extract(&a, Path::new("docs/readme.txt"), None, None).unwrap();
    assert_ne!(a1, a2);
    drop(first);
    assert!(!a1.exists());
    assert!(a2.exists() && p.exists());
    drop(second);
    assert!(!a2.exists());
    // A changed archive gets a new cache folder.
    std::fs::OpenOptions::new().append(true).open(&a).expect("open").write_all(b"").expect("w");
    let f = std::fs::File::options().write(true).open(&a).expect("open");
    f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000)).expect("mtime");
    let p2 = extract_to_cache(&a, Path::new("docs/readme.txt")).expect("cached");
    assert_ne!(p, p2);
    // No temporary folders remain; clearing removes everything (read-only files included).
    for e in std::fs::read_dir(archive_cache_dir()).expect("dir").flatten() {
        for c in std::fs::read_dir(e.path()).expect("dir").flatten() {
            assert!(!fsx::names::is_partial_name(&c.file_name()), "{:?}", c.path());
        }
    }
    clear_archive_cache().expect("clear");
    assert!(!archive_cache_dir().exists());
    clear_archive_cache().expect("clear twice");
}
