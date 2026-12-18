//! The Quick Action model shared by every source: what an action is, when it applies and what
//! the menu was opened on.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use crate::conditions::Conditions;
use crate::template::CommandTemplate;

/// Where an action was discovered.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Source {
    /// Settings ▸ Actions (the app's own `CustomAction` list).
    Own,
    /// `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/extension.toml`; the payload is `<id>`.
    Extension(String),
    /// `$XDG_DATA_HOME/nautilus/scripts`.
    Nautilus,
    /// `$XDG_CONFIG_HOME/Thunar/uca.xml`.
    Thunar,
    /// `kio/servicemenus/*.desktop` in `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`.
    Dolphin,
}

impl Source {
    /// The Settings ▸ Actions section the source is listed under.
    pub fn section(&self) -> &'static str {
        match self {
            Source::Own => "My Actions",
            Source::Extension(_) => "Extensions",
            Source::Nautilus | Source::Thunar | Source::Dolphin => "From Other File Managers",
        }
    }

    /// A short label for the source ("Nautilus", "Thunar", …).
    pub fn label(&self) -> &str {
        match self {
            Source::Own => "My Actions",
            Source::Extension(id) => id,
            Source::Nautilus => "Nautilus",
            Source::Thunar => "Thunar",
            Source::Dolphin => "Dolphin",
        }
    }
}

/// An action's icon.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum Icon {
    #[default]
    None,
    /// One of the app's symbols (`ui` symbol name, e.g. `"photo"`).
    Symbol(String),
    /// A freedesktop icon-theme name (e.g. `"image-x-generic"`).
    Themed(String),
    /// An image file (absolute path).
    Image(PathBuf),
    /// The icon of an installed application, by desktop file id (`"org.gnome.gedit.desktop"`).
    App(String),
}

impl Icon {
    /// Interpret an icon string from an icon-theme based format (Thunar, Dolphin): absolute paths
    /// are image files, anything else is a theme name.
    pub(crate) fn from_theme_or_path(s: &str) -> Icon {
        let s = s.trim();
        if s.is_empty() {
            Icon::None
        } else if s.starts_with('/') {
            Icon::Image(PathBuf::from(s))
        } else {
            Icon::Themed(s.to_string())
        }
    }

    /// Interpret an icon string of an extension or of a Settings ▸ Actions item:
    /// `symbol:<name>`, `app:<desktop id>`, `theme:<name>`, a path (relative paths resolve
    /// against `base`), or a bare icon-theme name.
    pub(crate) fn from_spec(s: &str, base: Option<&Path>) -> Icon {
        let s = s.trim();
        if s.is_empty() {
            return Icon::None;
        }
        if let Some(n) = s.strip_prefix("symbol:") {
            return Icon::Symbol(n.to_string());
        }
        if let Some(n) = s.strip_prefix("app:") {
            return Icon::App(n.to_string());
        }
        if let Some(n) = s.strip_prefix("theme:") {
            return Icon::Themed(n.to_string());
        }
        let looks_like_file = s.contains('/') || [".png", ".svg", ".jpg", ".jpeg", ".xpm", ".ico", ".webp"].iter().any(|e| s.to_ascii_lowercase().ends_with(e));
        if looks_like_file {
            let p = expand_tilde(s);
            return Icon::Image(match base {
                Some(b) if p.is_relative() => b.join(p),
                _ => p,
            });
        }
        Icon::Themed(s.to_string())
    }
}

/// Expand a leading `~/` with `$HOME`.
pub(crate) fn expand_tilde(s: &str) -> PathBuf {
    if (s == "~" || s.starts_with("~/"))
        && let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let mut p = PathBuf::from(home);
            if s.len() > 2 {
                p.push(&s[2..]);
            }
            return p;
        }
    PathBuf::from(s)
}

/// What an action runs.
#[derive(Clone, Debug)]
pub enum Exec {
    /// A command line or argv template with placeholders (own extensions, Settings ▸ Actions,
    /// Thunar, Dolphin).
    Command(CommandTemplate),
    /// A Nautilus script, run the way Nautilus runs it (see `README.md`).
    NautilusScript(PathBuf),
}

impl Exec {
    /// The command as written in its source (for Settings and error details).
    pub fn display(&self) -> String {
        match self {
            Exec::Command(t) => t.source().to_string(),
            Exec::NautilusScript(p) => p.display().to_string(),
        }
    }

    /// Whether running it goes through `/bin/sh -c` (always with the selection passed as
    /// positional parameters, never pasted into the script).
    pub fn uses_shell(&self) -> bool {
        match self {
            Exec::Command(t) => t.uses_shell(),
            Exec::NautilusScript(_) => false,
        }
    }
}

