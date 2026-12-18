//! The wire protocol between the app and `macsuite-finder-helper`.
//!
//! * The app writes exactly one [`Request`] as a single line of JSON (terminated by `\n`, at
//!   most [`MAX_REQUEST_BYTES`]) to the helper's standard input, and keeps standard input open.
//!   Writing the line `cancel` afterwards asks the helper to stop at the next safe point.
//! * The helper answers with JSON lines on standard output: one [`Event::Started`], any number
//!   of [`Event::Progress`], and exactly one final [`Event::Done`].
//!
//! Paths travel as JSON strings when they are valid UTF-8 and as `{"bytes":[…]}` otherwise, so
//! every Linux file name can be expressed.

use std::ffi::OsString;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// The protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// The largest request the helper accepts (bytes, including the newline).
pub const MAX_REQUEST_BYTES: usize = 1 << 20;

/// The most paths one request may name.
pub const MAX_PATHS: usize = 16_384;

/// One operation for the helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Must equal [`PROTOCOL_VERSION`].
    pub version: u32,
    pub op: Op,
}

impl Request {
    /// A request in the current protocol version.
    pub fn new(op: Op) -> Request {
        Request {
            version: PROTOCOL_VERSION,
            op,
        }
    }
}

/// The operations the helper can perform. None of them overwrites an existing item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    /// Copy each source into `dest_dir` under its own name. New items take the owner and group
    /// of `dest_dir`; permissions, times and extended attributes are copied where possible.
    Copy {
        #[serde(with = "wire_paths")]
        srcs: Vec<PathBuf>,
        #[serde(with = "wire_path")]
        dest_dir: PathBuf,
    },
    /// Move each source into `dest_dir` under its own name on the same volume.
    Move {
        #[serde(with = "wire_paths")]
        srcs: Vec<PathBuf>,
        #[serde(with = "wire_path")]
        dest_dir: PathBuf,
    },
    /// Rename an item within its folder.
    Rename {
        #[serde(with = "wire_path")]
        path: PathBuf,
        #[serde(with = "wire_name")]
        new_name: OsString,
    },
    /// Delete items permanently (there is no Trash for other users' files).
    Delete {
        #[serde(with = "wire_paths")]
        paths: Vec<PathBuf>,
    },
    /// Create a folder (mode 0755, owned by the owner of `parent`).
    MakeDir {
        #[serde(with = "wire_path")]
        parent: PathBuf,
        #[serde(with = "wire_name")]
        name: OsString,
    },
    /// Change permission bits (`0..=0o1777`). Symbolic links are refused.
    SetMode {
        #[serde(with = "wire_path")]
        path: PathBuf,
        mode: u32,
    },
    /// Change owner and/or group (symbolic links themselves are changed, not their targets).
    SetOwner {
        #[serde(with = "wire_path")]
        path: PathBuf,
        #[serde(default)]
        uid: Option<u32>,
        #[serde(default)]
        gid: Option<u32>,
    },
}

impl Op {
    /// A short name for logs (`copy`, `move`, ...).
    pub fn name(&self) -> &'static str {
        match self {
            Op::Copy { .. } => "copy",
            Op::Move { .. } => "move",
            Op::Rename { .. } => "rename",
            Op::Delete { .. } => "delete",
            Op::MakeDir { .. } => "make_dir",
            Op::SetMode { .. } => "set_mode",
            Op::SetOwner { .. } => "set_owner",
        }
    }
}

/// Progress of a running operation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub items_done: u64,
    pub items_total: u64,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// The item being worked on.
    #[serde(with = "wire_opt_path", default)]
    pub current: Option<PathBuf>,
}

