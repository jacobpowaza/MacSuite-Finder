//! Conversions between local paths and `file://` URIs, and decoding of the null-terminated
//! byte strings the portal uses for paths.
//!
//! Paths on Linux are arbitrary byte strings (anything but NUL), so neither direction goes
//! through UTF-8: every byte outside the RFC 3986 "unreserved" set and the path-safe
//! sub-delimiters is percent-encoded, the same set GLib's `g_filename_to_uri` leaves alone.

use std::ffi::OsStr;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, percent_encode};

/// Bytes that must be escaped in the path of a `file://` URI.
///
/// Everything that is not ALPHA / DIGIT / `-._~` (unreserved) or one of `!$&'()*+,;=:@/` is
/// escaped; that covers space, `#`, `%`, `?`, `"`, `<`, `>`, `[`, `]`, `\`, `^`, `` ` ``, `{`,
/// `|`, `}`, all control characters and every non-ASCII byte.
const PATH_ESCAPE: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'[')
    .add(b'\\')
    .add(b']')
    .add(b'^')
    .add(b'`')
    .add(b'{')
    .add(b'|')
    .add(b'}')
    .add(0x7f);

/// Why a path or URI could not be converted.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum UriError {
    /// Only absolute paths can become `file://` URIs.
    #[error("path is not absolute: {0:?}")]
    NotAbsolute(PathBuf),
    /// The path contains a `..` component; the backend refuses to return such paths because
    /// what they refer to depends on symlinks the user never saw.
    #[error("path contains '..': {0:?}")]
    ParentComponent(PathBuf),
    /// The URI does not use the `file` scheme.
    #[error("not a file:// URI: {0}")]
    NotFileUri(String),
    /// The URI names a remote host.
    #[error("file URI with a non-local host: {0}")]
    RemoteHost(String),
    /// The decoded path contains a NUL byte or is otherwise malformed.
    #[error("malformed file URI: {0}")]
    Malformed(String),
}

/// Lexically normalizes an absolute path: removes `.` components and duplicate slashes.
///
/// Fails for relative paths and for paths containing `..`.
pub fn normalize_absolute(path: &Path) -> Result<PathBuf, UriError> {
    if !path.is_absolute() {
        return Err(UriError::NotAbsolute(path.to_path_buf()));
    }
    let mut out = PathBuf::from("/");
    for comp in path.components() {
        match comp {
            Component::RootDir | Component::CurDir => {}
            Component::Normal(part) => out.push(part),
            Component::ParentDir => return Err(UriError::ParentComponent(path.to_path_buf())),
            Component::Prefix(_) => return Err(UriError::NotAbsolute(path.to_path_buf())),
        }
    }
    Ok(out)
}

/// Converts an absolute local path into a `file://` URI with an empty host.
///
/// ```
/// use std::path::Path;
/// let uri = portal::path_to_file_uri(Path::new("/tmp/a b#1.txt")).unwrap();
/// assert_eq!(uri, "file:///tmp/a%20b%231.txt");
/// ```
pub fn path_to_file_uri(path: &Path) -> Result<String, UriError> {
    let path = normalize_absolute(path)?;
    let encoded = percent_encode(path.as_os_str().as_bytes(), PATH_ESCAPE);
    Ok(format!("file://{encoded}"))
}

/// Converts a `file://` URI back into a local path.
///
/// Accepts an empty host or `localhost`; any other host is rejected. Query strings and
/// fragments are not allowed (a literal `?` or `#` in a file name must be percent-encoded).
pub fn file_uri_to_path(uri: &str) -> Result<PathBuf, UriError> {
    let rest = uri
        .strip_prefix("file://")
        .or_else(|| {
            // Scheme names are case-insensitive.
            uri.get(..7)
                .filter(|s| s.eq_ignore_ascii_case("file://"))
                .and_then(|_| uri.get(7..))
        })
        .ok_or_else(|| UriError::NotFileUri(uri.to_owned()))?;
    let (host, path) = match rest.find('/') {
        Some(idx) => rest.split_at(idx),
        None => return Err(UriError::Malformed(uri.to_owned())),
    };
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return Err(UriError::RemoteHost(uri.to_owned()));
    }
    if path.contains(['?', '#']) {
        return Err(UriError::Malformed(uri.to_owned()));
    }
    let bytes: Vec<u8> = percent_decode_str(path).collect();
    if bytes.contains(&0) {
        return Err(UriError::Malformed(uri.to_owned()));
    }
    Ok(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}

