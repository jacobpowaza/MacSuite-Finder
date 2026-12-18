//! Request validation shared by the helper (authoritative) and the app-side runner (so that a
//! request that would be refused never asks for a password).

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use crate::protocol::{ErrorCode, ErrorInfo, MAX_PATHS, Op, PROTOCOL_VERSION, Request};

/// Longest accepted path in bytes (Linux `PATH_MAX` minus the terminating NUL).
pub const MAX_PATH_BYTES: usize = 4095;
/// Longest accepted file name in bytes (`NAME_MAX`).
pub const MAX_NAME_BYTES: usize = 255;

/// Kernel filesystems: nothing at or below these is ever touched.
const KERNEL_TREES: &[&str] = &["/proc", "/sys", "/dev"];

/// Paths that may never be operated on themselves.
const PROTECTED_EXACT: &[&str] = &["/", "/boot/efi"];

/// Top-level folders that may not be deleted, moved or renamed (their contents may).
const SYSTEM_TOP_LEVEL: &[&str] = &[
    "bin", "boot", "dev", "efi", "etc", "home", "lib", "lib32", "lib64", "libx32", "media", "mnt",
    "opt", "proc", "root", "run", "sbin", "srv", "sys", "tmp", "usr", "var",
];

/// Check that `p` is absolute and normalized: starts with `/`, no empty, `.` or `..`
/// components, no trailing slash, no NUL, at most [`MAX_PATH_BYTES`].
pub fn check_normalized(p: &Path) -> Result<(), ErrorInfo> {
    let b = p.as_os_str().as_bytes();
    let bad = || Err(ErrorInfo::for_path(ErrorCode::InvalidPath, p));
    if b.first() != Some(&b'/') || b.len() > MAX_PATH_BYTES || b.contains(&0) {
        return bad();
    }
    if b == b"/" {
        return Ok(());
    }
    for comp in b[1..].split(|&c| c == b'/') {
        if comp.is_empty() || comp == b"." || comp == b".." || comp.len() > MAX_NAME_BYTES {
            return bad();
        }
    }
    Ok(())
}

fn under(p: &Path, root: &str) -> bool {
    p.starts_with(root)
}

/// Check a path the helper will read from, write into or modify: normalized, not `/` itself,
/// not `/boot/efi` itself, and not inside a kernel filesystem.
pub fn check_path(p: &Path) -> Result<(), ErrorInfo> {
    check_normalized(p)?;
    if PROTECTED_EXACT.iter().any(|x| p == Path::new(x)) || KERNEL_TREES.iter().any(|r| under(p, r))
    {
        return Err(ErrorInfo::for_path(ErrorCode::ProtectedPath, p));
    }
    Ok(())
}

/// Like [`check_path`], but for a folder that items go *into* (copy/move destination, new
/// folder's parent): `/` itself is allowed there.
pub fn check_container(p: &Path) -> Result<(), ErrorInfo> {
    check_normalized(p)?;
    if p == Path::new("/") {
        return Ok(());
    }
    check_path(p)
}

/// Check an item that will be removed from its place (delete, move source, rename): also
/// refuses the well-known top-level system folders.
pub fn check_removable(p: &Path) -> Result<(), ErrorInfo> {
    check_path(p)?;
    if p.parent() == Some(Path::new("/"))
        && p.file_name()
            .is_some_and(|n| SYSTEM_TOP_LEVEL.iter().any(|s| OsStr::new(s) == n))
    {
        return Err(ErrorInfo::for_path(ErrorCode::ProtectedPath, p));
    }
    Ok(())
}

/// Check a single file name: non-empty, no `/` or NUL, not `.`/`..`, at most 255 bytes.
pub fn check_name(n: &OsStr) -> Result<(), ErrorInfo> {
    let b = n.as_bytes();
    if b.is_empty()
        || b == b"."
        || b == b".."
        || b.len() > MAX_NAME_BYTES
        || b.contains(&b'/')
        || b.contains(&0)
    {
        return Err(ErrorInfo::for_path(ErrorCode::InvalidName, Path::new(n)));
    }
    Ok(())
}

fn check_count(n: usize) -> Result<(), ErrorInfo> {
    if n == 0 {
        return Err(ErrorInfo::plain(ErrorCode::InvalidRequest).with_detail("no paths"));
    }
    if n > MAX_PATHS {
        return Err(ErrorInfo::plain(ErrorCode::RequestTooLarge)
            .with_detail(format!("{n} paths (limit {MAX_PATHS})")));
    }
    Ok(())
}