/// Typed failure reasons. Every code has a Finder-voiced message (see [`ErrorInfo`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Malformed JSON, unknown fields or operations, too many paths.
    InvalidRequest,
    /// The request was longer than [`MAX_REQUEST_BYTES`].
    RequestTooLarge,
    /// The request's `version` isn't [`PROTOCOL_VERSION`].
    UnsupportedVersion,
    /// A path is relative, contains `.`/`..`/empty components, a NUL byte or is too long.
    InvalidPath,
    /// A name contains `/`, is `.`/`..`, empty or too long.
    InvalidName,
    /// The path is `/`, a kernel filesystem (`/proc`, `/sys`, `/dev`), `/boot/efi`, or a
    /// top-level system folder that may not be moved, renamed or deleted.
    ProtectedPath,
    /// A component of the path is a symbolic link (refused to prevent link-swap attacks).
    SymlinkInPath,
    NotFound,
    /// The destination name is taken; nothing is ever overwritten.
    AlreadyExists,
    NotADirectory,
    /// A folder can't be copied or moved into itself.
    IntoItself,
    /// Deleting or moving would cross into another mounted volume.
    MountPoint,
    PermissionDenied,
    ReadOnly,
    NoSpace,
    Busy,
    /// The operation doesn't apply to this kind of item (e.g. permissions of a symlink).
    Unsupported,
    /// Any other I/O error.
    Io,
    /// The user dismissed the authentication dialog, or the operation was cancelled.
    Cancelled,
    /// polkit refused the authorization (or no authentication agent is available).
    NotAuthorized,
    /// `pkexec` or the helper isn't installed.
    HelperMissing,
    /// The helper stopped without reporting a result, or spoke an unexpected protocol.
    HelperFailed,
}

/// An error with a complete, user-presentable sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    pub code: ErrorCode,
    /// Complete Finder-style sentence.
    pub message: String,
    /// Technical detail (errno text, parser error, pkexec output).
    #[serde(default)]
    pub detail: Option<String>,
    /// The item concerned, if any.
    #[serde(with = "wire_opt_path", default)]
    pub path: Option<PathBuf>,
}

impl std::fmt::Display for ErrorInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ErrorInfo {}

/// The quoted display name of a path, as in Finder messages (“name”).
pub(crate) fn display_name(p: &Path) -> String {
    match p.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => p.to_string_lossy().into_owned(),
    }
}

impl ErrorInfo {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> ErrorInfo {
        ErrorInfo {
            code,
            message: message.into(),
            detail: None,
            path: None,
        }
    }

    pub fn with_detail(mut self, d: impl Into<String>) -> ErrorInfo {
        let d = d.into();
        if !d.is_empty() {
            self.detail = Some(d);
        }
        self
    }

    pub fn with_path(mut self, p: &Path) -> ErrorInfo {
        self.path = Some(p.to_path_buf());
        self
    }

    /// The standard message for `code` about `path` (used by the helper and the runner).
    pub fn for_path(code: ErrorCode, path: &Path) -> ErrorInfo {
        let n = display_name(path);
        let full = path.to_string_lossy();
        let msg = match code {
            ErrorCode::InvalidRequest => "The operation can’t be completed because the request wasn’t understood.".to_string(),
            ErrorCode::RequestTooLarge => "The operation can’t be completed because it names too many items at once.".to_string(),
            ErrorCode::UnsupportedVersion => "The operation can’t be completed because the helper is a different version than the app.".to_string(),
            ErrorCode::InvalidPath => format!("The operation can’t be completed because the location “{full}” isn’t valid."),
            ErrorCode::InvalidName => format!("The name “{n}” can’t be used."),
            ErrorCode::ProtectedPath => format!("The operation can’t be completed because “{full}” is required by the system."),
            ErrorCode::SymlinkInPath => format!("The operation can’t be completed because the location of “{n}” contains an alias (symbolic link)."),
            ErrorCode::NotFound => format!("The operation can’t be completed because the item “{n}” can’t be found."),
            ErrorCode::AlreadyExists => format!("An item named “{n}” already exists in this location."),
            ErrorCode::NotADirectory => format!("The operation can’t be completed because “{n}” isn’t a folder."),
            ErrorCode::IntoItself => format!("The folder “{n}” can’t be copied or moved into itself."),
            ErrorCode::MountPoint => format!("The operation can’t be completed because “{n}” is or contains another volume."),
            ErrorCode::PermissionDenied => format!("The operation can’t be completed because “{n}” is locked or protected."),
            ErrorCode::ReadOnly => format!("The operation can’t be completed because the volume containing “{n}” is read-only."),
            ErrorCode::NoSpace => "The operation can’t be completed because there isn’t enough free space.".to_string(),
            ErrorCode::Busy => format!("The operation can’t be completed because “{n}” is in use."),
            ErrorCode::Unsupported => format!("The operation can’t be completed because it isn’t supported for “{n}”."),
            ErrorCode::Io => format!("The operation can’t be completed because an unexpected error occurred with “{n}”."),
            ErrorCode::Cancelled => "The operation was cancelled.".to_string(),
            ErrorCode::NotAuthorized => "The operation can’t be completed because you aren’t allowed to make changes to files owned by another user.".to_string(),
            ErrorCode::HelperMissing => "The operation can’t be completed because the Finder helper isn’t installed.".to_string(),
            ErrorCode::HelperFailed => "The operation can’t be completed because the Finder helper stopped unexpectedly.".to_string(),
        };
        let mut e = ErrorInfo::new(code, msg);
        if !path.as_os_str().is_empty() {
            e.path = Some(path.to_path_buf());
        }
        e
    }

