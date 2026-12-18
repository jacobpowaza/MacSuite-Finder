//! Favorite and recent servers for "Connect to Server", kept in
//! `$XDG_CONFIG_HOME/macsuite-finder/servers.toml`.
//!
//! Only addresses are stored: passwords embedded in a URI (`smb://user:secret@host`) are
//! removed before anything is saved — they belong in the Secret Service ([`crate::secrets`]).
//! Loading and saving are blocking (small files; call them from a worker thread); everything
//! else is in memory. Writes are atomic (temporary sibling + rename) and [`ServerList::update`]
//! re-reads the file first, so two windows don't lose each other's changes.
//!
//! ```toml
//! favorites = [{ uri = "smb://nas.local/media" }, { uri = "sftp://pi@raspberry/", name = "Pi" }]
//! recents = [{ uri = "ftp://files.example.com/" }]
//! ```

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, ErrorKind, Result};
use crate::xdg::XdgDirs;

/// How many recent servers are kept.
pub const MAX_RECENTS: usize = 10;

/// One saved server address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEntry {
    /// The address, without any password (see [`sanitize_uri`]).
    pub uri: String,
    /// Optional display name chosen by the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl ServerEntry {
    /// What to show in a list: the name, else the address.
    pub fn title(&self) -> &str {
        self.name.as_deref().filter(|n| !n.is_empty()).unwrap_or(&self.uri)
    }
}

/// Favorite servers (in the user's order) and recent ones (newest first, at most
/// [`MAX_RECENTS`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerList {
    #[serde(default)]
    pub favorites: Vec<ServerEntry>,
    #[serde(default)]
    pub recents: Vec<ServerEntry>,
}

/// `$XDG_CONFIG_HOME/macsuite-finder/servers.toml`.
pub fn servers_path(xdg: &XdgDirs) -> PathBuf {
    xdg.config_home.join("macsuite-finder").join("servers.toml")
}

fn valid_scheme(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_ascii_alphabetic()) && c.all(|x| x.is_ascii_alphanumeric() || "+-.".contains(x))
}

