//! "Connect to Server" through GVfs's `gio` command (`smb://`, `sftp://`, `ftp://`, `dav://`,
//! `davs://`, `afp://`, `nfs://`...). The resulting mounts appear under
//! `$XDG_RUNTIME_DIR/gvfs` through gvfsd-fuse.
//!
//! Every function blocks until `gio` exits (network round trips: run on a worker thread).
//! Passwords are passed to `gio` on its standard input, never on the command line.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::error::{Error, ErrorKind, Result};

/// Credentials for a server; anything left `None` is answered with `gio`'s default.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credentials {
    pub user: Option<String>,
    pub domain: Option<String>,
    pub password: Option<String>,
    /// Log in anonymously (`gio mount -a`).
    pub anonymous: bool,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("user", &self.user).field("domain", &self.domain).field("password", &self.password.as_ref().map(|_| "…")).field("anonymous", &self.anonymous).finish()
    }
}

/// Whether `gio` is installed (blocking `$PATH` search).
pub fn gio_available() -> bool {
    crate::xdg::find_executable("gio").is_some()
}

fn host_of(uri: &str) -> String {
    let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
    let auth = rest.split('/').next().unwrap_or(rest);
    let host = auth.rsplit('@').next().unwrap_or(auth);
    let host = if host.starts_with('[') { host } else { host.split(':').next().unwrap_or(host) };
    if host.is_empty() { uri.to_string() } else { host.to_string() }
}

fn server_error(uri: &str, detail: &str) -> Error {
    let host = host_of(uri);
    let d = detail.to_lowercase();
    let (kind, msg) = if d.contains("password") && (d.contains("invalid") || d.contains("incorrect") || d.contains("denied")) || d.contains("permission denied") || d.contains("access denied") {
        (ErrorKind::PermissionDenied, format!("The server “{host}” rejected the user name or password."))
    } else if d.contains("not supported") || d.contains("operation not supported") {
        (ErrorKind::Unsupported, format!("Connecting to “{host}” isn’t supported on this computer."))
    } else {
        (ErrorKind::Other, format!("There was a problem connecting to the server “{host}”."))
    };
    Error::new(kind, msg).with_detail(detail.trim())
}

/// The GVfs FUSE directory (`$XDG_RUNTIME_DIR/gvfs`), if a runtime directory exists.
pub fn gvfs_dir() -> Option<PathBuf> {
    crate::xdg::XdgDirs::from_env().runtime_dir.map(|r| r.join("gvfs"))
}

/// The local FUSE path of a mounted location (`gio info` → `local path:`).
pub fn local_path(uri: &str) -> Option<PathBuf> {
    local_path_with(&crate::xdg::find_executable("gio")?, uri)
}

fn local_path_with(gio: &Path, uri: &str) -> Option<PathBuf> {
    let out = crate::process::run(Command::new(gio).args(["info", uri]).env("LC_ALL", "C"), Duration::from_secs(15), None, None).ok()?;
    if !out.status.success() {
        return None;
    }
    out.stdout_str().lines().find_map(|l| l.trim().strip_prefix("local path:").map(|p| PathBuf::from(p.trim())))
}

/// Which questions `gio mount` asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AskedFor {
    pub user: bool,
    pub domain: bool,
    pub password: bool,
}

fn no_gio() -> Error {
    Error::new(ErrorKind::Unsupported, "Connecting to servers requires GVfs (the “gio” command), which isn’t installed.")
}

/// Mount `uri` with `gio mount`, answering its prompts from `creds`. Returns the local path of
/// the mount under the GVfs FUSE directory (or `None` if GVfs did not export one).
///
/// Fails with [`ErrorKind::AuthRequired`] when the server wants a password that `creds` does
/// not contain: ask the user and call again.
pub fn mount_location(uri: &str, creds: &Credentials, timeout: Duration) -> Result<Option<PathBuf>> {
    let gio = crate::xdg::find_executable("gio").ok_or_else(no_gio)?;
    mount_with(&gio, uri, creds, timeout, &mut AskedFor::default())
}

