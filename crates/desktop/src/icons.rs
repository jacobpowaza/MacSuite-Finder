//! Icon lookup following the freedesktop Icon Theme Specification.
//!
//! [`IconTheme::lookup`] returns the path of the best PNG or SVG for an icon name at a size and
//! scale, searching the current theme, the themes it inherits from, `hicolor`, and finally the
//! `pixmaps` directories. Theme metadata and directory listings are read lazily on first use and
//! cached, as are lookup results, so the first lookups do blocking filesystem I/O and later ones
//! are in-memory. [`IconTheme::from_env`] reads desktop configuration and may run `gsettings`
//! (bounded by a short timeout); create the theme on a worker thread.

use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;

use crate::keyfile::KeyFile;
use crate::xdg::XdgDirs;

/// Extensions returned by lookups, in the specification's preference order (XPM is not
/// supported by the renderer and is skipped).
const EXTENSIONS: &[&str] = &["png", "svg"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DirType {
    Fixed,
    Scalable,
    Threshold,
}

#[derive(Debug, Clone)]
struct ThemeDir {
    subdir: String,
    size: u32,
    scale: u32,
    min_size: u32,
    max_size: u32,
    threshold: u32,
    kind: DirType,
}

impl ThemeDir {
    /// `DirectoryMatchesSize` from the specification.
    fn matches(&self, size: u32, scale: u32) -> bool {
        if self.scale != scale {
            return false;
        }
        match self.kind {
            DirType::Fixed => self.size == size,
            DirType::Scalable => self.min_size <= size && size <= self.max_size,
            DirType::Threshold => self.size.saturating_sub(self.threshold) <= size && size <= self.size + self.threshold,
        }
    }

    /// `DirectorySizeDistance` from the specification.
    fn distance(&self, size: u32, scale: u32) -> u32 {
        let (s, ss) = (size * scale, self.size * self.scale);
        let d = |a: u32, b: u32| a.abs_diff(b);
        match self.kind {
            DirType::Fixed => d(ss, s),
            DirType::Scalable => (self.min_size * self.scale).saturating_sub(s) + s.saturating_sub(self.max_size * self.scale),
            // The specification's formula for threshold directories is self-inconsistent; like
            // GTK, measure from the nominal size once outside the threshold.
            DirType::Threshold => {
                if self.matches(size, scale) {
                    0
                } else {
                    d(ss, s)
                }
            }
        }
    }
}

#[derive(Debug)]
struct Theme {
    /// `<base>/<name>` directories that exist, in base-directory order.
    roots: Vec<PathBuf>,
    dirs: Vec<ThemeDir>,
    inherits: Vec<String>,
}

fn parse_theme(roots: Vec<PathBuf>, index: &KeyFile) -> Theme {
    let mut dirs = Vec::new();
    let mut inherits = Vec::new();
    if let Some(g) = index.group("Icon Theme") {
        inherits = g.comma_list("Inherits");
        let mut names = g.comma_list("Directories");
        for s in g.comma_list("ScaledDirectories") {
            if !names.contains(&s) {
                names.push(s);
            }
        }
        for sub in names {
            let Some(dg) = index.group(&sub) else { continue };
            let Some(size) = dg.int("Size").filter(|s| *s > 0).map(|s| s as u32) else { continue };
            let kind = match dg.string("Type").as_deref() {
                Some("Fixed") => DirType::Fixed,
                Some("Scalable") => DirType::Scalable,
                _ => DirType::Threshold,
            };
            dirs.push(ThemeDir {
                subdir: sub,
                size,
                scale: dg.int("Scale").filter(|s| *s > 0).map(|s| s as u32).unwrap_or(1),
                min_size: dg.int("MinSize").map(|s| s as u32).unwrap_or(size),
                max_size: dg.int("MaxSize").map(|s| s as u32).unwrap_or(size),
                threshold: dg.int("Threshold").map(|s| s as u32).unwrap_or(2),
                kind,
            });
        }
    }
    Theme { roots, dirs, inherits }
}

#[derive(Default)]
struct Caches {
    themes: HashMap<String, Option<Arc<Theme>>>,
    listings: HashMap<PathBuf, Arc<HashSet<OsString>>>,
    results: HashMap<(String, u32, u32), Option<PathBuf>>,
}

/// An icon theme with its inheritance chain. Thread-safe; share it behind an `Arc`.
pub struct IconTheme {
    name: String,
    base_dirs: Vec<PathBuf>,
    pixmap_dirs: Vec<PathBuf>,
    caches: Mutex<Caches>,
}

impl std::fmt::Debug for IconTheme {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IconTheme").field("name", &self.name).field("base_dirs", &self.base_dirs).finish()
    }
}

