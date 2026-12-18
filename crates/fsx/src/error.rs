//! Filesystem errors with user-facing (Finder-style) messages.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// A coarse, stable classification of an [`FsError`] that UI code can match on (for example to
/// offer "Delete Immediately" when [`ErrorCode::TrashUnavailable`] is reported).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// Any other I/O error.
    Io,
    PermissionDenied,
    NotFound,
    AlreadyExists,
    /// No space left on the device (or quota exceeded).
    NoSpace,
    /// The volume is mounted read-only.
    ReadOnly,
    /// A name (or path) is too long for the file system.
    NameTooLong,
    /// A name contains characters that can't be used, or is reserved.
    InvalidName,
    NotEmpty,
    Busy,
    /// A symbolic link loop.
    Loop,
    /// The operation crosses devices and can't be done in place.
    CrossDevice,
    /// The file system doesn't support the operation (e.g. no extended attributes).
    NotSupported,
    /// The item can't be moved to the Trash (no usable trash directory on its volume).
    TrashUnavailable,
    /// A folder would be moved or copied into itself or one of its descendants.
    IntoItself,
    /// An archive entry tried to escape the extraction folder (absolute path, `..`, symlink).
    UnsafeArchive,
    /// The archive is damaged or in an unsupported format.
    BadArchive,
    /// A copied item did not verify (size mismatch after a cross-device move).
    VerifyFailed,
    /// Undo/redo is not possible because the items it needs changed.
    CantUndo,
    /// The operation was cancelled.
    Cancelled,
    /// An encrypted archive (or archive entry) needs a password: ask for it and try again with
    /// the password.
    PasswordRequired,
    /// The password given for an encrypted archive is wrong: ask again.
    WrongPassword,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct FsError {
    pub kind: ErrorKind,
    pub code: ErrorCode,
    pub raw_os: Option<i32>,
    pub path: PathBuf,
    /// Short user-facing explanation.
    pub message: String,
}

pub(crate) fn display_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn code_for(kind: ErrorKind, raw: Option<i32>) -> ErrorCode {
    match raw {
        Some(libc::ENOSPC) | Some(libc::EDQUOT) => return ErrorCode::NoSpace,
        Some(libc::EROFS) => return ErrorCode::ReadOnly,
        Some(libc::ENAMETOOLONG) => return ErrorCode::NameTooLong,
        Some(libc::EILSEQ) => return ErrorCode::InvalidName,
        Some(libc::ELOOP) => return ErrorCode::Loop,
        Some(libc::EXDEV) => return ErrorCode::CrossDevice,
        Some(libc::ENOTSUP) => return ErrorCode::NotSupported,
        Some(libc::EPERM) | Some(libc::EACCES) => return ErrorCode::PermissionDenied,
        _ => {}
    }
    match kind {
        ErrorKind::PermissionDenied => ErrorCode::PermissionDenied,
        ErrorKind::NotFound => ErrorCode::NotFound,
        ErrorKind::AlreadyExists => ErrorCode::AlreadyExists,
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => ErrorCode::NoSpace,
        ErrorKind::ReadOnlyFilesystem => ErrorCode::ReadOnly,
        ErrorKind::InvalidFilename => ErrorCode::InvalidName,
        ErrorKind::DirectoryNotEmpty => ErrorCode::NotEmpty,
        ErrorKind::ResourceBusy => ErrorCode::Busy,
        ErrorKind::CrossesDevices => ErrorCode::CrossDevice,
        ErrorKind::Unsupported => ErrorCode::NotSupported,
        _ => ErrorCode::Io,
    }
}

impl FsError {
    pub fn new(kind: ErrorKind, path: &Path, message: impl Into<String>) -> FsError {
        FsError { kind, code: code_for(kind, None), raw_os: None, path: path.to_path_buf(), message: message.into() }
    }

