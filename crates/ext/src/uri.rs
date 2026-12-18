//! `file://` URIs formatted exactly like GLib's `g_file_get_uri` (which Nautilus uses).

use std::os::unix::ffi::OsStrExt;
use std::path::Path;

/// `file://` + the path with every byte outside the unreserved set and `!$&'()*+,;=:@/`
/// percent-encoded (uppercase hex), as `g_filename_to_uri` does.
pub fn file_uri(path: &Path) -> String {
    const KEEP: &[u8] = b"!$&'()*+,;=:@/-._~";
    let mut s = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || KEEP.contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn encodes_like_glib() {
        assert_eq!(file_uri(Path::new("/home/u/a b#c%d?.txt")), "file:///home/u/a%20b%23c%25d%3F.txt");
        assert_eq!(file_uri(Path::new("/x/it's(1)+=@")), "file:///x/it's(1)+=@");
        assert_eq!(file_uri(Path::new(OsStr::from_bytes(b"/x/\xc3\xa9\n\xff"))), "file:///x/%C3%A9%0A%FF");
    }
}