/// Icon base directories: `~/.icons`, then `<data dir>/icons` for every data directory.
pub fn base_dirs(xdg: &XdgDirs) -> Vec<PathBuf> {
    let mut v = vec![xdg.home.join(".icons")];
    v.extend(xdg.all_data_dirs().into_iter().map(|d| d.join("icons")));
    v
}

fn strip_quotes(s: &str) -> String {
    s.trim().trim_matches(|c| c == '\'' || c == '"').to_string()
}

fn gtk_settings_theme(xdg: &XdgDirs) -> Option<String> {
    for v in ["gtk-4.0", "gtk-3.0"] {
        if let Ok(kf) = KeyFile::load(&xdg.config_home.join(v).join("settings.ini"))
            && let Some(t) = kf.group("Settings").and_then(|g| g.string("gtk-icon-theme-name")).map(|s| strip_quotes(&s)).filter(|s| !s.is_empty())
        {
            return Some(t);
        }
    }
    let rc = std::fs::read_to_string(xdg.home.join(".gtkrc-2.0")).ok()?;
    rc.lines().find_map(|l| {
        let (k, v) = l.split_once('=')?;
        (k.trim() == "gtk-icon-theme-name").then(|| strip_quotes(v)).filter(|s| !s.is_empty())
    })
}

fn kde_theme(xdg: &XdgDirs) -> Option<String> {
    let kf = KeyFile::load(&xdg.config_home.join("kdeglobals")).ok()?;
    kf.group("Icons").and_then(|g| g.string("Theme")).filter(|s| !s.is_empty())
}

fn gsettings_theme(schema: &str) -> Option<String> {
    let out = crate::process::capture("gsettings", &["get", schema, "icon-theme"], Duration::from_secs(2))?;
    Some(strip_quotes(&out)).filter(|s| !s.is_empty())
}

/// Detect the user's icon theme name from the desktop's configuration (blocking; may run
/// `gsettings`/`xfconf-query`). The order depends on `$XDG_CURRENT_DESKTOP`: KDE reads
/// `kdeglobals`, GNOME-family desktops ask `gsettings`, others read GTK's `settings.ini`
/// first; every other source is then tried in turn.
pub fn detect_theme_name(xdg: &XdgDirs) -> Option<String> {
    let desktop = xdg.current_desktops.first().map(|d| d.to_ascii_uppercase()).unwrap_or_default();
    let gnome = || gsettings_theme("org.gnome.desktop.interface");
    match desktop.as_str() {
        "KDE" => kde_theme(xdg).or_else(|| gtk_settings_theme(xdg)),
        "GNOME" | "UNITY" | "BUDGIE" | "PANTHEON" | "UBUNTU" => gnome().or_else(|| gtk_settings_theme(xdg)),
        "X-CINNAMON" | "CINNAMON" => gsettings_theme("org.cinnamon.desktop.interface").or_else(gnome),
        "MATE" => gsettings_theme("org.mate.interface").or_else(gnome),
        "XFCE" => crate::process::capture("xfconf-query", &["-c", "xsettings", "-p", "/Net/IconThemeName"], Duration::from_secs(2))
            .filter(|s| !s.is_empty())
            .or_else(|| gtk_settings_theme(xdg)),
        _ => None,
    }
    .or_else(|| gtk_settings_theme(xdg))
    .or_else(gnome)
    .or_else(|| kde_theme(xdg))
}