    /// An error with an explicit [`ErrorCode`].
    pub fn with_code(code: ErrorCode, path: &Path, message: impl Into<String>) -> FsError {
        let kind = match code {
            ErrorCode::PermissionDenied => ErrorKind::PermissionDenied,
            ErrorCode::NotFound | ErrorCode::CantUndo => ErrorKind::NotFound,
            ErrorCode::AlreadyExists => ErrorKind::AlreadyExists,
            ErrorCode::NoSpace => ErrorKind::StorageFull,
            ErrorCode::ReadOnly => ErrorKind::ReadOnlyFilesystem,
            ErrorCode::NameTooLong | ErrorCode::InvalidName => ErrorKind::InvalidFilename,
            ErrorCode::NotEmpty => ErrorKind::DirectoryNotEmpty,
            ErrorCode::Busy => ErrorKind::ResourceBusy,
            ErrorCode::CrossDevice => ErrorKind::CrossesDevices,
            ErrorCode::NotSupported | ErrorCode::TrashUnavailable => ErrorKind::Unsupported,
            ErrorCode::IntoItself | ErrorCode::UnsafeArchive => ErrorKind::InvalidInput,
            ErrorCode::BadArchive | ErrorCode::VerifyFailed => ErrorKind::InvalidData,
            ErrorCode::Cancelled => ErrorKind::Interrupted,
            ErrorCode::PasswordRequired | ErrorCode::WrongPassword => ErrorKind::PermissionDenied,
            ErrorCode::Io | ErrorCode::Loop => ErrorKind::Other,
        };
        FsError { kind, code, raw_os: None, path: path.to_path_buf(), message: message.into() }
    }

    /// The error reported for a cancelled operation.
    pub fn cancelled(path: &Path) -> FsError {
        FsError::with_code(ErrorCode::Cancelled, path, "The operation was cancelled.")
    }

    pub fn from_io(e: &std::io::Error, path: &Path) -> FsError {
        let name = display_name(path);
        let raw = e.raw_os_error();
        let message = match (e.kind(), raw) {
            (_, Some(libc::EDQUOT)) => format!("The operation can’t be completed because you have exceeded your storage quota for “{name}”."),
            (ErrorKind::PermissionDenied, _) => format!("The item “{name}” can’t be opened because you don’t have permission to see its contents."),
            (ErrorKind::NotFound, _) => format!("The item “{name}” can’t be found."),
            (ErrorKind::AlreadyExists, _) => format!("An item named “{name}” already exists in this location."),
            (ErrorKind::StorageFull, _) | (_, Some(libc::ENOSPC)) => format!("The operation can’t be completed because there isn’t enough space for “{name}”."),
            (ErrorKind::ReadOnlyFilesystem, _) | (_, Some(libc::EROFS)) => format!("“{name}” can’t be modified because the volume is read-only."),
            (ErrorKind::DirectoryNotEmpty, _) => format!("The folder “{name}” isn’t empty."),
            (ErrorKind::InvalidFilename, _) | (_, Some(libc::ENAMETOOLONG)) => format!("The name “{name}” is too long or contains characters that can’t be used."),
            (_, Some(libc::EILSEQ)) => format!("The name “{name}” contains characters that can’t be used on this volume."),
            (ErrorKind::CrossesDevices, _) => format!("“{name}” can’t be moved to a different volume this way."),
            (ErrorKind::ResourceBusy, _) => format!("The operation can’t be completed because the item “{name}” is in use."),
            (_, Some(libc::ENOTSUP)) => format!("The operation can’t be completed because the volume containing “{name}” doesn’t support it."),
            (_, Some(libc::ELOOP)) => format!("“{name}” can’t be opened because it is a link that points to itself."),
            (_, Some(libc::EIO)) => format!("The operation can’t be completed because an unexpected error occurred reading or writing “{name}” (input/output error)."),
            _ => format!("The operation can’t be completed for “{name}”: {e}"),
        };
        FsError { kind: e.kind(), code: code_for(e.kind(), raw), raw_os: raw, path: path.to_path_buf(), message }
    }

    /// True if this error reports a cancelled operation.
    pub fn is_cancelled(&self) -> bool {
        self.code == ErrorCode::Cancelled
    }
}
