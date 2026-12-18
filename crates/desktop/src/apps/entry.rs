//! Desktop entries (`.desktop` files) as [`AppInfo`].

use std::path::{Path, PathBuf};

use crate::error::{Error, ErrorKind, Result};
use crate::keyfile::{Group, KeyFile, Locale};

/// The `Type` key of a desktop entry.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum EntryType {
    Application,
    Link,
    Directory,
    Other(String),
}

/// An additional application action (`Actions=` / `[Desktop Action id]`), e.g. "New Window".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppAction {
    /// The action identifier (the part after `Desktop Action `).
    pub id: String,
    /// Localized name.
    pub name: String,
    pub icon: Option<String>,
    /// Command line; may be absent for D-Bus activatable applications.
    pub exec: Option<String>,
}

/// A parsed desktop entry. All strings are already localized for the [`Locale`] it was loaded
/// with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// Desktop file ID (e.g. `org.gnome.TextEditor.desktop`; subdirectories become `-`).
    pub id: String,
    /// Location of the `.desktop` file.
    pub path: PathBuf,
    pub entry_type: EntryType,
    /// Localized `Name`.
    pub name: String,
    pub generic_name: Option<String>,
    pub comment: Option<String>,
    /// `Icon`: a theme icon name or an absolute path (see [`crate::icons`]).
    pub icon: Option<String>,
    pub exec: Option<String>,
    pub try_exec: Option<String>,
    /// `Path`: working directory for the program.
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    pub dbus_activatable: bool,
    pub no_display: bool,
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub mime_types: Vec<String>,
    pub categories: Vec<String>,
    /// Localized search keywords.
    pub keywords: Vec<String>,
    pub actions: Vec<AppAction>,
    pub startup_notify: bool,
    pub startup_wm_class: Option<String>,
    /// `URL` of a `Type=Link` entry.
    pub url: Option<String>,
    /// `X-Flatpak` application id, when the entry was exported by Flatpak.
    pub flatpak_id: Option<String>,
}

impl AppInfo {
    /// Parse desktop entry text. `id` is the desktop file ID, `path` where it was read from.
    ///
    /// Fails if there is no `[Desktop Entry]` group, no `Name`/`Type`, or an application has
    /// neither `Exec` nor `DBusActivatable=true`.
    pub fn parse(id: &str, path: &Path, text: &str, locale: &Locale) -> Result<AppInfo> {
        let kf = KeyFile::parse(text);
        Self::from_keyfile(id, path, &kf, locale)
    }

    /// Read and parse a desktop file (blocking I/O).
    pub fn load(id: &str, path: &Path, locale: &Locale) -> Result<AppInfo> {
        let kf = KeyFile::load(path).map_err(|e| Error::io(&e, path))?;
        Self::from_keyfile(id, path, &kf, locale)
    }