fn mount_with(gio: &Path, uri: &str, creds: &Credentials, timeout: Duration, asked: &mut AskedFor) -> Result<Option<PathBuf>> {
    let mut cmd = Command::new(gio);
    cmd.arg("mount");
    if creds.anonymous {
        cmd.arg("-a");
    }
    cmd.arg(uri).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("LC_ALL", "C").process_group(0);
    let mut child = cmd.spawn().map_err(|e| server_error(uri, &e.to_string()))?;
    let mut stdin = child.stdin.take().expect("piped");
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let mut out = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = out.read(&mut buf) {
            if n == 0 || tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let mut err = child.stderr.take().expect("piped");
    let err_reader = std::thread::spawn(move || {
        let mut v = String::new();
        let _ = err.read_to_string(&mut v);
        v
    });
    let kill = |child: &mut std::process::Child| {
        // SAFETY: plain syscall on the child's process group.
        unsafe {
            libc::kill(-(child.id() as i32), libc::SIGKILL);
        }
        let _ = child.wait();
    };
    let start = Instant::now();
    let mut pending = String::new();
    let mut asked_password = false;
    let status = loop {
        if let Some(st) = child.try_wait().map_err(|e| server_error(uri, &e.to_string()))? {
            break st;
        }
        if start.elapsed() > timeout {
            kill(&mut child);
            return Err(Error::new(ErrorKind::Timeout, format!("The server “{}” didn’t respond.", host_of(uri))));
        }
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            pending.push_str(&String::from_utf8_lossy(&chunk));
        }
        let last = pending.rsplit('\n').next().unwrap_or("").trim_end().to_string();
        if !last.ends_with(':') {
            continue;
        }
        let answer = if last.starts_with("User") {
            asked.user = true;
            creds.user.clone().unwrap_or_default()
        } else if last.starts_with("Domain") {
            asked.domain = true;
            creds.domain.clone().unwrap_or_default()
        } else if last.starts_with("Password") {
            asked.password = true;
            match &creds.password {
                Some(p) if !asked_password => {
                    asked_password = true;
                    p.clone()
                }
                // No password, or a second prompt after a wrong one.
                _ => {
                    kill(&mut child);
                    let host = host_of(uri);
                    return Err(if asked_password {
                        Error::new(ErrorKind::PermissionDenied, format!("The server “{host}” rejected the user name or password."))
                    } else {
                        Error::new(ErrorKind::AuthRequired, format!("Enter your name and password for the server “{host}”."))
                    });
                }
            }
        } else {
            // A question gio can't get a safe default for (e.g. an unknown host key).
            kill(&mut child);
            return Err(Error::new(ErrorKind::PermissionDenied, format!("The identity of the server “{}” can’t be verified.", host_of(uri))).with_detail(pending.trim()));
        };
        if stdin.write_all(format!("{answer}\n").as_bytes()).is_err() {
            break child.wait().map_err(|e| server_error(uri, &e.to_string()))?;
        }
        pending.clear();
    };
    drop(stdin);
    let stderr = err_reader.join().unwrap_or_default();
    if !status.success() {
        if stderr.contains("already mounted") {
            return Ok(local_path_with(gio, uri));
        }
        return Err(server_error(uri, &stderr));
    }
    Ok(local_path_with(gio, uri))
}

/// What the credentials sheet ("Enter your name and password for the server “x”.") needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPrompt {
    /// The address being connected to.
    pub uri: String,
    /// The server's name for the message (`nas.local`).
    pub server: String,
    /// The sheet's message, a complete sentence.
    pub message: String,
    /// Name to prefill: from the address, the keychain, or the login name.
    pub user: Option<String>,
    /// Domain / workgroup to prefill (SMB).
    pub domain: Option<String>,
    /// Show a Domain field (SMB, or the server asked for one).
    pub asks_domain: bool,
    /// Offer "Registered User / Guest" (SMB and FTP allow anonymous logins).
    pub guest_allowed: bool,
    /// Offer "Remember this password in my keychain" (a Secret Service is available).
    pub can_remember: bool,
    /// The last attempt (typed or saved credentials) was rejected: shake the sheet.
    pub rejected: bool,
}

/// Result of [`connect`].
#[derive(Debug)]
pub enum ConnectOutcome {
    /// Mounted. `path` is the local FUSE path when GVfs exports one. `keychain_error` is set
    /// if "remember" was asked for but saving the password failed (the connection is fine).
    Connected { path: Option<PathBuf>, keychain_error: Option<Error> },
    /// The server wants a name and password: show the sheet, then call [`connect`] again with
    /// the answers.
    NeedsCredentials(AuthPrompt),
}

fn scheme_of(uri: &str) -> String {
    uri.split_once("://").map(|(s, _)| s.to_ascii_lowercase()).unwrap_or_default()
}

fn uri_user(uri: &str) -> Option<String> {
    crate::secrets::ServerKey::parse(uri).and_then(|k| k.user)
}

/// "Connect to Server" with keychain support. Blocking (network and D-Bus): run it on a
/// worker thread, e.g. through [`super::VolumeMonitor::connect_server`].
///
/// * `creds = None` (the user just pressed Connect): try the password saved in the keychain
///   for this address silently; without one, try without a password (public shares). If the
///   server then wants credentials, return [`ConnectOutcome::NeedsCredentials`].
/// * `creds = Some(..)` (the sheet's answers): connect with them; on success and with
///   `remember`, save the password in the keychain (never for guest logins).
///
/// A rejected password gives `NeedsCredentials` with `rejected = true`; other failures are
/// errors with Finder-style messages.
pub fn connect(uri: &str, creds: Option<&Credentials>, remember: bool, keychain: Option<&crate::secrets::SecretStore>, timeout: Duration) -> Result<ConnectOutcome> {
    let gio = crate::xdg::find_executable("gio").ok_or_else(no_gio)?;
    connect_with(&gio, uri, creds, remember, keychain, timeout)
}

