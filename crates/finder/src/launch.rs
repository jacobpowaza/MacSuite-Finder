//! Opening files with their default application.

use std::path::Path;
use std::process::{Command, Stdio};

/// Open `path` with the user's default application for its type (via xdg-open for now; the
/// desktop-entry based "Open With" engine replaces this).
pub fn open_path(path: &Path) {
    let r = Command::new("xdg-open").arg(path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match r {
        Ok(mut child) => {
            // Reap the short-lived xdg-open process in the background so it doesn't linger as a zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => log::error!("cannot open {}: {e}", path.display()),
    }
}

/// Open a terminal in `dir` ($TERMINAL, xdg-terminal-exec, or a common terminal).
pub fn open_terminal(dir: &Path) {
    let mut candidates: Vec<String> = Vec::new();
    if let Ok(t) = std::env::var("TERMINAL") {
        candidates.push(t);
    }
    candidates.extend(["xdg-terminal-exec", "kitty", "foot", "alacritty", "wezterm", "ghostty", "konsole", "gnome-terminal", "xterm"].iter().map(|s| s.to_string()));
    for c in candidates {
        let r = Command::new(&c).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
        if let Ok(mut child) = r {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            return;
        }
    }
    log::error!("no terminal emulator found");
}

/// Terminal emulators tried for Quick Actions that run in a terminal, with the arguments that
/// make each run the command that follows (in this order after `$TERMINAL`).
const TERMINALS: [(&str, &[&str]); 11] = [
    ("xdg-terminal-exec", &[]),
    ("kitty", &[]),
    ("foot", &[]),
    ("alacritty", &["-e"]),
    ("wezterm", &["start", "--"]),
    ("ghostty", &["-e"]),
    ("konsole", &["-e"]),
    ("gnome-terminal", &["--"]),
    ("ptyxis", &["--"]),
    ("xfce4-terminal", &["-x"]),
    ("xterm", &["-e"]),
];

/// The command a program is appended to so it runs in a new terminal window: `$TERMINAL -e`,
/// else the first installed of [`TERMINALS`]. None when no terminal is installed. Blocking (it
/// searches `$PATH`): call it on a worker.
pub fn terminal_command() -> Option<Vec<std::ffi::OsString>> {
    if let Ok(t) = std::env::var("TERMINAL")
        && !t.trim().is_empty()
        && desktop::xdg::find_executable(t.trim()).is_some()
    {
        return Some(vec![t.trim().into(), "-e".into()]);
    }
    TERMINALS.iter().find(|(t, _)| desktop::xdg::find_executable(t).is_some()).map(|(t, pre)| std::iter::once(*t).chain(pre.iter().copied()).map(Into::into).collect())
}

/// Display name of the default application for an entry's type (from `xdg-mime`), cached per
/// MIME type. Returns None when no handler is registered.
pub fn default_app_name(e: &fsx::Entry) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::Mutex;
    static CACHE: Mutex<Option<HashMap<String, Option<String>>>> = Mutex::new(None);
    let mime = e.mime.to_string();
    let mut g = CACHE.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(&mime) {
        return v.clone();
    }
    let v = Command::new("xdg-mime")
        .args(["query", "default", &mime])
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .and_then(|id| desktop_entry_name(&id));
    map.insert(mime, v.clone());
    v
}

/// `Name=` of a desktop entry id, searched in the XDG data dirs.
fn desktop_entry_name(id: &str) -> Option<String> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(h) = std::env::var_os("XDG_DATA_HOME").map(std::path::PathBuf::from).or_else(|| crate::model::home_dir().map(|h| h.join(".local/share"))) {
        dirs.push(h);
    }
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(std::path::PathBuf::from));
    for d in dirs {
        let p = d.join("applications").join(id);
        if let Ok(s) = std::fs::read_to_string(&p) {
            let mut in_main = false;
            for line in s.lines() {
                let l = line.trim();
                if l.starts_with('[') {
                    in_main = l == "[Desktop Entry]";
                } else if in_main && let Some(v) = l.strip_prefix("Name=") {
                    return Some(v.to_string());
                }
            }
        }
    }
    None
}

static MAIL: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();

pub fn detect_mail() {
    if let Some(exe) = desktop::xdg::find_executable("xdg-email").filter(|p| p.is_absolute()) {
        let _ = MAIL.set(exe);
    }
}

pub fn mail_available() -> bool {
    MAIL.get().is_some()
}

/// Compose an email with `paths` attached (xdg-email hands it to the user's mail client).
pub fn share_by_email(paths: &[std::path::PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let Some(exe) = MAIL.get() else {
        return Err("No mail application is set up (xdg-email isn’t installed).".into());
    };
    let mut c = Command::new(exe);
    for p in paths {
        c.arg("--attach").arg(p);
    }
    match c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("The mail application couldn’t be started: {e}")),
    }
}

/// Open a web address (a release page) with the user's browser via xdg-open. Only `https://`
/// addresses are passed on.
pub fn open_url(url: &str) {
    if !url.starts_with("https://") {
        log::warn!("not opening non-https address");
        return;
    }
    match Command::new("xdg-open").arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
        Err(e) => log::error!("cannot open {url}: {e}"),
    }
}