    fn from_keyfile(id: &str, path: &Path, kf: &KeyFile, locale: &Locale) -> Result<AppInfo> {
        let bad = |what: &str| Error::new(ErrorKind::Parse, format!("The application file “{}” is damaged ({what}).", crate::uri::display_name(path)));
        let g = kf.group("Desktop Entry").ok_or_else(|| bad("missing [Desktop Entry] group"))?;
        let hidden = g.flag("Hidden");
        let entry_type = match g.string("Type").as_deref() {
            Some("Application") => EntryType::Application,
            Some("Link") => EntryType::Link,
            Some("Directory") => EntryType::Directory,
            Some(o) => EntryType::Other(o.to_string()),
            // A Hidden entry only exists to mask another one; it need not be complete.
            None if hidden => EntryType::Application,
            None => return Err(bad("missing Type")),
        };
        let name = match g.locale_string("Name", locale).filter(|s| !s.is_empty()) {
            Some(n) => n,
            None if hidden => id.trim_end_matches(".desktop").to_string(),
            None => return Err(bad("missing Name")),
        };
        let opt = |k: &str| g.string(k).filter(|s| !s.is_empty());
        let lopt = |k: &str| g.locale_string(k, locale).filter(|s| !s.is_empty());
        let exec = opt("Exec");
        let dbus_activatable = g.flag("DBusActivatable");
        if entry_type == EntryType::Application && exec.is_none() && !dbus_activatable && !hidden {
            return Err(bad("missing Exec"));
        }
        let actions = g
            .list("Actions")
            .into_iter()
            .filter_map(|aid| {
                let ag: &Group = kf.group(&format!("Desktop Action {aid}"))?;
                Some(AppAction {
                    name: ag.locale_string("Name", locale).filter(|s| !s.is_empty())?,
                    icon: ag.locale_string("Icon", locale).filter(|s| !s.is_empty()),
                    exec: ag.string("Exec").filter(|s| !s.is_empty()),
                    id: aid,
                })
            })
            .collect();
        Ok(AppInfo {
            id: id.to_string(),
            path: path.to_path_buf(),
            entry_type,
            name,
            generic_name: lopt("GenericName"),
            comment: lopt("Comment"),
            icon: lopt("Icon"),
            exec,
            try_exec: opt("TryExec"),
            working_dir: opt("Path").map(PathBuf::from),
            terminal: g.flag("Terminal"),
            dbus_activatable,
            no_display: g.flag("NoDisplay"),
            hidden,
            only_show_in: g.list("OnlyShowIn"),
            not_show_in: g.list("NotShowIn"),
            mime_types: g.list("MimeType"),
            categories: g.list("Categories"),
            keywords: g.locale_list("Keywords", locale),
            actions,
            startup_notify: g.flag("StartupNotify"),
            startup_wm_class: opt("StartupWMClass"),
            url: opt("URL"),
            flatpak_id: opt("X-Flatpak"),
        })
    }

    /// `OnlyShowIn` / `NotShowIn` evaluated against the current desktops
    /// (`$XDG_CURRENT_DESKTOP`, compared case-insensitively).
    pub fn shown_in(&self, desktops: &[String]) -> bool {
        let has = |list: &[String]| desktops.iter().any(|d| list.iter().any(|x| x.eq_ignore_ascii_case(d)));
        if !self.only_show_in.is_empty() && !has(&self.only_show_in) {
            return false;
        }
        !has(&self.not_show_in)
    }

    /// Whether the entry belongs in application menus / the Applications folder
    /// (no I/O; availability of the program is checked when the index is loaded).
    pub fn should_show(&self, desktops: &[String]) -> bool {
        self.entry_type == EntryType::Application && !self.hidden && !self.no_display && self.shown_in(desktops)
    }

    /// Whether the program named by `TryExec` (or, failing that, the first word of `Exec`)
    /// exists. Blocking filesystem I/O (`$PATH` search).
    pub fn is_available(&self) -> bool {
        if let Some(t) = &self.try_exec
            && crate::xdg::find_executable(t).is_none()
        {
            return false;
        }
        if self.entry_type != EntryType::Application || self.dbus_activatable {
            return true;
        }
        match self.exec.as_deref().map(super::exec::parse_exec) {
            Some(Ok(argv)) => argv.first().is_some_and(|p| crate::xdg::find_executable(p).is_some()),
            _ => false,
        }
    }

    /// Whether the entry lists `mime` in `MimeType` (exact match after alias resolution).
    pub fn handles(&self, mime: &str) -> bool {
        let db = fsx::mime::MimeDb::get();
        let m = db.unalias(mime);
        self.mime_types.iter().any(|t| t == mime || db.unalias(t) == m)
    }

    /// The well-known D-Bus name of a `DBusActivatable` application: the desktop file ID
    /// without `.desktop`, if that is a valid bus name.
    pub fn dbus_name(&self) -> Option<String> {
        let name = self.id.strip_suffix(".desktop")?;
        let valid = name.len() <= 255
            && name.contains('.')
            && name.split('.').all(|el| {
                !el.is_empty() && !el.as_bytes()[0].is_ascii_digit() && el.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            });
        valid.then(|| name.to_string())
    }

