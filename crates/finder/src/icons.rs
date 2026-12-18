//! File and folder icons: original SVG artwork (see `assets/icons/README.md`), chosen by MIME
//! category and, for folders, by well-known location (Desktop, Documents, home...).
//!
//! Every icon can be replaced by a file the user supplies (for example Apple's own `.icns` files
//! copied from their Mac); see `icon_overrides.rs`. [`by_name`] and the draw functions honour the
//! overrides.

use std::path::Path;
use std::sync::OnceLock;

use fsx::Entry;
use fsx::mime::Category;
use gfx::Rect;
use ui::Ui;

use crate::icon_overrides::{self, Override};

macro_rules! svg {
    ($name:literal) => {
        include_str!(concat!("../assets/icons/", $name, ".svg"))
    };
}

macro_rules! icon {
    ($name:literal) => {
        Icon::new($name, svg!($name))
    };
}

/// One icon: its bundled artwork and, loaded on first use, the user's override of it.
pub struct Icon {
    pub name: &'static str,
    bundled: &'static str,
    user: OnceLock<Option<&'static Override>>,
}

impl Icon {
    const fn new(name: &'static str, bundled: &'static str) -> Icon {
        Icon { name, bundled, user: OnceLock::new() }
    }

    fn user(&self) -> Option<&'static Override> {
        *self.user.get_or_init(|| icon_overrides::load(self.name))
    }

    /// SVG source: the user's override at its largest size, else the bundled artwork.
    pub fn svg(&self) -> &'static str {
        self.user().map_or(self.bundled, Override::largest)
    }

    /// SVG source for drawing at about `px` device pixels.
    fn svg_for(&self, px: f32) -> &'static str {
        self.user().map_or(self.bundled, |o| o.for_px(px))
    }

    fn draw(&self, ui: &mut Ui, r: Rect, opacity: f32) {
        let px = r.w.max(r.h) * ui.p.scale * ui.p.scene.transform().scale_factor().clamp(1.0, 2.0);
        ui.svg(self.svg_for(px), r, opacity);
    }
}

pub struct FolderIcons {
    pub light: Icon,
    pub dark: Icon,
}

impl FolderIcons {
    fn get(&self, dark: bool) -> &Icon {
        if dark { &self.dark } else { &self.light }
    }
}

static FOLDER: FolderIcons = FolderIcons { light: icon!("folder"), dark: icon!("folder-dark") };
static FOLDER_DESKTOP: FolderIcons = FolderIcons { light: icon!("folder-desktop"), dark: icon!("folder-desktop-dark") };
static FOLDER_DOCUMENTS: FolderIcons = FolderIcons { light: icon!("folder-documents"), dark: icon!("folder-documents-dark") };
static FOLDER_DOWNLOADS: FolderIcons = FolderIcons { light: icon!("folder-downloads"), dark: icon!("folder-downloads-dark") };
static FOLDER_APPLICATIONS: FolderIcons = FolderIcons { light: icon!("folder-applications"), dark: icon!("folder-applications-dark") };
static FOLDER_HOME: FolderIcons = FolderIcons { light: icon!("folder-home"), dark: icon!("folder-home-dark") };
static FOLDER_MUSIC: FolderIcons = FolderIcons { light: icon!("folder-music"), dark: icon!("folder-music-dark") };
static FOLDER_PICTURES: FolderIcons = FolderIcons { light: icon!("folder-pictures"), dark: icon!("folder-pictures-dark") };
static FOLDER_MOVIES: FolderIcons = FolderIcons { light: icon!("folder-movies"), dark: icon!("folder-movies-dark") };
static FOLDER_PUBLIC: FolderIcons = FolderIcons { light: icon!("folder-public"), dark: icon!("folder-public-dark") };

static ICON_APP_GENERIC: Icon = icon!("app-generic");
static ICON_APP: Icon = icon!("app-icon");
static ICON_CAUTION: Icon = icon!("caution");
static ICON_TRASH_EMPTY: Icon = icon!("trash-empty");
static ICON_TRASH_FULL: Icon = icon!("trash-full");
static ICON_DRIVE_INTERNAL: Icon = icon!("drive-internal");
static ICON_DRIVE_EXTERNAL: Icon = icon!("drive-external");
static ICON_DRIVE_USB: Icon = icon!("drive-usb");
static ICON_DRIVE_NETWORK: Icon = icon!("drive-network");
static ICON_DISC: Icon = icon!("disc");
static ICON_COMPUTER: Icon = icon!("computer");
static ICON_NETWORK: Icon = icon!("network");
static ICON_AIRDROP: Icon = icon!("airdrop");
static ICON_ICLOUD: Icon = icon!("icloud");

