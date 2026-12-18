//! `file://` URI conversion compatible with GLib (`g_filename_to_uri` / `g_filename_from_uri`).
//!
//! Byte-for-byte compatibility matters: thumbnail cache keys are the MD5 of the URI, and the
//! recently-used list is shared with GTK applications.

use std::ffi::OsStr;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Characters GLib leaves unescaped in the path part of a file URI.
fn path_char_ok(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"-_.!~*'()/:@&=+$,".contains(&b)
}

/// Percent-encode `bytes`, leaving bytes for which `keep` returns true as they are.
pub fn percent_encode(bytes: &[u8], keep: impl Fn(u8) -> bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if keep(b) {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 15) as usize] as char);
        }
    }
    out
}

/// Decode `%XX` escapes. Returns `None` on a malformed escape or an encoded NUL.
pub fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = |c: u8| (c as char).to_digit(16);
            let hi = hex(*b.get(i + 1)?)?;
            let lo = hex(*b.get(i + 2)?)?;
            let v = (hi * 16 + lo) as u8;
            if v == 0 {
                return None;
            }
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `file://` URI for a path. Relative paths are made absolute against the current directory
/// and normalized lexically (symlinks are not resolved), like GIO does.
pub fn path_to_uri(path: &Path) -> String {
    let abs = crate::xdg::absolute_normalized(path);
    format!("file://{}", percent_encode(abs.as_os_str().as_bytes(), path_char_ok))
}

/// Local path of a `file:` URI (`file:///p`, `file://localhost/p` or `file:/p`).
/// Returns `None` for other schemes, remote hosts or malformed escapes.
pub fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = strip_scheme(uri, "file")?;
    let path_part = if let Some(r) = rest.strip_prefix("//") {
        let slash = r.find('/')?;
        let host = &r[..slash];
        if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
            return None;
        }
        &r[slash..]
    } else if rest.starts_with('/') {
        rest
    } else {
        return None;
    };
    // A fragment or query is not part of a file name.
    let path_part = path_part.split(['#', '?']).next().unwrap_or("");
    let bytes = percent_decode(path_part)?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// The URI scheme in lower case (`"file"`, `"smb"`, ...), if `s` looks like a URI.
pub fn scheme(s: &str) -> Option<String> {
    let colon = s.find(':')?;
    let sch = &s[..colon];
    let mut chars = sch.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() || !chars.all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    Some(sch.to_ascii_lowercase())
}

fn strip_scheme<'a>(uri: &'a str, want: &str) -> Option<&'a str> {
    let sch = scheme(uri)?;
    (sch == want).then(|| &uri[want.len() + 1..])
}

/// Display form of a path for messages: the file name, or the whole path for `/`.
pub fn display_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

/// Convert raw bytes (e.g. a NUL-terminated D-Bus `ay` path) to a path, dropping trailing NULs.
pub fn bytes_to_path(b: &[u8]) -> PathBuf {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    PathBuf::from(OsStr::from_bytes(&b[..end]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glib_compatible_encoding() {
        assert_eq!(path_to_uri(Path::new("/home/u/My File.txt")), "file:///home/u/My%20File.txt");
        assert_eq!(path_to_uri(Path::new("/a/b#c?d%e")), "file:///a/b%23c%3Fd%25e");
        assert_eq!(path_to_uri(Path::new("/x/!$&'()*+,;=:@~")), "file:///x/!$&'()*+,%3B=:@~");
        assert_eq!(path_to_uri(Path::new("/tmp/zażółć")), "file:///tmp/za%C5%BC%C3%B3%C5%82%C4%87");
    }

    #[test]
    fn decode() {
        assert_eq!(uri_to_path("file:///home/u/My%20File.txt").unwrap(), PathBuf::from("/home/u/My File.txt"));
        assert_eq!(uri_to_path("file://localhost/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert_eq!(uri_to_path("FILE:/etc/hosts").unwrap(), PathBuf::from("/etc/hosts"));
        assert!(uri_to_path("file://otherhost/etc/hosts").is_none());
        assert!(uri_to_path("smb://server/share").is_none());
        assert!(uri_to_path("file:///bad%2").is_none());
        assert!(uri_to_path("file:///nul%00").is_none());
        let p = PathBuf::from("/tmp/ä b/#x");
        assert_eq!(uri_to_path(&path_to_uri(&p)).unwrap(), p);
    }

    #[test]
    fn schemes() {
        assert_eq!(scheme("SMB://x").as_deref(), Some("smb"));
        assert_eq!(scheme("/abs/path"), None);
        assert_eq!(scheme("dav+sd://x").as_deref(), Some("dav+sd"));
        assert_eq!(bytes_to_path(b"/media/usb\0"), PathBuf::from("/media/usb"));
    }
}
