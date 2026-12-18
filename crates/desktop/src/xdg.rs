//! XDG Base Directory resolution and small filesystem helpers shared by all modules.
//!
//! Every lookup in this crate takes an explicit [`XdgDirs`] so that it can be pointed at
//! temporary directories (tests, sandboxes); the convenience functions use
//! [`XdgDirs::from_env`]. Resolving the directories reads only the environment (and stats the
//! Flatpak/Snap export directories once); the helpers below that touch files say so.

use std::ffi::{CStr, OsStr};
use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The set of XDG base directories plus the current desktop names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct XdgDirs {
    /// The user's home directory.
    pub home: PathBuf,
    /// `$XDG_DATA_HOME` (default `~/.local/share`).
    pub data_home: PathBuf,
    /// `$XDG_DATA_DIRS` (default `/usr/local/share:/usr/share`), in priority order.
    pub data_dirs: Vec<PathBuf>,
    /// `$XDG_CONFIG_HOME` (default `~/.config`).
    pub config_home: PathBuf,
    /// `$XDG_CONFIG_DIRS` (default `/etc/xdg`), in priority order.
    pub config_dirs: Vec<PathBuf>,
    /// `$XDG_CACHE_HOME` (default `~/.cache`).
    pub cache_home: PathBuf,
    /// `$XDG_RUNTIME_DIR`, if set.
    pub runtime_dir: Option<PathBuf>,
    /// `$XDG_CURRENT_DESKTOP` split on `:` (e.g. `["Hyprland"]`), case preserved.
    pub current_desktops: Vec<String>,
    /// Additional, lowest-priority data directories that are not in `$XDG_DATA_DIRS` but hold
    /// exported desktop files and icons: Flatpak (user and system) and Snap exports.
    pub extra_data_dirs: Vec<PathBuf>,
}

fn abs_env(var: &str) -> Option<PathBuf> {
    let v = std::env::var_os(var)?;
    let p = PathBuf::from(v);
    // The spec says relative paths are invalid and must be ignored.
    p.is_absolute().then_some(p)
}

fn abs_list_env(var: &str, default: &[&str]) -> Vec<PathBuf> {
    let list: Vec<PathBuf> = std::env::var_os(var)
        .map(|v| std::env::split_paths(&v).filter(|p| p.is_absolute()).collect())
        .unwrap_or_default();
    if list.is_empty() { default.iter().map(PathBuf::from).collect() } else { list }
}

impl XdgDirs {
    /// Resolve the directories from the process environment.
    pub fn from_env() -> XdgDirs {
        let home = home_dir();
        let data_home = abs_env("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share"));
        let data_dirs = abs_list_env("XDG_DATA_DIRS", &["/usr/local/share", "/usr/share"]);
        let extra_data_dirs = [data_home.join("flatpak/exports/share"), PathBuf::from("/var/lib/flatpak/exports/share"), PathBuf::from("/var/lib/snapd/desktop")]
            .into_iter()
            .filter(|d| *d != data_home && !data_dirs.contains(d) && d.is_dir())
            .collect();
        XdgDirs {
            data_home,
            data_dirs,
            extra_data_dirs,
            config_home: abs_env("XDG_CONFIG_HOME").unwrap_or_else(|| home.join(".config")),
            config_dirs: abs_list_env("XDG_CONFIG_DIRS", &["/etc/xdg"]),
            cache_home: abs_env("XDG_CACHE_HOME").unwrap_or_else(|| home.join(".cache")),
            runtime_dir: abs_env("XDG_RUNTIME_DIR"),
            current_desktops: std::env::var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            home,
        }
    }

    /// A self-contained layout rooted at `root` (`root/data`, `root/config`, ...), with no
    /// system directories. Intended for tests and sandboxes.
    pub fn rooted_at(root: &Path) -> XdgDirs {
        XdgDirs {
            home: root.join("home"),
            data_home: root.join("data"),
            data_dirs: vec![root.join("sysdata")],
            config_home: root.join("config"),
            config_dirs: vec![root.join("sysconfig")],
            cache_home: root.join("cache"),
            runtime_dir: Some(root.join("run")),
            current_desktops: Vec::new(),
            extra_data_dirs: Vec::new(),
        }
    }

    /// `data_home`, then `data_dirs`, then `extra_data_dirs` (duplicates removed).
    pub fn all_data_dirs(&self) -> Vec<PathBuf> {
        let mut v = vec![self.data_home.clone()];
        for d in self.data_dirs.iter().chain(self.extra_data_dirs.iter()) {
            if !v.contains(d) {
                v.push(d.clone());
            }
        }
        v
    }
}