static DOC_TEXT: Icon = icon!("doc-text");
static DOC_CODE: Icon = icon!("doc-code");
static DOC_IMAGE: Icon = icon!("doc-image");
static DOC_AUDIO: Icon = icon!("doc-audio");
static DOC_VIDEO: Icon = icon!("doc-video");
static DOC_PDF: Icon = icon!("doc-pdf");
static DOC_ARCHIVE: Icon = icon!("doc-archive");
static DOC_DISK_IMAGE: Icon = icon!("doc-disk-image");
static DOC_SPREADSHEET: Icon = icon!("doc-spreadsheet");
static DOC_PRESENTATION: Icon = icon!("doc-presentation");
static DOC_WORD: Icon = icon!("doc-word");
static DOC_FONT: Icon = icon!("doc-font");
static DOC_HTML: Icon = icon!("doc-html");
static DOC_MARKDOWN: Icon = icon!("doc-markdown");
static DOC_EXECUTABLE: Icon = icon!("doc-executable");
static DOC_GENERIC: Icon = icon!("doc-generic");

/// SVG source of the icon called `name` (an `assets/icons` file name without `.svg`, such as
/// `"app-icon"`, `"caution"`, `"trash-full"` or `"folder"`), honouring user overrides. Folder
/// icons pick their dark variant when `dark` is set. Unknown names give the generic document.
pub fn by_name(name: &str, dark: bool) -> &'static str {
    let folders = [
        &FOLDER,
        &FOLDER_DESKTOP,
        &FOLDER_DOCUMENTS,
        &FOLDER_DOWNLOADS,
        &FOLDER_APPLICATIONS,
        &FOLDER_HOME,
        &FOLDER_MUSIC,
        &FOLDER_PICTURES,
        &FOLDER_MOVIES,
        &FOLDER_PUBLIC,
    ];
    if let Some(f) = folders.iter().find(|f| f.light.name == name) {
        return f.get(dark).svg();
    }
    let others = [
        &DOC_ARCHIVE,
        &ICON_APP_GENERIC,
        &ICON_APP,
        &ICON_CAUTION,
        &ICON_TRASH_EMPTY,
        &ICON_TRASH_FULL,
        &ICON_DRIVE_INTERNAL,
        &ICON_DRIVE_EXTERNAL,
        &ICON_DRIVE_USB,
        &ICON_DRIVE_NETWORK,
        &ICON_DISC,
        &ICON_COMPUTER,
        &ICON_NETWORK,
        &ICON_AIRDROP,
        &ICON_ICLOUD,
    ];
    others.iter().find(|i| i.name == name).map_or_else(|| DOC_GENERIC.svg(), |i| i.svg())
}

fn doc_icon(cat: Category) -> &'static Icon {
    match cat {
        Category::Text => &DOC_TEXT,
        Category::Code => &DOC_CODE,
        Category::Image => &DOC_IMAGE,
        Category::Audio => &DOC_AUDIO,
        Category::Video => &DOC_VIDEO,
        Category::Pdf => &DOC_PDF,
        Category::Archive => &DOC_ARCHIVE,
        Category::DiskImage => &DOC_DISK_IMAGE,
        Category::Spreadsheet => &DOC_SPREADSHEET,
        Category::Presentation => &DOC_PRESENTATION,
        Category::WordProcessing => &DOC_WORD,
        Category::Font => &DOC_FONT,
        Category::Html => &DOC_HTML,
        Category::Markdown => &DOC_MARKDOWN,
        Category::Executable => &DOC_EXECUTABLE,
        Category::Application => &ICON_APP_GENERIC,
        Category::Folder | Category::Generic => &DOC_GENERIC,
    }
}

/// Folder artwork for well-known locations.
fn folder_icons(path: &Path) -> &'static FolderIcons {
    if let Some(h) = crate::model::home_dir()
        && path == h
    {
        return &FOLDER_HOME;
    }
    for (key, icons) in [
        ("DESKTOP", &FOLDER_DESKTOP),
        ("DOCUMENTS", &FOLDER_DOCUMENTS),
        ("DOWNLOAD", &FOLDER_DOWNLOADS),
        ("MUSIC", &FOLDER_MUSIC),
        ("PICTURES", &FOLDER_PICTURES),
        ("VIDEOS", &FOLDER_MOVIES),
        ("PUBLICSHARE", &FOLDER_PUBLIC),
    ] {
        if xdg_user_dir_cached(key).as_deref() == Some(path) {
            return icons;
        }
    }
    if path == Path::new("/usr/share/applications") || path.ends_with("Applications") {
        return &FOLDER_APPLICATIONS;
    }
    &FOLDER
}

