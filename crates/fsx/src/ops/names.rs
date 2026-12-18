//! Finder naming rules: name validation, "Keep Both" names, duplicate names, default folder
//! and alias names, and archive-derived names.
//!
//! Finder conventions implemented here:
//!
//! * **Keep Both** (paste/drop conflict): `report.pdf` → `report 2.pdf` → `report 3.pdf`. A name
//!   that already ends in ` N` continues counting (`report 2.pdf` → `report 3.pdf`).
//! * **Duplicate** (⌘D, or pasting into the same folder): `report.pdf` → `report copy.pdf` →
//!   `report copy 2.pdf`. Duplicating `report copy.pdf` gives `report copy 2.pdf`.
//! * **New Folder**: `untitled folder`, `untitled folder 2`, …
//! * **Make Alias**: `report.pdf alias`, `report.pdf alias 2`, …
//!
//! The extension is kept at the end for files (`.tar.gz`-style double extensions are kept as a
//! unit). Folders never have their name split.
//!
//! All functions work on raw bytes, so non-UTF-8 names are handled.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::error::FsError;

/// Maximum length of one file name component in bytes (Linux `NAME_MAX`).
pub const NAME_MAX: usize = 255;

/// Default name of a new folder.
pub const UNTITLED_FOLDER: &str = "untitled folder";

/// Default name of the folder made by "New Folder with Selection".
pub const NEW_FOLDER_WITH_ITEMS: &str = "New Folder With Items";

/// Default archive name when compressing more than one item.
pub const ARCHIVE_NAME: &str = "Archive";

/// Double extensions that are kept together when generating names.
const DOUBLE_EXTS: &[&str] = &[".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tar.lz", ".tar.lzma", ".tar.Z"];

/// Check that `name` can be used as a file name.
///
/// Rejects empty names, `.` and `..`, names containing `/` or NUL and names longer than
/// [`NAME_MAX`] bytes. Names starting with a dot are allowed (the UI should ask for confirmation
/// separately, see [`is_hidden_name`]). The returned error carries Finder's wording.
pub fn validate_name(name: &str) -> Result<(), FsError> {
    let p = Path::new(name);
    if name.trim().is_empty() {
        return Err(FsError::new(ErrorKind::InvalidInput, p, "Please enter a name."));
    }
    if name == "." || name == ".." {
        return Err(FsError::new(ErrorKind::InvalidFilename, p, format!("The name “{name}” can’t be used. Try using a different name.")));
    }
    if name.contains('/') || name.contains('\0') {
        return Err(FsError::new(
            ErrorKind::InvalidFilename,
            p,
            format!("The name “{name}” can’t be used. Try using a name with no punctuation marks such as “/”."),
        ));
    }
    if name.len() > NAME_MAX {
        return Err(FsError::new(ErrorKind::InvalidFilename, p, format!("The name “{name}” can’t be used. Try using a name with fewer characters.")));
    }
    Ok(())
}

/// True if the name starts with a dot (the item will be hidden). Finder asks the user before
/// using such a name.
pub fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.')
}

/// Split a name into `(stem, extension_including_dot)`. Folders are never split.
pub fn split_name(name: &[u8], is_dir: bool) -> (&[u8], &[u8]) {
    if is_dir {
        return (name, b"");
    }
    for d in DOUBLE_EXTS {
        let d = d.as_bytes();
        if name.len() > d.len() && name.ends_with(d) {
            let i = name.len() - d.len();
            return (&name[..i], &name[i..]);
        }
    }
    match name.iter().rposition(|&b| b == b'.') {
        Some(i) if i > 0 && i + 1 < name.len() => {
            let ext = &name[i..];
            // Something like "Report v1.2 final" has no real extension.
            if ext.len() <= 16 && !ext.contains(&b' ') {
                (&name[..i], ext)
            } else {
                (name, b"")
            }
        }
        _ => (name, b""),
    }
}