/// Validate a whole request. Filesystem checks (symlinks, existence) happen later, in the
/// helper, on file descriptors.
pub fn check_request(r: &Request) -> Result<(), ErrorInfo> {
    if r.version != PROTOCOL_VERSION {
        return Err(
            ErrorInfo::plain(ErrorCode::UnsupportedVersion).with_detail(format!(
                "request version {}, helper version {PROTOCOL_VERSION}",
                r.version
            )),
        );
    }
    match &r.op {
        Op::Copy { srcs, dest_dir } | Op::Move { srcs, dest_dir } => {
            check_count(srcs.len())?;
            check_container(dest_dir)?;
            let moving = matches!(r.op, Op::Move { .. });
            for s in srcs {
                if moving {
                    check_removable(s)?
                } else {
                    check_path(s)?
                }
                check_path(&dest_dir.join(s.file_name().expect("checked absolute item")))?;
                if dest_dir.starts_with(s) {
                    return Err(ErrorInfo::for_path(ErrorCode::IntoItself, s));
                }
            }
        }
        Op::Rename { path, new_name } => {
            check_removable(path)?;
            check_name(new_name)?;
            check_path(&path.with_file_name(new_name))?;
        }
        Op::Delete { paths } => {
            check_count(paths.len())?;
            for p in paths {
                check_removable(p)?;
            }
        }
        Op::MakeDir { parent, name } => {
            check_container(parent)?;
            check_name(name)?;
            check_path(&parent.join(name))?;
        }
        Op::SetMode { path, mode } => {
            check_path(path)?;
            if *mode > 0o1777 {
                return Err(ErrorInfo::plain(ErrorCode::InvalidRequest)
                    .with_detail(format!("mode {mode:o} out of range")));
            }
        }
        Op::SetOwner { path, uid, gid } => {
            check_path(path)?;
            if uid.is_none() && gid.is_none() || *uid == Some(u32::MAX) || *gid == Some(u32::MAX) {
                return Err(ErrorInfo::plain(ErrorCode::InvalidRequest)
                    .with_detail("no valid owner or group"));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    fn code(r: Result<(), ErrorInfo>) -> Option<ErrorCode> {
        r.err().map(|e| e.code)
    }

    #[test]
    fn normalized_paths() {
        for ok in ["/", "/etc", "/etc/hosts", "/a b/c…"] {
            assert_eq!(code(check_normalized(Path::new(ok))), None, "{ok}");
        }
        for bad in [
            "",
            "etc",
            "./etc",
            "/etc/",
            "//etc",
            "/etc//x",
            "/etc/./x",
            "/etc/../x",
            "/..",
            "/.",
        ] {
            assert_eq!(
                code(check_normalized(Path::new(bad))),
                Some(ErrorCode::InvalidPath),
                "{bad:?}"
            );
        }
        let long = format!("/{}", "a".repeat(256));
        assert_eq!(
            code(check_normalized(Path::new(&long))),
            Some(ErrorCode::InvalidPath)
        );
    }

    #[test]
    fn protected_paths() {
        for p in [
            "/",
            "/proc",
            "/proc/1/mem",
            "/sys",
            "/sys/kernel",
            "/dev",
            "/dev/sda",
            "/boot/efi",
        ] {
            assert_eq!(
                code(check_path(Path::new(p))),
                Some(ErrorCode::ProtectedPath),
                "{p}"
            );
        }
        assert_eq!(code(check_path(Path::new("/boot/efi/loader"))), None);
        assert_eq!(code(check_path(Path::new("/processes"))), None);
        assert_eq!(code(check_container(Path::new("/"))), None);
        assert_eq!(
            code(check_container(Path::new("/proc"))),
            Some(ErrorCode::ProtectedPath)
        );
        for p in ["/usr", "/etc", "/home", "/var"] {
            assert_eq!(
                code(check_removable(Path::new(p))),
                Some(ErrorCode::ProtectedPath),
                "{p}"
            );
        }
        assert_eq!(code(check_removable(Path::new("/data"))), None);
        assert_eq!(code(check_removable(Path::new("/etc/x"))), None);
    }

    #[test]
    fn names() {
        for bad in ["", ".", "..", "a/b"] {
            assert_eq!(
                code(check_name(OsStr::new(bad))),
                Some(ErrorCode::InvalidName),
                "{bad:?}"
            );
        }
        assert_eq!(
            code(check_name(&OsString::from_vec(b"a\0b".to_vec()))),
            Some(ErrorCode::InvalidName)
        );
        assert_eq!(
            code(check_name(OsStr::new(&"x".repeat(256)))),
            Some(ErrorCode::InvalidName)
        );
        assert_eq!(code(check_name(OsStr::new(".hidden"))), None);
    }

    #[test]
    fn requests() {
        let r = |op| Request::new(op);
        assert_eq!(
            code(check_request(&r(Op::Copy {
                srcs: vec!["/a".into()],
                dest_dir: "/a/b".into()
            }))),
            Some(ErrorCode::IntoItself)
        );
        assert_eq!(
            code(check_request(&r(Op::Copy {
                srcs: vec![],
                dest_dir: "/a".into()
            }))),
            Some(ErrorCode::InvalidRequest)
        );
        assert_eq!(
            code(check_request(&r(Op::SetMode {
                path: "/a".into(),
                mode: 0o10000
            }))),
            Some(ErrorCode::InvalidRequest)
        );
        assert_eq!(
            code(check_request(&r(Op::SetOwner {
                path: "/a".into(),
                uid: None,
                gid: None
            }))),
            Some(ErrorCode::InvalidRequest)
        );
        assert_eq!(
            code(check_request(&Request {
                version: 99,
                op: Op::Delete {
                    paths: vec!["/a".into()]
                }
            })),
            Some(ErrorCode::UnsupportedVersion)
        );
        assert_eq!(
            code(check_request(&r(Op::Delete {
                paths: vec!["/a".into(); MAX_PATHS + 1]
            }))),
            Some(ErrorCode::RequestTooLarge)
        );
        assert_eq!(
            code(check_request(&r(Op::Move {
                srcs: vec!["/usr".into()],
                dest_dir: "/srv".into()
            }))),
            Some(ErrorCode::ProtectedPath)
        );
        assert_eq!(
            code(check_request(&r(Op::Copy {
                srcs: vec!["/usr".into()],
                dest_dir: "/srv".into()
            }))),
            None
        );
    }
}