pub(crate) fn connect_with(gio: &Path, uri: &str, creds: Option<&Credentials>, remember: bool, keychain: Option<&crate::secrets::SecretStore>, timeout: Duration) -> Result<ConnectOutcome> {
    let scheme = scheme_of(uri);
    let mut asked = AskedFor::default();
    let (attempt, from_keychain, saved_user, saved_domain) = match creds {
        Some(c) => (c.clone(), false, None, None),
        None => match keychain.and_then(|k| k.lookup(uri, None).ok().flatten()) {
            Some(saved) => (
                Credentials { user: saved.user.clone(), domain: saved.domain.clone(), password: Some(saved.password.as_str().to_string()), anonymous: false },
                true,
                saved.user.clone(),
                saved.domain.clone(),
            ),
            None => (Credentials { user: uri_user(uri), ..Default::default() }, false, None, None),
        },
    };
    let result = mount_with(gio, uri, &attempt, timeout, &mut asked);
    let prompt = |rejected: bool, asked: AskedFor| {
        let host = host_of(uri);
        AuthPrompt {
            uri: uri.to_string(),
            message: format!("Enter your name and password for the server “{host}”."),
            server: host,
            user: attempt.user.clone().filter(|u| !u.is_empty()).or(saved_user.clone()).or_else(|| uri_user(uri)).or_else(|| std::env::var("USER").ok().filter(|u| !u.is_empty())),
            domain: attempt.domain.clone().filter(|d| !d.is_empty()).or(saved_domain.clone()),
            asks_domain: scheme == "smb" || asked.domain,
            guest_allowed: matches!(scheme.as_str(), "smb" | "ftp" | "ftps"),
            can_remember: keychain.is_some_and(|k| k.available()),
            rejected,
        }
    };
    match result {
        Ok(path) => {
            let mut keychain_error = None;
            if !from_keychain
                && remember
                && let (Some(k), Some(c)) = (keychain, creds)
                && let Some(pw) = c.password.as_deref().filter(|p| !p.is_empty() && !c.anonymous)
            {
                keychain_error = k.store(uri, c.user.as_deref(), c.domain.as_deref(), pw).err();
            }
            Ok(ConnectOutcome::Connected { path, keychain_error })
        }
        Err(e) if e.kind == ErrorKind::AuthRequired => Ok(ConnectOutcome::NeedsCredentials(prompt(false, asked))),
        Err(e) if e.kind == ErrorKind::PermissionDenied && (asked.password || attempt.password.is_some() || attempt.anonymous) && !e.message.contains("identity") => {
            Ok(ConnectOutcome::NeedsCredentials(prompt(true, asked)))
        }
        Err(e) => Err(e),
    }
}

/// Unmount a GVfs location, given its URI or its local FUSE path.
pub fn unmount_location(uri_or_path: &str, name: &str) -> Result<()> {
    let gio = crate::xdg::find_executable("gio").ok_or_else(|| Error::new(ErrorKind::Unsupported, format!("The disk “{name}” couldn’t be ejected.")).with_detail("gio is not installed"))?;
    let out = crate::process::run(Command::new(gio).args(["mount", "-u", uri_or_path]).env("LC_ALL", "C"), Duration::from_secs(60), None, None)
        .map_err(|e| Error::new(ErrorKind::Other, format!("The disk “{name}” couldn’t be ejected.")).with_detail(e.to_string()))?;
    if out.status.success() {
        return Ok(());
    }
    let detail = out.stderr_str();
    if detail.to_lowercase().contains("busy") {
        let mut e = Error::new(ErrorKind::Busy, format!("The disk “{name}” wasn’t ejected because one or more programs may be using it.")).with_detail(detail);
        if Path::new(uri_or_path).is_absolute() {
            e.busy_processes = super::busy::processes_using(&[PathBuf::from(uri_or_path)]);
        }
        return Err(e);
    }
    Err(Error::new(ErrorKind::Other, format!("The disk “{name}” couldn’t be ejected.")).with_detail(detail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_and_errors() {
        assert_eq!(host_of("smb://bob@nas.local/share"), "nas.local");
        assert_eq!(host_of("sftp://example.com:2222/home"), "example.com");
        assert_eq!(host_of("dav://[::1]:8080/x"), "[::1]:8080");
        let e = server_error("smb://nas/x", "gio: smb://nas/x: Failed to mount Windows share: Permission denied");
        assert_eq!(e.kind, ErrorKind::PermissionDenied);
        let e = server_error("ftp://h/", "Connection refused");
        assert_eq!(e.message, "There was a problem connecting to the server “h”.");
        assert!(!format!("{:?}", Credentials { password: Some("secret".into()), ..Default::default() }).contains("secret"));
    }
}