/// If `stem` ends with ` <number>` (number ≥ 1), return `(base, number)`.
fn trailing_number(stem: &[u8]) -> Option<(&[u8], u64)> {
    let sp = stem.iter().rposition(|&b| b == b' ')?;
    let digits = &stem[sp + 1..];
    if digits.is_empty() || digits.len() > 9 || !digits.iter().all(u8::is_ascii_digit) || digits[0] == b'0' {
        return None;
    }
    let n: u64 = std::str::from_utf8(digits).ok()?.parse().ok()?;
    if sp == 0 {
        return None;
    }
    Some((&stem[..sp], n))
}

/// Assemble `base + middle + ext`, truncating `base` so the result fits in [`NAME_MAX`] bytes
/// (without splitting a UTF-8 sequence).
fn assemble(base: &[u8], middle: &[u8], ext: &[u8]) -> OsString {
    let room = NAME_MAX.saturating_sub(middle.len() + ext.len());
    let mut b = base;
    if b.len() > room {
        let mut cut = room;
        while cut > 0 && (b[cut] & 0xC0) == 0x80 {
            cut -= 1;
        }
        b = &b[..cut];
    }
    let mut v = Vec::with_capacity(b.len() + middle.len() + ext.len());
    v.extend_from_slice(b);
    v.extend_from_slice(middle);
    v.extend_from_slice(ext);
    OsString::from_vec(v)
}

fn exists(dir: &Path, name: &OsStr) -> bool {
    std::fs::symlink_metadata(dir.join(name)).is_ok()
}

/// Generic "first free name" search: `first` is tried as-is (if given), then `make(n)` for
/// n = start, start+1, ….
fn first_free(dir: &Path, first: Option<OsString>, start: u64, make: impl Fn(u64) -> OsString) -> OsString {
    if let Some(f) = first
        && !exists(dir, &f)
    {
        return f;
    }
    let mut n = start;
    loop {
        let cand = make(n);
        if !exists(dir, &cand) || n >= start + 1_000_000 {
            return cand;
        }
        n += 1;
    }
}

/// The name Finder's **Keep Both** gives an item named `name` placed into `dir` when that name is
/// taken: `name 2.ext`, `name 3.ext`, … (continuing from an existing trailing number).
/// Returns `name` unchanged if it is free.
pub fn keep_both_name(dir: &Path, name: &OsStr, is_dir: bool) -> OsString {
    if !exists(dir, name) {
        return name.to_os_string();
    }
    let (stem, ext) = split_name(name.as_bytes(), is_dir);
    let (base, start) = match trailing_number(stem) {
        Some((b, n)) => (b, n.max(1) + 1),
        None => (stem, 2),
    };
    first_free(dir, None, start, |n| assemble(base, format!(" {n}").as_bytes(), ext))
}

/// The name Finder's **Duplicate** gives a copy of `name` inside `dir`: `name copy.ext`, then
/// `name copy 2.ext`, `name copy 3.ext`, ….
pub fn duplicate_name(dir: &Path, name: &OsStr, is_dir: bool) -> OsString {
    let (stem, ext) = split_name(name.as_bytes(), is_dir);
    let (base, start) = if let Some((b, n)) = trailing_number(stem)
        && b.ends_with(b" copy")
    {
        (&b[..b.len() - 5], n + 1)
    } else if stem.ends_with(b" copy") && stem.len() > 5 {
        (&stem[..stem.len() - 5], 2)
    } else {
        (stem, 0)
    };
    let first = if start == 0 { Some(assemble(base, b" copy", ext)) } else { None };
    first_free(dir, first, start.max(2), |n| assemble(base, format!(" copy {n}").as_bytes(), ext))
}

/// A free "untitled folder" style name for a new folder in `dir`.
pub fn untitled_folder_name(dir: &Path) -> OsString {
    numbered_name(dir, UNTITLED_FOLDER)
}

