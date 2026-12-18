//! Making Finder the default file manager, and switching back (Settings ▸ General and
//! the startup offer). Only per-user files are touched, and only after the user confirms:
//!
//! * `$XDG_CONFIG_HOME/mimeapps.list` (and a `$desktop-mimeapps.list` that overrides it):
//!   `inode/directory` → `dev.macsuite.Finder.desktop`, so `xdg-open` on a folder, the portal's
//!   OpenDirectory and desktop launchers open folders here;
//! * `$XDG_DATA_HOME/dbus-1/services/org.freedesktop.FileManager1.service`, so "Show in Folder"
//!   in browsers and other apps starts this app when it isn't running (written only if no such
//!   user file exists);
//! * `$XDG_STATE_HOME/macsuite-finder/default-file-manager.toml`: what was there before.
//!
//! "Restore" puts the previous default back and removes the service file it wrote. Every
//! function here does blocking I/O: call them on a worker thread.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const DESKTOP_ID: &str = "dev.macsuite.Finder.desktop";
const MIME: &str = "inode/directory";
const SERVICE_MARK: &str = "# Written by Finder when it was made the default file manager.";

/// Where things stand, for Settings and the startup offer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    /// The desktop entry is installed (required to become the default).
    pub installed: bool,
    pub is_default: bool,
    /// Display name of the current default file manager.
    pub current: Option<String>,
    /// Display name of the one "Restore" switches back to (None: the system's choice).
    pub previous: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    /// Desktop id of the default before ours (None: there was no per-user default).
    previous: Option<String>,
    /// We wrote the FileManager1 D-Bus service file.
    wrote_service: bool,
}

static STATUS: Mutex<Option<Status>> = Mutex::new(None);

/// The last computed status (None until `refresh` finished once).
pub fn status() -> Option<Status> {
    STATUS.lock().ok().and_then(|g| g.clone())
}

/// Recompute the status on a worker thread; `done` runs there when it is stored.
pub fn refresh(done: impl FnOnce(Status) + Send + 'static) {
    std::thread::Builder::new()
        .name("default-fm".into())
        .spawn(move || {
            let s = compute();
            if let Ok(mut g) = STATUS.lock() {
                *g = Some(s.clone());
            }
            done(s);
        })
        .ok();
}

/// The application index with fresh associations (mimeapps.list may have changed since it was
/// loaded). Waits for the index on this worker thread.
fn db() -> Option<desktop::apps::AppDatabase> {
    let start = std::time::Instant::now();
    loop {
        if let Some(db) = crate::appdb::get() {
            let mut db = db.clone();
            db.reload_associations();
            return Some(db);
        }
        if start.elapsed().as_secs() > 10 {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn state_path() -> Option<PathBuf> {
    crate::prefs::state_dir().map(|d| d.join("default-file-manager.toml"))
}

fn load_saved() -> Saved {
    state_path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
}

fn save_saved(s: &Saved) -> std::io::Result<()> {
    let Some(p) = state_path() else { return Ok(()) };
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, toml::to_string(s).unwrap_or_default())
}

fn compute() -> Status {
    let Some(db) = db() else { return Status::default() };
    let cur = db.default_app(MIME);
    let saved = load_saved();
    Status {
        installed: db.app(DESKTOP_ID).is_some(),
        is_default: cur.as_ref().is_some_and(|a| a.id == DESKTOP_ID),
        current: cur.map(|a| a.name),
        previous: saved.previous.and_then(|id| db.app(&id).map(|a| a.name.clone())),
    }
}

fn service_path() -> Option<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| crate::model::home_dir().map(|h| h.join(".local/share")))?;
    Some(data.join("dbus-1/services/org.freedesktop.FileManager1.service"))
}

/// Make this the default file manager. Returns a user-facing message on failure.
pub fn make_default() -> Result<(), String> {
    let mut db = db().ok_or("The list of applications couldn’t be loaded.")?;
    if db.app(DESKTOP_ID).is_none() {
        return Err(format!("Finder isn’t installed for the desktop: its entry “{DESKTOP_ID}” wasn’t found in any applications folder. Install the package (see the README), then try again."));
    }
    let mut saved = load_saved();
    let cur = db.default_app(MIME).map(|a| a.id);
    if cur.as_deref() != Some(DESKTOP_ID) {
        saved.previous = cur;
    }
    // Record what to restore before changing anything.
    save_saved(&saved).map_err(|e| format!("The previous setting couldn’t be saved: {e}"))?;
    db.set_default_app(MIME, DESKTOP_ID).map_err(|e| e.detail.clone().map(|d| format!("{} {d}", e.message)).unwrap_or(e.message.clone()))?;
    // "Show in Folder" from other apps: a user D-Bus service file, unless the user has one.
    if let Some(p) = service_path()
        && !p.exists()
        && let Ok(exe) = std::env::current_exe()
    {
        let text = format!("{SERVICE_MARK}\n[D-BUS Service]\nName=org.freedesktop.FileManager1\nExec={} --dbus-activated\n", exe.display());
        if p.parent().is_some_and(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&p, text).is_ok() {
            saved.wrote_service = true;
            let _ = save_saved(&saved);
        }
    }
    Ok(())
}

/// Switch back to the file manager that was the default before. Returns a user-facing message
/// on failure.
pub fn restore() -> Result<(), String> {
    let mut db = db().ok_or("The list of applications couldn’t be loaded.")?;
    let saved = load_saved();
    let err = |e: desktop::error::Error| e.detail.clone().map(|d| format!("{} {d}", e.message)).unwrap_or(e.message.clone());
    match saved.previous.as_deref().filter(|id| db.app(id).is_some()) {
        Some(prev) => db.set_default_app(MIME, prev).map_err(err)?,
        None => {
            // There was no per-user choice: remove ours so the system default applies again.
            let xdg = db.xdg().clone();
            let mut files = vec![xdg.config_home.join("mimeapps.list")];
            files.extend(xdg.current_desktops.iter().map(|d| xdg.config_home.join(format!("{}-mimeapps.list", d.to_lowercase()))));
            for f in files {
                let ours = desktop::apps::mimeapps::MimeAppsList::load(&f).is_some_and(|l| l.defaults.get(MIME).is_some_and(|v| v.first().is_some_and(|id| id == DESKTOP_ID)));
                if ours {
                    desktop::apps::mimeapps::edit_file(&f, |e| e.clear_default(MIME)).map_err(|e| format!("{}: {e}", f.display()))?;
                }
            }
        }
    }
    if saved.wrote_service
        && let Some(p) = service_path()
        && std::fs::read_to_string(&p).is_ok_and(|t| t.starts_with(SERVICE_MARK))
    {
        let _ = std::fs::remove_file(&p);
    }
    if let Some(p) = state_path() {
        let _ = std::fs::remove_file(p);
    }
    Ok(())
}
