//! Errors carry a complete sentence that can be shown as is, and technical detail for the
//! "Show Details" disclosure.

use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    /// No connection, DNS, TLS or timeout trouble. Worth a retry.
    Network,
    /// GitHub's API limit was reached; `retry_at` says when to try again.
    RateLimited,
    /// The server answered something unexpected (5xx, bad JSON).
    Server,
    /// The repository has no (matching) release.
    NotFound,
    /// A URL or redirect left the allowed hosts or used a forbidden scheme.
    Policy,
    /// The signature of `SHA256SUMS` is missing or invalid.
    Signature,
    /// A downloaded file does not match its signed checksum, name or size.
    Checksum,
    /// The offered version is not newer than the installed one.
    Downgrade,
    /// A file is larger than allowed or not the size announced.
    Size,
    /// Disk trouble (permissions, space, rename failures).
    Io,
    Cancelled,
    /// The install failed; the previous version was restored.
    Install,
    /// This installation cannot be updated by Finder itself.
    Unsupported,
}

#[derive(Clone, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    /// A complete sentence for the user.
    pub message: String,
    /// Technical cause.
    pub detail: String,
    /// Unix seconds before which a retry is pointless (rate limits).
    pub retry_at: Option<u64>,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<String>, detail: impl Into<String>) -> Error {
        Error { kind, message: message.into(), detail: detail.into(), retry_at: None }
    }

    pub fn io(what: &str, e: &std::io::Error) -> Error {
        Error::new(ErrorKind::Io, format!("{what} because of a problem with the disk."), format!("{what}: {e}"))
    }

    pub fn cancelled() -> Error {
        Error::new(ErrorKind::Cancelled, "The update was cancelled.", "cancelled")
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == ErrorKind::Cancelled
    }

    /// Worth offering Retry.
    pub fn retryable(&self) -> bool {
        matches!(self.kind, ErrorKind::Network | ErrorKind::Server | ErrorKind::RateLimited | ErrorKind::Io | ErrorKind::Size)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.detail)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Error {
        Error::new(ErrorKind::Io, "The update can’t be completed because of a problem with the disk.", e.to_string())
    }
}