/// `base`, or `base 2`, `base 3`, … — the first that is free in `dir` (no extension handling).
pub fn numbered_name(dir: &Path, base: &str) -> OsString {
    first_free(dir, Some(OsString::from(base)), 2, |n| OsString::from(format!("{base} {n}")))
}

/// Finder's alias name for `name`: `name alias`, `name alias 2`, ….
pub fn alias_name(dir: &Path, name: &OsStr) -> OsString {
    let b = name.as_bytes();
    first_free(dir, Some(assemble(b, b" alias", b"")), 2, |n| assemble(b, format!(" alias {n}").as_bytes(), b""))
}

/// Known archive extensions, longest first.
const ARCHIVE_EXTS: &[&str] =
    &[".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst", ".tgz", ".tbz2", ".tbz", ".txz", ".tzst", ".tar", ".zip", ".7z"];

/// Name of `archive` without its archive extension (`foo.tar.gz` → `foo`). Used for the folder
/// Archive Utility creates when an archive holds more than one top-level item.
pub fn archive_stem(archive: &OsStr) -> OsString {
    let b = archive.as_bytes();
    let lower = b.to_ascii_lowercase();
    for e in ARCHIVE_EXTS {
        if lower.len() > e.len() && lower.ends_with(e.as_bytes()) {
            return OsString::from_vec(b[..b.len() - e.len()].to_vec());
        }
    }
    archive.to_os_string()
}

/// The archive name Finder's Compress uses: `<item name>.zip` for one item, `Archive.zip` for
/// several, made unique in `dir` with Keep Both numbering.
pub fn compress_name(dir: &Path, sources: &[PathBuf]) -> OsString {
    let base: OsString = match sources {
        [one] => one.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| OsString::from(ARCHIVE_NAME)),
        _ => OsString::from(ARCHIVE_NAME),
    };
    let mut v = base.into_vec();
    v.extend_from_slice(b".zip");
    let name = assemble(&v[..v.len() - 4], b"", b".zip");
    keep_both_name(dir, &name, false)
}

/// The prefix used for in-progress copies; such names are never shown as results and are
/// removed when an operation fails or is cancelled.
pub const PARTIAL_MARKER: &str = ".macsuite-partial-";

/// True if `name` is a temporary name produced by this engine.
pub fn is_partial_name(name: &OsStr) -> bool {
    let b = name.as_bytes();
    b.starts_with(b".") && b.windows(PARTIAL_MARKER.len()).any(|w| w == PARTIAL_MARKER.as_bytes())
}