/// Normalize an address for storage: trimmed, lower-case scheme, and any password removed
/// from the user part (`smb://bob:secret@nas/x` → `smb://bob@nas/x`). `None` if it isn't a
/// `scheme://...` address or contains control characters.
pub fn sanitize_uri(uri: &str) -> Option<String> {
    let uri = uri.trim();
    if uri.chars().any(char::is_control) {
        return None;
    }
    let (scheme, rest) = uri.split_once("://")?;
    if !valid_scheme(scheme) || rest.is_empty() {
        return None;
    }
    let (auth, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let auth = match auth.rsplit_once('@') {
        Some((userinfo, host)) => {
            let user = userinfo.split(':').next().unwrap_or("");
            if user.is_empty() { host.to_string() } else { format!("{user}@{host}") }
        }
        None => auth.to_string(),
    };
    if auth.is_empty() {
        return None;
    }
    Some(format!("{}://{auth}{path}", scheme.to_ascii_lowercase()))
}

/// The comparison key of an address: sanitized, host lower-cased, trailing `/` dropped.
fn key(uri: &str) -> String {
    let s = sanitize_uri(uri).unwrap_or_else(|| uri.trim().to_string());
    let (scheme, rest) = s.split_once("://").unwrap_or(("", &s));
    let (auth, path) = match rest.find('/') {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    let (user, host) = match auth.rsplit_once('@') {
        Some((u, h)) => (format!("{u}@"), h),
        None => (String::new(), auth),
    };
    format!("{scheme}://{user}{}{}", host.to_ascii_lowercase(), path.trim_end_matches('/'))
}

fn invalid(uri: &str) -> Error {
    Error::new(ErrorKind::Parse, format!("“{}” isn’t a valid server address.", uri.trim()))
}

impl ServerList {
    /// Read the list; a missing file is an empty list. A malformed file is an
    /// [`ErrorKind::Parse`] error (blocking).
    pub fn load(xdg: &XdgDirs) -> Result<ServerList> {
        ServerList::load_from(&servers_path(xdg))
    }

    pub fn load_from(path: &Path) -> Result<ServerList> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ServerList::default()),
            Err(e) => return Err(Error::io(&e, path)),
        };
        let mut list: ServerList = toml::from_str(&text).map_err(|e| Error::new(ErrorKind::Parse, "The list of servers can’t be read.").with_detail(format!("{}: {e}", path.display())))?;
        list.normalize();
        Ok(list)
    }

    /// Write the list atomically (mode 0600; blocking).
    pub fn save(&self, xdg: &XdgDirs) -> Result<()> {
        self.save_to(&servers_path(xdg))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let mut clean = self.clone();
        clean.normalize();
        let text = toml::to_string(&clean).map_err(|e| Error::new(ErrorKind::Other, "The list of servers can’t be saved.").with_detail(e.to_string()))?;
        crate::xdg::atomic_write(path, text.as_bytes(), 0o600).map_err(|e| Error::io(&e, path))
    }

    /// Re-read the file, apply `f`, and save (blocking). A malformed file is kept next to the
    /// new one as `servers.toml.broken` instead of being lost.
    pub fn update(xdg: &XdgDirs, f: impl FnOnce(&mut ServerList)) -> Result<ServerList> {
        let path = servers_path(xdg);
        let mut list = match ServerList::load_from(&path) {
            Ok(l) => l,
            Err(e) if e.kind == ErrorKind::Parse => {
                let _ = std::fs::rename(&path, path.with_extension("toml.broken"));
                ServerList::default()
            }
            Err(e) => return Err(e),
        };
        f(&mut list);
        list.save_to(&path)?;
        Ok(list)
    }

    /// Drop passwords, invalid and duplicate entries, and cap the recents.
    fn normalize(&mut self) {
        for v in [&mut self.favorites, &mut self.recents] {
            let mut seen = std::collections::HashSet::new();
            v.retain_mut(|e| match sanitize_uri(&e.uri) {
                Some(u) => {
                    e.uri = u;
                    seen.insert(key(&e.uri))
                }
                None => false,
            });
        }
        self.recents.truncate(MAX_RECENTS);
    }

    pub fn is_favorite(&self, uri: &str) -> bool {
        let k = key(uri);
        self.favorites.iter().any(|e| key(&e.uri) == k)
    }

    /// Add a favorite at the end. `Ok(false)` if it was a favorite already.
    pub fn add_favorite(&mut self, uri: &str, name: Option<String>) -> Result<bool> {
        let clean = sanitize_uri(uri).ok_or_else(|| invalid(uri))?;
        if self.is_favorite(&clean) {
            return Ok(false);
        }
        self.favorites.push(ServerEntry { uri: clean, name: name.filter(|n| !n.trim().is_empty()) });
        Ok(true)
    }

    /// Remove a favorite; `false` if it wasn't one.
    pub fn remove_favorite(&mut self, uri: &str) -> bool {
        let k = key(uri);
        let before = self.favorites.len();
        self.favorites.retain(|e| key(&e.uri) != k);
        self.favorites.len() != before
    }

    /// Move the favorite at `from` to position `to` (clamped); `false` if `from` is out of range.
    pub fn move_favorite(&mut self, from: usize, to: usize) -> bool {
        if from >= self.favorites.len() {
            return false;
        }
        let e = self.favorites.remove(from);
        let to = to.min(self.favorites.len());
        self.favorites.insert(to, e);
        true
    }

    /// Record a successful connection: moves the address to the front of the recents.
    pub fn add_recent(&mut self, uri: &str) -> Result<()> {
        let clean = sanitize_uri(uri).ok_or_else(|| invalid(uri))?;
        let k = key(&clean);
        let name = self.recents.iter().find(|e| key(&e.uri) == k).and_then(|e| e.name.clone());
        self.recents.retain(|e| key(&e.uri) != k);
        self.recents.insert(0, ServerEntry { uri: clean, name });
        self.recents.truncate(MAX_RECENTS);
        Ok(())
    }

    pub fn remove_recent(&mut self, uri: &str) -> bool {
        let k = key(uri);
        let before = self.recents.len();
        self.recents.retain(|e| key(&e.uri) != k);
        self.recents.len() != before
    }

    pub fn clear_recents(&mut self) {
        self.recents.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizing() {
        assert_eq!(sanitize_uri(" SMB://bob:secret@NAS/share "), Some("smb://bob@NAS/share".into()));
        assert_eq!(sanitize_uri("sftp://:pw@host"), Some("sftp://host".into()));
        assert_eq!(sanitize_uri("dav://[::1]:8080/x"), Some("dav://[::1]:8080/x".into()));
        for bad in ["", "nas", "smb://", "1x://h", "smb://h\u{7}x", "://h"] {
            assert_eq!(sanitize_uri(bad), None, "{bad:?}");
        }
        assert_eq!(key("smb://NAS/share/"), key("smb://nas/share"));
        assert_ne!(key("smb://bob@nas/"), key("smb://nas/"));
    }

    #[test]
    fn favorites_and_recents() {
        let mut l = ServerList::default();
        assert!(l.add_favorite("smb://nas/media", None).unwrap());
        assert!(!l.add_favorite("SMB://NAS/media/", None).unwrap());
        assert!(l.add_favorite("sftp://pi@raspberry/", Some("Pi".into())).unwrap());
        assert!(l.add_favorite("ftp://x/", Some(" ".into())).unwrap());
        assert_eq!(l.favorites[2].name, None);
        assert!(l.move_favorite(2, 0));
        assert_eq!(l.favorites.iter().map(|e| e.title()).collect::<Vec<_>>(), ["ftp://x/", "smb://nas/media", "Pi"]);
        assert!(!l.move_favorite(9, 0));
        assert!(l.remove_favorite("smb://nas/media/"));
        assert!(!l.remove_favorite("smb://nas/media"));
        assert!(l.add_favorite("not a uri", None).is_err());
        for i in 0..15 {
            l.add_recent(&format!("smb://host{i}/")).unwrap();
        }
        l.add_recent("smb://HOST5").unwrap();
        assert_eq!(l.recents.len(), MAX_RECENTS);
        assert_eq!(l.recents[0].uri, "smb://HOST5");
        assert_eq!(l.recents.iter().filter(|e| key(&e.uri) == key("smb://host5/")).count(), 1);
        assert!(l.remove_recent("smb://host14"));
        l.clear_recents();
        assert!(l.recents.is_empty());
    }

    #[test]
    fn persistence_is_atomic_and_secret_free() {
        let t = tempfile::tempdir().unwrap();
        let xdg = XdgDirs::rooted_at(t.path());
        assert_eq!(ServerList::load(&xdg).unwrap(), ServerList::default());
        let l = ServerList::update(&xdg, |l| {
            l.add_favorite("smb://bob:hunter2@nas/share", None).unwrap();
            l.add_recent("sftp://alice:pw@host/").unwrap();
        })
        .unwrap();
        let path = servers_path(&xdg);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("hunter2") && !text.contains(":pw@"), "{text}");
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(ServerList::load(&xdg).unwrap(), l);
        // No temporary files left behind.
        assert_eq!(std::fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
        // A hand-edited password is dropped on load, too.
        std::fs::write(&path, "favorites = [{ uri = \"smb://u:p@h/\" }, { uri = \"junk\" }]\n").unwrap();
        assert_eq!(ServerList::load(&xdg).unwrap().favorites, vec![ServerEntry { uri: "smb://u@h/".into(), name: None }]);
        // Malformed: load fails, update keeps the broken file aside.
        std::fs::write(&path, "favorites = [").unwrap();
        assert_eq!(ServerList::load(&xdg).unwrap_err().kind, ErrorKind::Parse);
        ServerList::update(&xdg, |l| {
            l.add_favorite("smb://n/", None).unwrap();
        })
        .unwrap();
        assert!(path.with_extension("toml.broken").exists());
        assert_eq!(ServerList::load(&xdg).unwrap().favorites.len(), 1);
    }
}