/// The home directory: `$HOME`, else the password database entry for the current uid.
pub fn home_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(h);
    }
    passwd_field(|pw| pw.pw_dir).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// The login name of the current user: `$USER`, else the password database.
pub fn user_name() -> Option<String> {
    if let Ok(u) = std::env::var("USER")
        && !u.is_empty()
    {
        return Some(u);
    }
    passwd_field(|pw| pw.pw_name).and_then(|s| s.into_string().ok())
}

fn passwd_field(f: impl Fn(&libc::passwd) -> *mut libc::c_char) -> Option<std::ffi::OsString> {
    // SAFETY: getpwuid_r writes into the buffers we own; the returned pointers point into `buf`.
    unsafe {
        let uid = libc::getuid();
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as libc::c_char; 4096];
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let rc = libc::getpwuid_r(uid, &mut pw, buf.as_mut_ptr(), buf.len(), &mut result);
        if rc != 0 || result.is_null() {
            return None;
        }
        let p = f(&pw);
        if p.is_null() {
            return None;
        }
        let bytes = CStr::from_ptr(p).to_bytes();
        Some(OsStr::from_bytes(bytes).to_os_string())
    }
}

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Write `data` to `path` atomically: a temporary file in the same directory is written,
/// flushed to disk and renamed over the destination. Parent directories are created.
///
/// The permissions of an existing destination are preserved; new files get `new_mode`.
pub fn atomic_write(path: &Path, data: &[u8], new_mode: u32) -> io::Result<()> {
    let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let mode = std::fs::metadata(path).map(|m| m.permissions().mode() & 0o7777).unwrap_or(new_mode);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into());
    let mut attempt = 0;
    loop {
        let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).mode(mode).open(&tmp);
        let mut file = match file {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && attempt < 16 => {
                attempt += 1;
                continue;
            }
            Err(e) => return Err(e),
        };
        let res = (|| {
            file.write_all(data)?;
            // `mode` passed to open() is filtered by the umask; set it explicitly.
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        return res;
    }
}

/// Whether `name` resolves to an executable file: absolute/relative paths are checked
/// directly, bare names are searched in `$PATH`.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let is_exec = |p: &Path| std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false);
    if name.contains('/') {
        let p = PathBuf::from(name);
        return is_exec(&p).then_some(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/local/bin:/usr/bin:/bin".into());
    std::env::split_paths(&path).map(|d| d.join(name)).find(|p| is_exec(p))
}

/// Make `p` absolute (relative to the current directory) and remove `.`/`..` components
/// lexically, without resolving symlinks (matching GIO's notion of a file's URI).
pub fn absolute_normalized(p: &Path) -> PathBuf {
    use std::path::Component;
    let abs = if p.is_absolute() { p.to_path_buf() } else { std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")).join(p) };
    let mut out = PathBuf::from("/");
    for c in abs.components() {
        match c {
            Component::RootDir | Component::Prefix(_) | Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_creates_and_replaces() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("a/b/file.txt");
        atomic_write(&p, b"one", 0o600).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"one");
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        atomic_write(&p, b"two", 0o644).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        // Existing permissions are kept.
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        let leftovers: Vec<_> = std::fs::read_dir(p.parent().unwrap()).unwrap().collect();
        assert_eq!(leftovers.len(), 1);
    }

    #[test]
    fn normalize() {
        assert_eq!(absolute_normalized(Path::new("/a/./b/../c")), PathBuf::from("/a/c"));
        assert_eq!(absolute_normalized(Path::new("/../x")), PathBuf::from("/x"));
    }

    #[test]
    fn finds_sh() {
        assert!(find_executable("sh").is_some());
        assert!(find_executable("definitely-not-a-real-binary-xyz").is_none());
    }
}