    /// The standard message for a code that doesn't concern a particular path.
    pub fn plain(code: ErrorCode) -> ErrorInfo {
        ErrorInfo::for_path(code, Path::new(""))
    }
}

/// What the helper writes, one JSON object per line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The helper is ready to receive one request.
    Started {
        version: u32,
    },
    Progress(Progress),
    /// The final result. `created` lists the items that now exist because of the operation
    /// (copies, moved or renamed items, new folders); on failure it lists those finished
    /// before the error.
    Done {
        #[serde(with = "wire_paths", default)]
        created: Vec<PathBuf>,
        #[serde(default)]
        error: Option<ErrorInfo>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum WireRepr {
    Str(String),
    Bytes { bytes: Vec<u8> },
}

fn to_repr(b: &[u8]) -> WireRepr {
    match std::str::from_utf8(b) {
        Ok(s) => WireRepr::Str(s.to_string()),
        Err(_) => WireRepr::Bytes { bytes: b.to_vec() },
    }
}

fn from_repr(r: WireRepr) -> OsString {
    match r {
        WireRepr::Str(s) => OsString::from(s),
        WireRepr::Bytes { bytes } => OsString::from_vec(bytes),
    }
}

mod wire_path {
    use super::*;
    pub fn serialize<S: Serializer>(p: &Path, s: S) -> Result<S::Ok, S::Error> {
        to_repr(p.as_os_str().as_bytes()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        Ok(PathBuf::from(from_repr(WireRepr::deserialize(d)?)))
    }
}

mod wire_name {
    use super::*;
    pub fn serialize<S: Serializer>(p: &OsString, s: S) -> Result<S::Ok, S::Error> {
        to_repr(p.as_bytes()).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<OsString, D::Error> {
        Ok(from_repr(WireRepr::deserialize(d)?))
    }
}

mod wire_paths {
    use super::*;
    pub fn serialize<S: Serializer>(v: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(v.iter().map(|p| to_repr(p.as_os_str().as_bytes())))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
        Ok(Vec::<WireRepr>::deserialize(d)?
            .into_iter()
            .map(|r| PathBuf::from(from_repr(r)))
            .collect())
    }
}

mod wire_opt_path {
    use super::*;
    pub fn serialize<S: Serializer>(p: &Option<PathBuf>, s: S) -> Result<S::Ok, S::Error> {
        p.as_ref()
            .map(|p| to_repr(p.as_os_str().as_bytes()))
            .serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<PathBuf>, D::Error> {
        Ok(Option::<WireRepr>::deserialize(d)?.map(|r| PathBuf::from(from_repr(r))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_with_non_utf8_names() {
        let bad = PathBuf::from(OsString::from_vec(b"/tmp/caf\xe9".to_vec()));
        let r = Request::new(Op::Copy {
            srcs: vec![bad.clone(), "/etc/hosts".into()],
            dest_dir: "/srv".into(),
        });
        let j = serde_json::to_string(&r).unwrap();
        assert!(j.contains(r#"{"bytes":["#), "{j}");
        assert_eq!(serde_json::from_str::<Request>(&j).unwrap(), r);
        let ev = Event::Done {
            created: vec![bad],
            error: Some(ErrorInfo::for_path(
                ErrorCode::AlreadyExists,
                Path::new("/srv/x"),
            )),
        };
        let j = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&j).unwrap(), ev);
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(
            serde_json::from_str::<Request>(
                r#"{"version":1,"op":{"delete":{"paths":["/a"],"force":true}}}"#
            )
            .is_err()
        );
        assert!(
            serde_json::from_str::<Request>(r#"{"version":1,"op":{"write":{"path":"/a"}}}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<Request>(
                r#"{"version":1,"op":{"delete":{"paths":["/a"]}},"x":1}"#
            )
            .is_err()
        );
        let ok = serde_json::from_str::<Request>(
            r#"{"version":1,"op":{"set_owner":{"path":"/a","gid":5}}}"#,
        )
        .unwrap();
        assert_eq!(
            ok.op,
            Op::SetOwner {
                path: "/a".into(),
                uid: None,
                gid: Some(5)
            }
        );
    }
}