/// One Quick Action.
#[derive(Clone, Debug)]
pub struct Action {
    /// Stable, unique id: `own:<n>`, `ext:<extension>/<action>`, `nautilus:<relative path>`,
    /// `thunar:<unique-id>`, `dolphin:<file name>#<action>`. Use it for enable switches.
    pub id: String,
    pub name: String,
    /// Tooltip / Settings subtitle (Thunar `description`, extension `description`).
    pub description: String,
    pub icon: Icon,
    pub source: Source,
    /// Submenu path below "Quick Actions" (empty = directly in it).
    pub submenu: Vec<String>,
    /// Also show inline in the context menu, above the Quick Actions submenu.
    pub show_in_menu: bool,
    pub conditions: Conditions,
    pub exec: Exec,
    /// Run inside a terminal window (through the caller's terminal launcher).
    pub terminal: bool,
    /// Enabled in Settings ▸ Actions. Disabled actions are listed but never offered.
    pub enabled: bool,
    /// The file the action was read from (None for Settings ▸ Actions items).
    pub origin: Option<PathBuf>,
}

/// A selected item.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Item {
    pub path: PathBuf,
    pub is_dir: bool,
    /// The item's MIME type as the app already knows it (this crate never sniffs content).
    /// Folders are `inode/directory`.
    pub mime: String,
    /// Optional: every MIME type `mime` is a subclass of (e.g. from `fsx::mime`), used for
    /// inheritance in MIME conditions. `text/*` ⊂ `text/plain` and files ⊂
    /// `application/octet-stream` are applied without it.
    pub mime_parents: Vec<String>,
    /// Display name (normally the file name).
    pub name: String,
}

impl Item {
    /// An item whose name is its file name.
    pub fn new(path: impl Into<PathBuf>, is_dir: bool, mime: impl Into<String>) -> Item {
        let path = path.into();
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
        Item { path, is_dir, mime: mime.into(), mime_parents: Vec::new(), name }
    }

    /// The pseudo-item a folder-background menu is matched and run against.
    pub(crate) fn folder(path: &Path) -> Item {
        Item::new(path.to_path_buf(), true, "inode/directory")
    }

    pub(crate) fn file_name(&self) -> &OsStr {
        self.path.file_name().unwrap_or(self.path.as_os_str())
    }
}

/// Window geometry for `NAUTILUS_SCRIPT_WINDOW_GEOMETRY` (logical pixels).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// What a context menu was opened on, plus the facts conditions need. The caller computes the
/// flags (Git repository, volume kind); this crate performs no I/O to match.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Context {
    /// The selection. Empty means the folder background.
    pub items: Vec<Item>,
    /// The folder the window shows.
    pub folder: PathBuf,
    /// The selection (or folder) is inside a Git work tree.
    pub in_git_repo: bool,
    /// The folder is on a network volume (SMB, SFTP, NFS, gvfs, …).
    pub on_remote: bool,
    /// The folder is on a removable volume.
    pub on_removable: bool,
    /// The window's geometry, when known (X11). Wayland has no global position.
    pub window_geometry: Option<Geometry>,
}

impl Context {
    /// A background (no selection) context.
    pub fn background(folder: impl Into<PathBuf>) -> Context {
        Context { folder: folder.into(), ..Default::default() }
    }

    /// A context for `items` selected in `folder`.
    pub fn selection(folder: impl Into<PathBuf>, items: Vec<Item>) -> Context {
        Context { folder: folder.into(), items, ..Default::default() }
    }

    pub fn is_background(&self) -> bool {
        self.items.is_empty()
    }

    /// The items conditions and placeholders apply to: the selection, or the folder itself for
    /// a background menu (as Thunar and Dolphin do).
    pub fn targets(&self) -> std::borrow::Cow<'_, [Item]> {
        if self.items.is_empty() { std::borrow::Cow::Owned(vec![Item::folder(&self.folder)]) } else { std::borrow::Cow::Borrowed(&self.items) }
    }

    /// A hash of everything a `test` command can see; test results are cached per
    /// (action, selection hash).
    pub fn selection_hash(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.hash(&mut h);
        h.finish()
    }
}

/// An item of a source that was skipped, with the reason (also logged at `warn`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub source: Source,
    pub path: PathBuf,
    /// The action inside the file, when the problem concerns one action only.
    pub item: Option<String>,
    pub reason: String,
}

impl Problem {
    pub(crate) fn new(source: Source, path: &Path, item: Option<&str>, reason: impl Into<String>) -> Problem {
        let p = Problem { source, path: path.to_path_buf(), item: item.map(str::to_string), reason: reason.into() };
        match &p.item {
            Some(i) => log::warn!("quick actions: skipped “{}” in {}: {}", i, p.path.display(), p.reason),
            None => log::warn!("quick actions: skipped {}: {}", p.path.display(), p.reason),
        }
        p
    }
}
