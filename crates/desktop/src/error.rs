//! The error type shared by every module of this crate.
//!
//! [`Error::message`] is always a complete, user-presentable sentence in the style of Finder
//! (it can be shown in an alert as-is); [`Error::detail`] carries the technical cause for logs or
//! an alert's informative text.

use std::fmt;
use std::path::Path;

/// Broad classification of an [`Error`], for callers that react differently to some failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// A file, application, device or service does not exist.
    NotFound,
    /// The operation is not permitted (filesystem permissions, polkit refused).
    PermissionDenied,
    /// The user dismissed an authentication dialog or the operation was cancelled.
    Cancelled,
    /// A device or file is in use (see [`Error::busy_processes`]).
    Busy,
    /// A passphrase or password was wrong.
    WrongPassphrase,
    /// A server asked for credentials that were not supplied (ask the user and retry).
    AuthRequired,
    /// A program could not be started.
    Launch,
    /// Malformed input (desktop file, XML, ...).
    Parse,
    /// The operation is not available in this environment (no UDisks2, no `gio`, ...).
    Unsupported,
    /// A helper process or call did not finish in time.
    Timeout,
    /// A D-Bus error that does not map to one of the other kinds.
    DBus,
    /// An I/O error that does not map to one of the other kinds.
    Io,
    /// Anything else.
    Other,
}

/// A process that keeps a volume busy, found by scanning `/proc`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BusyProcess {
    pub pid: u32,
    /// Short command name (`/proc/PID/comm`).
    pub name: String,
    /// Full command line, arguments separated by spaces (may be empty for kernel threads or
    /// processes of other users).
    pub cmdline: String,
}

/// An error with a Finder-style user-facing message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    /// Complete user-facing sentence.
    pub message: String,
    /// Technical detail (underlying OS / D-Bus error), if any.
    pub detail: Option<String>,
    /// Processes found to be using a volume (only for [`ErrorKind::Busy`] volume errors).
    pub busy_processes: Vec<BusyProcess>,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Error {
        Error { kind, message: message.into(), detail: None, busy_processes: Vec::new() }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Error {
        let d = detail.into();
        if !d.is_empty() {
            self.detail = Some(d);
        }
        self
    }

    /// Wrap an I/O error concerning `path`, using `fsx`'s Finder-style wording.
    pub fn io(e: &std::io::Error, path: &Path) -> Error {
        let fs = fsx::FsError::from_io(e, path);
        let kind = match e.kind() {
            std::io::ErrorKind::NotFound => ErrorKind::NotFound,
            std::io::ErrorKind::PermissionDenied => ErrorKind::PermissionDenied,
            std::io::ErrorKind::ResourceBusy => ErrorKind::Busy,
            std::io::ErrorKind::TimedOut => ErrorKind::Timeout,
            _ => ErrorKind::Io,
        };
        Error::new(kind, fs.message).with_detail(e.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<Error> for fsx::FsError {
    fn from(e: Error) -> fsx::FsError {
        let kind = match e.kind {
            ErrorKind::NotFound => std::io::ErrorKind::NotFound,
            ErrorKind::PermissionDenied => std::io::ErrorKind::PermissionDenied,
            ErrorKind::Busy => std::io::ErrorKind::ResourceBusy,
            ErrorKind::Timeout => std::io::ErrorKind::TimedOut,
            ErrorKind::Unsupported => std::io::ErrorKind::Unsupported,
            ErrorKind::Cancelled => std::io::ErrorKind::Interrupted,
            _ => std::io::ErrorKind::Other,
        };
        fsx::FsError::new(kind, Path::new(""), e.message)
    }
}

/// Result alias used throughout the crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The D-Bus error name of a failed call (`org.freedesktop.DBus.Error.ServiceUnknown`, ...),
/// whether zbus reports it as a generic method error or as a known `fdo` error.
pub(crate) fn dbus_error_name(e: &zbus::Error) -> Option<String> {
    use zbus::DBusError;
    match e {
        zbus::Error::MethodError(name, _, _) => Some(name.as_str().to_string()),
        zbus::Error::FDO(f) => Some(f.name().as_str().to_string()),
        _ => None,
    }
}