    /// The object path of a `DBusActivatable` application (`/org/example/App`).
    pub fn dbus_object_path(&self) -> Option<String> {
        let name = self.dbus_name()?;
        Some(format!("/{}", name.replace('.', "/").replace('-', "_")))
    }

    /// A short, user-visible description: `GenericName`, else `Comment`.
    pub fn description(&self) -> Option<&str> {
        self.generic_name.as_deref().or(self.comment.as_deref())
    }
}

/// The desktop file ID of `file` found under the `applications` directory `base`:
/// the relative path with `/` replaced by `-`.
pub fn desktop_file_id(base: &Path, file: &Path) -> Option<String> {
    let rel = file.strip_prefix(base).ok()?;
    let s = rel.to_str()?;
    s.ends_with(".desktop").then(|| s.replace('/', "-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "[Desktop Entry]\nType=Application\nName=Text Editor\nName[pl]=Edytor tekstu\nGenericName=Editor\n\
        Exec=gnome-text-editor %U\nIcon=org.gnome.TextEditor\nMimeType=text/plain;text/x-python;\nCategories=GNOME;Utility;\n\
        OnlyShowIn=GNOME;Unity;\nDBusActivatable=true\nActions=new-window;missing;\nKeywords=text;plain;\n\n\
        [Desktop Action new-window]\nName=New Window\nName[pl]=Nowe okno\nExec=gnome-text-editor --new-window\n";

    #[test]
    fn parses_application() {
        let a = AppInfo::parse("org.gnome.TextEditor.desktop", Path::new("/x/org.gnome.TextEditor.desktop"), SAMPLE, &Locale::parse("pl_PL.UTF-8")).unwrap();
        assert_eq!(a.name, "Edytor tekstu");
        assert_eq!(a.generic_name.as_deref(), Some("Editor"));
        assert_eq!(a.mime_types, vec!["text/plain", "text/x-python"]);
        assert!(a.dbus_activatable);
        assert_eq!(a.actions.len(), 1);
        assert_eq!(a.actions[0].name, "Nowe okno");
        assert_eq!(a.dbus_name().as_deref(), Some("org.gnome.TextEditor"));
        assert_eq!(a.dbus_object_path().as_deref(), Some("/org/gnome/TextEditor"));
        assert!(a.shown_in(&["GNOME".into()]));
        assert!(a.shown_in(&["gnome".into()]));
        assert!(!a.shown_in(&["KDE".into()]));
        assert!(!a.should_show(&[]));
    }

    #[test]
    fn rejects_incomplete() {
        let p = Path::new("/x/a.desktop");
        assert!(AppInfo::parse("a.desktop", p, "[Desktop Entry]\nName=A\nType=Application\n", &Locale::default()).is_err());
        assert!(AppInfo::parse("a.desktop", p, "[Other]\nName=A\n", &Locale::default()).is_err());
        let hidden = AppInfo::parse("a.desktop", p, "[Desktop Entry]\nHidden=true\n", &Locale::default()).unwrap();
        assert!(hidden.hidden);
        let not_show = AppInfo::parse("a.desktop", p, "[Desktop Entry]\nName=A\nType=Application\nExec=a\nNotShowIn=KDE;\n", &Locale::default()).unwrap();
        assert!(not_show.shown_in(&["GNOME".into()]));
        assert!(!not_show.shown_in(&["X-Cinnamon".into(), "KDE".into()]));
        assert_eq!(not_show.dbus_name(), None);
    }

    #[test]
    fn ids() {
        assert_eq!(desktop_file_id(Path::new("/usr/share/applications"), Path::new("/usr/share/applications/kde4/kate.desktop")).as_deref(), Some("kde4-kate.desktop"));
        assert_eq!(desktop_file_id(Path::new("/a"), Path::new("/a/x.txt")), None);
    }
}