/// A fresh, unused temporary sibling name for writing `name` into `dir`:
/// `.<name>.macsuite-partial-<pid>-<n>`.
pub(crate) fn partial_name(dir: &Path, name: &OsStr) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let pid = std::process::id();
    // Keep the temporary name within NAME_MAX.
    let b = name.as_bytes();
    let keep = b.len().min(NAME_MAX - 60);
    let mut cut = keep;
    while cut > 0 && cut < b.len() && (b[cut] & 0xC0) == 0x80 {
        cut -= 1;
    }
    loop {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut v = b".".to_vec();
        v.extend_from_slice(&b[..cut]);
        v.extend_from_slice(format!("{PARTIAL_MARKER}{pid}-{n}").as_bytes());
        let p = dir.join(OsString::from_vec(v));
        if std::fs::symlink_metadata(&p).is_err() {
            return p;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(o: OsString) -> String {
        o.into_string().unwrap_or_default()
    }

    #[test]
    fn split() {
        assert_eq!(split_name(b"a.txt", false), (&b"a"[..], &b".txt"[..]));
        assert_eq!(split_name(b"a.tar.gz", false), (&b"a"[..], &b".tar.gz"[..]));
        assert_eq!(split_name(b".bashrc", false), (&b".bashrc"[..], &b""[..]));
        assert_eq!(split_name(b"dir.d", true), (&b"dir.d"[..], &b""[..]));
        assert_eq!(split_name(b"Report v1.2 final", false), (&b"Report v1.2 final"[..], &b""[..]));
        assert_eq!(split_name(b"noext.", false), (&b"noext."[..], &b""[..]));
    }

    #[test]
    fn validation() {
        assert!(validate_name("ok name.txt").is_ok());
        assert!(validate_name(".hidden").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("   ").is_err());
        assert!(validate_name(".").is_err());
        assert!(validate_name("..").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name(&"x".repeat(255)).is_ok());
        assert!(validate_name(&"x".repeat(256)).is_err());
        assert!(is_hidden_name(".x"));
    }

    #[test]
    fn names_in_dir() {
        let t = tempfile::tempdir().expect("tempdir");
        let d = t.path();
        assert_eq!(s(keep_both_name(d, OsStr::new("a.txt"), false)), "a.txt");
        std::fs::write(d.join("a.txt"), b"").expect("write");
        assert_eq!(s(keep_both_name(d, OsStr::new("a.txt"), false)), "a 2.txt");
        std::fs::write(d.join("a 2.txt"), b"").expect("write");
        assert_eq!(s(keep_both_name(d, OsStr::new("a.txt"), false)), "a 3.txt");
        assert_eq!(s(keep_both_name(d, OsStr::new("a 2.txt"), false)), "a 3.txt");

        assert_eq!(s(duplicate_name(d, OsStr::new("a.txt"), false)), "a copy.txt");
        std::fs::write(d.join("a copy.txt"), b"").expect("write");
        assert_eq!(s(duplicate_name(d, OsStr::new("a.txt"), false)), "a copy 2.txt");
        assert_eq!(s(duplicate_name(d, OsStr::new("a copy.txt"), false)), "a copy 2.txt");
        std::fs::write(d.join("a copy 2.txt"), b"").expect("write");
        assert_eq!(s(duplicate_name(d, OsStr::new("a copy 2.txt"), false)), "a copy 3.txt");
        assert_eq!(s(duplicate_name(d, OsStr::new("x.tar.gz"), false)), "x copy.tar.gz");
        assert_eq!(s(duplicate_name(d, OsStr::new("my.folder"), true)), "my.folder copy");

        assert_eq!(s(untitled_folder_name(d)), "untitled folder");
        std::fs::create_dir(d.join("untitled folder")).expect("mkdir");
        assert_eq!(s(untitled_folder_name(d)), "untitled folder 2");

        assert_eq!(s(alias_name(d, OsStr::new("a.txt"))), "a.txt alias");
        assert_eq!(s(compress_name(d, &[d.join("a.txt")])), "a.txt.zip");
        assert_eq!(s(compress_name(d, &[d.join("a"), d.join("b")])), "Archive.zip");
        std::fs::write(d.join("Archive.zip"), b"").expect("write");
        assert_eq!(s(compress_name(d, &[d.join("a"), d.join("b")])), "Archive 2.zip");

        assert_eq!(s(archive_stem(OsStr::new("foo.tar.gz"))), "foo");
        assert_eq!(s(archive_stem(OsStr::new("foo.ZIP"))), "foo");
        assert_eq!(s(archive_stem(OsStr::new("foo"))), "foo");

        let p = partial_name(d, OsStr::new("a.txt"));
        assert!(is_partial_name(p.file_name().expect("name")));
        assert!(!is_partial_name(OsStr::new("a.txt")));
    }

    #[test]
    fn long_names_truncate() {
        let t = tempfile::tempdir().expect("tempdir");
        let long = format!("{}.txt", "é".repeat(125)); // 250 + 4 bytes
        std::fs::write(t.path().join(&long), b"").expect("write");
        let n = keep_both_name(t.path(), OsStr::new(&long), false);
        assert!(n.len() <= NAME_MAX);
        let st = n.into_string().expect("valid utf8 after truncation");
        assert!(st.ends_with(" 2.txt"));
    }
}