fn xdg_user_dir_cached(key: &str) -> Option<std::path::PathBuf> {
    use std::sync::OnceLock;
    static DIRS: OnceLock<Vec<(String, Option<std::path::PathBuf>)>> = OnceLock::new();
    let dirs = DIRS.get_or_init(|| {
        ["DESKTOP", "DOCUMENTS", "DOWNLOAD", "MUSIC", "PICTURES", "VIDEOS", "PUBLICSHARE"]
            .iter()
            .map(|k| (k.to_string(), crate::sidebar::xdg_user_dir(k)))
            .collect()
    });
    dirs.iter().find(|(k, _)| k == key).and_then(|(_, p)| p.clone())
}

/// Colour icon for a folder that is not an ordinary folder: the Trash (full or empty), a mounted
/// volume (internal, external, network or disc) or a network host. The sidebar keeps its
/// monochrome symbols; these show where Finder shows the colour artwork.
///
/// Both the Trash's fullness and the mount table come from `trashstate`'s cache: this runs while
/// drawing, so it must not read the disk.
fn special_icon(path: &Path) -> Option<&'static Icon> {
    use std::sync::{Arc, Mutex};
    type MountIcons = (Arc<Vec<fsx::Mount>>, Vec<(std::path::PathBuf, &'static Icon)>);
    static TRASH: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
    static MOUNTS: Mutex<Option<MountIcons>> = Mutex::new(None);
    if TRASH.get_or_init(|| crate::browser::place_path(&crate::sidebar::Place::Trash)).as_deref() == Some(path) {
        return Some(if crate::trashstate::is_full() { &ICON_TRASH_FULL } else { &ICON_TRASH_EMPTY });
    }
    // GVfs: a bare host is a computer, a share or other mount is a network drive.
    if path.parent().and_then(|p| p.file_name()).is_some_and(|n| n == "gvfs") {
        let n = path.file_name()?.to_string_lossy();
        let host_only = (n.contains("server=") || n.contains("host=")) && !n.contains("share=") && !n.contains("volume=");
        return Some(if host_only { &ICON_COMPUTER } else { &ICON_DRIVE_NETWORK });
    }
    let mut g = MOUNTS.lock().ok()?;
    let table = crate::trashstate::mounts();
    if g.as_ref().is_none_or(|(seen, _)| !Arc::ptr_eq(seen, &table)) {
        let list = table
            .iter()
            .filter(|m| m.mount_point == Path::new("/") || m.holds_user_files())
            .map(|m| {
                let mp = m.mount_point.as_path();
                let icon: &'static Icon = if mp == Path::new("/") {
                    &ICON_DRIVE_INTERNAL
                } else if m.is_remote() {
                    &ICON_DRIVE_NETWORK
                } else if matches!(m.fs_type.as_str(), "iso9660" | "udf") {
                    &ICON_DISC
                } else if mp.starts_with("/run/media") || mp.starts_with("/media") {
                    &ICON_DRIVE_EXTERNAL
                } else {
                    &ICON_DRIVE_INTERNAL
                };
                (m.mount_point.clone(), icon)
            })
            .collect();
        *g = Some((table, list));
    }
    if path == Path::new("/") {
        return Some(&ICON_DRIVE_INTERNAL);
    }
    g.as_ref()?.1.iter().find(|(mp, _)| mp == path).map(|(_, i)| *i)
}

fn entry_icon(e: &Entry, dark: bool) -> &'static Icon {
    match e.category() {
        Category::Folder => special_icon(&e.path).unwrap_or_else(|| folder_icons(&e.path).get(dark)),
        c => doc_icon(c),
    }
}

/// SVG source for an entry.
#[allow(dead_code)] // public API kept for callers that need the source itself
pub fn entry_svg(e: &Entry, dark: bool) -> &'static str {
    entry_icon(e, dark).svg()
}

/// Draw the icon for `e` fitted into the square `r`.
pub fn draw_entry_icon(ui: &mut Ui, e: &Entry, r: Rect, opacity: f32) {
    entry_icon(e, ui.is_dark()).draw(ui, r, opacity);
}

/// Folder icon for a path (path bar, sidebar-less places).
pub fn draw_folder_icon(ui: &mut Ui, path: &Path, r: Rect) {
    let icon = special_icon(path).unwrap_or_else(|| folder_icons(path).get(ui.is_dark()));
    icon.draw(ui, r, 1.0);
}

/// Document icon for a file known only by its name (Disk Usage's list).
pub fn draw_file_icon_named(ui: &mut Ui, name: &str, r: Rect) {
    let mime = fsx::mime::MimeDb::get().from_name(name).unwrap_or(fsx::mime::OCTET);
    match fsx::mime::category(mime) {
        Category::Folder => DOC_GENERIC.draw(ui, r, 1.0),
        c => doc_icon(c).draw(ui, r, 1.0),
    }
}

/// The internal drive icon (mount points in Disk Usage).
pub fn draw_drive_icon(ui: &mut Ui, r: Rect) {
    ICON_DRIVE_INTERNAL.draw(ui, r, 1.0);
}