impl IconTheme {
    /// A theme by name using the icon directories of `xdg` (no I/O until the first lookup).
    pub fn new(xdg: &XdgDirs, theme: &str) -> IconTheme {
        IconTheme {
            name: theme.to_string(),
            base_dirs: base_dirs(xdg),
            pixmap_dirs: xdg.all_data_dirs().into_iter().map(|d| d.join("pixmaps")).collect(),
            caches: Mutex::new(Caches::default()),
        }
    }

    /// The user's current theme ([`detect_theme_name`]); when nothing is configured, `Adwaita`
    /// if installed, else `hicolor`. Blocking.
    pub fn from_env() -> IconTheme {
        let xdg = XdgDirs::from_env();
        let name = detect_theme_name(&xdg).unwrap_or_else(|| {
            let installed = |n: &str| base_dirs(&xdg).iter().any(|b| b.join(n).join("index.theme").is_file());
            if installed("Adwaita") { "Adwaita".into() } else { "hicolor".into() }
        });
        IconTheme::new(&xdg, &name)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Forget cached results and listings (after icons were installed or the theme changed).
    pub fn clear_cache(&self) {
        *self.caches.lock() = Caches::default();
    }

    fn theme(&self, name: &str) -> Option<Arc<Theme>> {
        if let Some(t) = self.caches.lock().themes.get(name) {
            return t.clone();
        }
        let roots: Vec<PathBuf> = self.base_dirs.iter().map(|b| b.join(name)).filter(|p| p.is_dir()).collect();
        let theme = roots.iter().find_map(|r| KeyFile::load(&r.join("index.theme")).ok()).map(|kf| Arc::new(parse_theme(roots.clone(), &kf)));
        self.caches.lock().themes.insert(name.to_string(), theme.clone());
        theme
    }

    fn listing(&self, dir: &Path) -> Arc<HashSet<OsString>> {
        if let Some(l) = self.caches.lock().listings.get(dir) {
            return l.clone();
        }
        let set: HashSet<OsString> = std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        let set = Arc::new(set);
        self.caches.lock().listings.insert(dir.to_path_buf(), set.clone());
        set
    }

    fn find_in_dir(&self, dir: &Path, icon: &str) -> Option<PathBuf> {
        let listing = self.listing(dir);
        EXTENSIONS.iter().map(|ext| format!("{icon}.{ext}")).find(|f| listing.contains(std::ffi::OsStr::new(f))).map(|f| dir.join(f))
    }

    /// `LookupIcon` from the specification for one theme.
    fn lookup_in_theme(&self, theme: &Theme, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        for d in theme.dirs.iter().filter(|d| d.matches(size, scale)) {
            for root in &theme.roots {
                if let Some(p) = self.find_in_dir(&root.join(&d.subdir), icon) {
                    return Some(p);
                }
            }
        }
        let mut best: Option<(u32, PathBuf)> = None;
        for d in &theme.dirs {
            let dist = d.distance(size, scale);
            if best.as_ref().is_some_and(|(b, _)| dist >= *b) {
                continue;
            }
            for root in &theme.roots {
                if let Some(p) = self.find_in_dir(&root.join(&d.subdir), icon) {
                    best = Some((dist, p));
                    break;
                }
            }
        }
        best.map(|(_, p)| p)
    }

    /// The theme followed by its inherited themes (depth first, no repeats), then `hicolor`.
    fn chain(&self) -> Vec<Arc<Theme>> {
        let mut out: Vec<Arc<Theme>> = Vec::new();
        let mut seen = HashSet::new();
        let mut stack = vec![self.name.clone()];
        while let Some(n) = stack.pop() {
            if n == "hicolor" || !seen.insert(n.clone()) || out.len() > 32 {
                continue;
            }
            if let Some(t) = self.theme(&n) {
                stack.extend(t.inherits.iter().rev().cloned());
                out.push(t);
            }
        }
        if let Some(h) = self.theme("hicolor") {
            out.push(h);
        }
        out
    }

    /// The best file for `icon` at `size` logical pixels and integer `scale`. Absolute paths are
    /// returned as-is if they exist. Cached; the first lookup reads the filesystem.
    pub fn lookup(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        if icon.is_empty() {
            return None;
        }
        if icon.starts_with('/') {
            let p = PathBuf::from(icon);
            return p.is_file().then_some(p);
        }
        let key = (icon.to_string(), size, scale.max(1));
        if let Some(r) = self.caches.lock().results.get(&key) {
            return r.clone();
        }
        let scale = scale.max(1);
        let found = self
            .chain()
            .iter()
            .find_map(|t| self.lookup_in_theme(t, icon, size, scale))
            .or_else(|| self.base_dirs.iter().chain(self.pixmap_dirs.iter()).find_map(|d| self.find_in_dir(d, icon)));
        self.caches.lock().results.insert(key, found.clone());
        found
    }

    /// The first name of `names` that resolves.
    pub fn lookup_first(&self, names: &[&str], size: u32, scale: u32) -> Option<PathBuf> {
        names.iter().find_map(|n| self.lookup(n, size, scale))
    }

    /// Like [`IconTheme::lookup`], then GTK-style fallbacks that drop `-suffix` parts
    /// (`text-x-python` → `text-x` → `text`).
    pub fn lookup_with_fallbacks(&self, icon: &str, size: u32, scale: u32) -> Option<PathBuf> {
        let mut name = icon;
        loop {
            if let Some(p) = self.lookup(name, size, scale) {
                return Some(p);
            }
            match name.rfind('-') {
                Some(i) if i > 0 => name = &name[..i],
                _ => return None,
            }
        }
    }

    /// Icon names for a MIME type, most specific first: `type-subtype`, the shared-mime-info
    /// generic icon, `type-x-generic`.
    pub fn mime_icon_names(mime: &str) -> Vec<String> {
        let db = fsx::mime::MimeDb::get();
        let m = db.unalias(mime);
        let mut v = vec![m.replace('/', "-")];
        if let Some(g) = db.generic_icon(m) {
            v.push(g.to_string());
        }
        if let Some((media, _)) = m.split_once('/') {
            v.push(format!("{media}-x-generic"));
        }
        if m == "inode/directory" {
            v.insert(0, "folder".into());
        }
        v.push("text-x-generic".into());
        let mut seen = HashSet::new();
        v.retain(|n| seen.insert(n.clone()));
        v
    }

    /// The icon for a MIME type.
    pub fn lookup_mime(&self, mime: &str, size: u32, scale: u32) -> Option<PathBuf> {
        Self::mime_icon_names(mime).iter().find_map(|n| self.lookup(n, size, scale))
    }

    /// The icon of an application (its `Icon` key), falling back to `application-x-executable`.
    pub fn lookup_app(&self, app: &crate::apps::AppInfo, size: u32, scale: u32) -> Option<PathBuf> {
        app.icon.as_deref().and_then(|i| self.lookup(i, size, scale)).or_else(|| self.lookup("application-x-executable", size, scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    fn setup() -> (tempfile::TempDir, XdgDirs) {
        let t = tempfile::tempdir().unwrap();
        let x = XdgDirs::rooted_at(t.path());
        let icons = x.data_dirs[0].join("icons");
        let w = |p: &str, s: &str| {
            let f = icons.join(p);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, s).unwrap();
        };
        w("Child/index.theme", "[Icon Theme]\nName=Child\nInherits=Parent\nDirectories=16x16/apps,48x48/apps,48x48@2/apps\nScaledDirectories=48x48@2/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n\n[48x48/apps]\nSize=48\nType=Fixed\n\n[48x48@2/apps]\nSize=48\nScale=2\nType=Fixed\n");
        w("Parent/index.theme", "[Icon Theme]\nName=Parent\nDirectories=scalable/apps\n\n[scalable/apps]\nSize=64\nMinSize=8\nMaxSize=512\nType=Scalable\n");
        w("hicolor/index.theme", "[Icon Theme]\nName=Hicolor\nDirectories=32x32/apps\n\n[32x32/apps]\nSize=32\nType=Threshold\n");
        touch(&icons.join("Child/16x16/apps/editor.png"));
        touch(&icons.join("Child/48x48/apps/editor.png"));
        touch(&icons.join("Child/48x48@2/apps/editor.png"));
        touch(&icons.join("Parent/scalable/apps/editor.svg"));
        touch(&icons.join("Parent/scalable/apps/viewer.svg"));
        touch(&icons.join("hicolor/32x32/apps/legacy.png"));
        touch(&x.data_dirs[0].join("pixmaps/oldapp.png"));
        // A user override in ~/.icons for the same theme.
        touch(&x.home.join(".icons/Child/48x48/apps/viewer.png"));
        (t, x)
    }

    #[test]
    fn lookup_follows_spec() {
        let (_t, x) = setup();
        let th = IconTheme::new(&x, "Child");
        let s = |p: Option<PathBuf>| p.map(|p| p.strip_prefix(_t.path()).unwrap().to_string_lossy().into_owned());
        assert_eq!(s(th.lookup("editor", 16, 1)).unwrap(), "sysdata/icons/Child/16x16/apps/editor.png");
        assert_eq!(s(th.lookup("editor", 48, 2)).unwrap(), "sysdata/icons/Child/48x48@2/apps/editor.png");
        // No exact size in Child: closest by distance (48 is closer to 40 than 16).
        assert_eq!(s(th.lookup("editor", 40, 1)).unwrap(), "sysdata/icons/Child/48x48/apps/editor.png");
        // ~/.icons root of the same theme is searched too and comes first.
        assert_eq!(s(th.lookup("viewer", 48, 1)).unwrap(), "home/.icons/Child/48x48/apps/viewer.png");
        // Inherited theme, then hicolor, then pixmaps.
        assert_eq!(s(th.lookup("viewer", 128, 1)).unwrap(), "home/.icons/Child/48x48/apps/viewer.png");
        assert_eq!(s(th.lookup("legacy", 32, 1)).unwrap(), "sysdata/icons/hicolor/32x32/apps/legacy.png");
        assert_eq!(s(th.lookup("oldapp", 32, 1)).unwrap(), "sysdata/pixmaps/oldapp.png");
        assert_eq!(th.lookup("nothing", 32, 1), None);
        assert_eq!(s(th.lookup_with_fallbacks("viewer-symbolic-extra", 64, 1)).unwrap(), "home/.icons/Child/48x48/apps/viewer.png");
        assert_eq!(s(th.lookup_first(&["nope", "editor"], 16, 1)).unwrap(), "sysdata/icons/Child/16x16/apps/editor.png");
    }

    #[test]
    fn sizes() {
        let d = ThemeDir { subdir: String::new(), size: 32, scale: 1, min_size: 32, max_size: 32, threshold: 2, kind: DirType::Threshold };
        assert!(d.matches(30, 1) && d.matches(34, 1) && !d.matches(35, 1) && !d.matches(32, 2));
        let s = ThemeDir { kind: DirType::Scalable, min_size: 8, max_size: 512, ..d.clone() };
        assert!(s.matches(256, 1));
        assert_eq!(s.distance(600, 1), 88);
        assert_eq!(s.distance(100, 1), 0);
    }

    #[test]
    fn detects_configured_theme() {
        let (_t, mut x) = setup();
        std::fs::create_dir_all(x.config_home.join("gtk-3.0")).unwrap();
        std::fs::write(x.config_home.join("gtk-3.0/settings.ini"), "[Settings]\ngtk-icon-theme-name=Papirus-Dark\n").unwrap();
        std::fs::write(x.config_home.join("kdeglobals"), "[Icons]\nTheme=breeze-dark\n").unwrap();
        x.current_desktops = vec!["KDE".into()];
        assert_eq!(detect_theme_name(&x).as_deref(), Some("breeze-dark"));
        x.current_desktops = vec!["Hyprland".into()];
        assert_eq!(detect_theme_name(&x).as_deref(), Some("Papirus-Dark"));
    }

    #[test]
    fn mime_names() {
        let n = IconTheme::mime_icon_names("image/png");
        assert_eq!(n[0], "image-png");
        assert!(n.contains(&"image-x-generic".to_string()));
        assert_eq!(IconTheme::mime_icon_names("inode/directory")[0], "folder");
    }
}