/// Decodes a portal byte-string path (`ay`), such as `current_folder` or `current_file`.
///
/// The portal sends these NUL-terminated (`g_variant_new_bytestring`); everything from the
/// first NUL on is dropped. The remaining bytes are used verbatim, so file names that are not
/// valid UTF-8 survive unchanged. Returns `None` for an empty string.
pub fn decode_byte_path(bytes: &[u8]) -> Option<PathBuf> {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    let bytes = &bytes[..end];
    if bytes.is_empty() {
        None
    } else {
        Some(PathBuf::from(OsStr::from_bytes(bytes)))
    }
}

/// Encodes a path as a NUL-terminated byte string, the inverse of [`decode_byte_path`].
pub fn encode_byte_path(path: &Path) -> Vec<u8> {
    let mut bytes = path.as_os_str().as_bytes().to_vec();
    bytes.push(0);
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(bytes: &[u8]) -> PathBuf {
        PathBuf::from(OsStr::from_bytes(bytes))
    }

    #[test]
    fn encodes_odd_names() {
        let cases: &[(&[u8], &str)] = &[
            (b"/home/u/My File.txt", "file:///home/u/My%20File.txt"),
            (b"/tmp/#hash", "file:///tmp/%23hash"),
            (b"/tmp/100%", "file:///tmp/100%25"),
            (b"/tmp/q?.txt", "file:///tmp/q%3F.txt"),
            (b"/tmp/a&b=c;d", "file:///tmp/a&b=c;d"),
            (b"/tmp/\xff\xfe.bin", "file:///tmp/%FF%FE.bin"),
            (
                "/tmp/zażółć".as_bytes(),
                "file:///tmp/za%C5%BC%C3%B3%C5%82%C4%87",
            ),
            (b"/tmp/tab\there", "file:///tmp/tab%09here"),
            (b"/", "file:///"),
        ];
        for (path, uri) in cases {
            let got = path_to_file_uri(&p(path)).expect("encode");
            assert_eq!(&got, uri);
            assert_eq!(file_uri_to_path(&got).expect("decode"), p(path));
        }
    }

    #[test]
    fn normalizes_and_rejects() {
        assert_eq!(
            path_to_file_uri(Path::new("/tmp//./x")).expect("encode"),
            "file:///tmp/x"
        );
        assert!(matches!(
            path_to_file_uri(Path::new("relative/x")),
            Err(UriError::NotAbsolute(_))
        ));
        assert!(matches!(
            path_to_file_uri(Path::new("/tmp/../etc/passwd")),
            Err(UriError::ParentComponent(_))
        ));
    }

    #[test]
    fn parses_uris() {
        assert_eq!(
            file_uri_to_path("file://localhost/a%20b").expect("decode"),
            PathBuf::from("/a b")
        );
        assert_eq!(
            file_uri_to_path("FILE:///x").expect("decode"),
            PathBuf::from("/x")
        );
        assert!(matches!(
            file_uri_to_path("file://example.com/x"),
            Err(UriError::RemoteHost(_))
        ));
        assert!(matches!(
            file_uri_to_path("https://x/y"),
            Err(UriError::NotFileUri(_))
        ));
        assert!(file_uri_to_path("file:///a%00b").is_err());
        assert!(file_uri_to_path("file:///a#frag").is_err());
        assert!(file_uri_to_path("file://").is_err());
    }

    #[test]
    fn byte_paths() {
        assert_eq!(
            decode_byte_path(b"/home/u\0"),
            Some(PathBuf::from("/home/u"))
        );
        assert_eq!(decode_byte_path(b"/home/u"), Some(PathBuf::from("/home/u")));
        assert_eq!(decode_byte_path(b"/a\0garbage"), Some(PathBuf::from("/a")));
        assert_eq!(decode_byte_path(b"\0"), None);
        assert_eq!(decode_byte_path(b""), None);
        let raw = b"/tmp/\xc3\x28invalid\0";
        let decoded = decode_byte_path(raw).expect("non-empty");
        assert_eq!(decoded.as_os_str().as_bytes(), &raw[..raw.len() - 1]);
        assert_eq!(encode_byte_path(&decoded), raw.to_vec());
    }
}
