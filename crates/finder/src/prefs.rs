//! Settings (`$XDG_CONFIG_HOME/macsuite-finder/settings.toml`) and per-folder view state
//! (`$XDG_STATE_HOME/macsuite-finder/folders.toml`). Both are written atomically; unknown or
//! missing keys fall back to defaults so old files keep working.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::{SortKey, ViewMode};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
#[derive(Default)]
pub struct Settings {
    pub general: General,
    pub view: ViewDefaults,
    pub sidebar: SidebarPrefs,
    pub sounds: SoundSettings,
    pub integration: Integration,
    /// Custom context-menu actions (Settings ▸ Actions ▸ My Actions).
    pub actions: Vec<CustomAction>,
    /// Enable switches of the Quick Actions found elsewhere (Settings ▸ Actions ▸ Extensions and
    /// From Other File Managers).
    pub quick_actions: QuickActionPrefs,
    /// Settings ▸ General ▸ Software Update.
    pub updates: UpdatePrefs,
}

/// Software Update switches. Everything else the updater remembers (when it last checked, the
/// skipped version) lives in its own state file, not here.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct UpdatePrefs {
    /// Check for updates automatically, at most once a day, a little after startup. Nothing is
    /// contacted during the first 24 hours after the first run.
    pub auto_check: bool,
    /// Also offer pre-releases (release candidates, betas).
    pub include_prereleases: bool,
}

impl Default for UpdatePrefs {
    fn default() -> Self {
        UpdatePrefs { auto_check: true, include_prereleases: false }
    }
}

/// Settings ▸ Actions switches for actions that aren't the user's own. Keys are `ext` action ids
/// (`nautilus:…`, `thunar:…`, `dolphin:…`, `ext:<id>/<action>`) and source keys
/// (`source:nautilus`, `source:thunar`, `source:dolphin`, `source:ext:<id>`). Only switches the
/// user turned off are stored as `false`; everything else is on, because the user installed
/// those actions for their own file manager (nothing runs until it is clicked).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct QuickActionPrefs {
    pub switches: BTreeMap<String, bool>,
}

impl QuickActionPrefs {
    pub fn is_on(&self, key: &str) -> bool {
        self.switches.get(key).copied().unwrap_or(true)
    }

    pub fn set(&mut self, key: &str, on: bool) {
        if on {
            self.switches.remove(key);
        } else {
            self.switches.insert(key.to_string(), false);
        }
    }
}

/// Most actions shown inline in a context menu, above the Quick Actions submenu (spec §7).
pub const MAX_INLINE_ACTIONS: usize = 3;

/// A user-defined context-menu item that runs a shell command (Settings ▸ Actions).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct CustomAction {
    pub name: String,
    /// "" (none), "symbol:<name>", "app:<desktop file id>" or the path of an image file.
    pub icon: String,
    /// A command line. Placeholders: %F selected paths, %f first selected path, %d current
    /// folder, %n selected names, %% a literal %. They are never pasted into shell code: the
    /// `ext` crate passes them as separate arguments, or as positional parameters of `sh -c`
    /// when the command uses shell syntax.
    pub command: String,
    /// "items" (files and folders), "files", "folders", "background" or "all".
    pub show_for: String,
    /// Run inside a terminal window instead of in the background.
    pub terminal: bool,
    pub enabled: bool,
    /// "Show in menu": shown inline in the context menu (at most [`MAX_INLINE_ACTIONS`]),
    /// otherwise in the Quick Actions submenu. `None` only in files written before the option
    /// existed; [`Settings::migrate`] fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_in_menu: Option<bool>,
}

impl CustomAction {
    pub fn inline(&self) -> bool {
        self.show_in_menu.unwrap_or(true)
    }
}

impl Default for CustomAction {
    fn default() -> Self {
        CustomAction { name: "New Action".into(), icon: "symbol:gearshape".into(), command: String::new(), show_for: "items".into(), terminal: false, enabled: true, show_in_menu: Some(true) }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct General {
    pub open_archives: bool,
    /// Folder new windows show: "recents", "home", "desktop", "documents" or an absolute path.
    pub new_window_target: String,
    /// Open folders in tabs instead of new windows (Cmd+double click opens a new tab).
    pub open_folders_in_tabs: bool,
    /// Show filename extensions. Linux has no "hide extension" attribute, so Finder's default
    /// (extensions hidden for some files) does not apply; extensions are shown by default.
    pub show_all_extensions: bool,
    pub warn_before_changing_extension: bool,
    pub warn_before_removing_from_icloud: bool,
    pub warn_before_emptying_trash: bool,
    /// Remove items from the Trash after 30 days.
    pub remove_trash_after_30_days: bool,
    /// Keep folders on top when sorting by name (in windows / on the desktop).
    pub folders_on_top: bool,
    /// When performing a search: "mac" (everywhere indexed), "current" or "previous".
    pub search_scope: String,
    /// Use Ctrl (default) or Super as the ⌘ modifier.
    pub command_key: String,
    pub vim: bool,
    pub reopen_windows: bool,
    /// Keep the terminal and focused file pane in the same folder.
    pub follow_folder: bool,
    /// File / Edit / View / Go / Window / Help floating above each window: "auto" (only when no
    /// shell with its own app menu, such as MacShell, is running), "on" or "off".
    pub menu_bar: String,
}

impl General {
    /// Whether windows get their own menu bar: decided by the setting, and for "auto" by whether
    /// the desktop already shows application menus.
    pub fn menu_bar_enabled(&self) -> bool {
        match self.menu_bar.as_str() {
            "on" => true,
            "off" => false,
            _ => !crate::menubar::global_menu_running(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ViewDefaults {
    pub default_view: ViewMode,
    pub sort: SortKey,
    pub show_path_bar: bool,
    pub show_status_bar: bool,
    pub show_sidebar: bool,
    pub show_tab_bar: bool,
    pub show_hidden: bool,
    pub icon_size: f32,
    pub text_size: f32,
    pub show_item_info: bool,
    pub show_icon_preview: bool,
    pub show_preview_column: bool,
    pub calculate_all_sizes: bool,
    pub show_git: bool,
    pub list_columns: Vec<(SortKey, f32)>,
    pub group: Option<SortKey>,
    pub ascending: Option<bool>,
    pub relative_dates: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SidebarPrefs {
    pub width: f32,
    pub recents: bool,
    pub shared: bool,
    pub applications: bool,
    pub desktop: bool,
    pub documents: bool,
    pub downloads: bool,
    pub movies: bool,
    pub music: bool,
    pub pictures: bool,
    pub home: bool,
    pub computer: bool,
    pub hard_disks: bool,
    pub external_disks: bool,
    pub optical_media: bool,
    pub network: bool,
    pub airdrop: bool,
    /// Mounted network shares ("Connected servers").
    pub servers: bool,
    pub trash: bool,
    pub tags: bool,
    /// Color tags unchecked in Settings ▸ Tags (not listed in the sidebar).
    pub hidden_tags: Vec<String>,
    /// Extra folders dragged into Favorites.
    pub favorites: Vec<PathBuf>,
    /// Order of the Favorites rows (keys from `sidebar::fav_key`); rows not listed follow.
    pub favorites_order: Vec<String>,
    /// Collapsed section titles.
    pub collapsed: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SoundSettings {
    pub enabled: bool,
    pub volume: f32,
    /// Stay silent when the desktop's "event sounds" setting is off.
    pub follow_system: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Integration {
    /// On Hyprland, add runtime window rules for Finder windows (no config file is touched).
    pub hyprland_rules: bool,
    /// Request compositor blur behind glass surfaces where supported.
    pub compositor_blur: bool,
    /// Keep a single process and route new launches to it over D-Bus.
    pub single_instance: bool,
    /// The user made this the default file manager (Settings ▸ General): serve
    /// `org.freedesktop.FileManager1` ("Show in Folder" from other apps).
    pub default_file_manager: bool,
    /// Offer to become the default file manager at startup ("Don't ask again" turns it off).
    pub ask_default_file_manager: bool,
}

impl Default for General {
    fn default() -> Self {
        General {
            open_archives: true,
            new_window_target: "home".into(),
            open_folders_in_tabs: true,
            show_all_extensions: true,
            warn_before_changing_extension: true,
            warn_before_removing_from_icloud: true,
            warn_before_emptying_trash: true,
            remove_trash_after_30_days: false,
            folders_on_top: false,
            search_scope: "current".into(),
            command_key: "ctrl".into(),
            vim: false,
            reopen_windows: true,
            follow_folder: true,
            menu_bar: "auto".into(),
        }
    }
}

impl Default for ViewDefaults {
    fn default() -> Self {
        ViewDefaults {
            default_view: ViewMode::Icons,
            sort: SortKey::Name,
            show_path_bar: false,
            show_status_bar: false,
            show_sidebar: true,
            show_tab_bar: false,
            show_hidden: false,
            icon_size: 64.0,
            text_size: 12.0,
            show_item_info: false,
            show_icon_preview: true,
            show_preview_column: true,
            calculate_all_sizes: false,
            show_git: true,
            list_columns: Vec::new(),
            group: None,
            ascending: None,
            relative_dates: true,
        }
    }
}

impl Default for SidebarPrefs {
    fn default() -> Self {
        SidebarPrefs {
            width: 0.0,
            recents: true,
            shared: true,
            applications: true,
            desktop: true,
            documents: true,
            downloads: true,
            movies: false,
            music: false,
            pictures: false,
            home: true,
            computer: false,
            hard_disks: true,
            external_disks: true,
            optical_media: true,
            network: true,
            airdrop: true,
            servers: true,
            hidden_tags: Vec::new(),
            trash: true,
            tags: true,
            favorites: Vec::new(),
            favorites_order: Vec::new(),
            collapsed: Vec::new(),
        }
    }
}

impl Default for SoundSettings {
    fn default() -> Self {
        SoundSettings { enabled: true, volume: 0.8, follow_system: true }
    }
}

impl Default for Integration {
    fn default() -> Self {
        Integration { hyprland_rules: true, compositor_blur: true, single_instance: true, default_file_manager: false, ask_default_file_manager: true }
    }
}


fn base(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| crate::model::home_dir().map(|h| h.join(fallback)))
}

pub fn config_dir() -> Option<PathBuf> {
    base("XDG_CONFIG_HOME", ".config").map(|p| p.join("macsuite-finder"))
}

pub fn state_dir() -> Option<PathBuf> {
    base("XDG_STATE_HOME", ".local/state").map(|p| p.join("macsuite-finder"))
}

/// Write `data` to `path` atomically (temp file + rename), creating the parent directory.
pub fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (tmp, mut file) = loop {
        let tmp = path.with_extension(format!("tmp-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        match std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() { let _ = std::fs::remove_file(tmp); }
    result
}

/// A single writer drains the most recent snapshot of each file and retires.
/// Rapid slider changes cannot race a previous write or wait for fsync.
type Snapshot = Box<dyn FnOnce() -> Result<String, toml::ser::Error> + Send>;
static QUEUE: std::sync::Mutex<Option<BTreeMap<PathBuf, Snapshot>>> = std::sync::Mutex::new(None);
static DRAINED: std::sync::Condvar = std::sync::Condvar::new();

pub fn enqueue(path: PathBuf, snapshot: impl Serialize + Send + 'static) {
    let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let start = q.is_none();
    q.get_or_insert_with(BTreeMap::new).insert(path, Box::new(move || toml::to_string_pretty(&snapshot)));
    if start && let Err(e) = std::thread::Builder::new().name("save-preferences".into()).spawn(|| loop {
        let (path, snapshot) = {
            let mut q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            match q.as_mut().and_then(|m| m.pop_first()) {
                Some(work) => work,
                None => { *q = None; DRAINED.notify_all(); break; }
            }
        };
        match snapshot() {
            Ok(data) => if let Err(e) = write_atomic(&path, data.as_bytes()) { log::warn!("Saving {}: {e}", path.display()); },
            Err(e) => log::warn!("Encoding {}: {e}", path.display()),
        }
    }) {
        *q = None;
        DRAINED.notify_all();
        log::error!("Couldn’t start settings writer: {e}");
    }
}

pub fn drain() {
    let q = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    drop(DRAINED.wait_while(q, |q| q.is_some()).unwrap_or_else(|e| e.into_inner()));
}

impl Settings {
    pub fn path() -> Option<PathBuf> {
        config_dir().map(|d| d.join("settings.toml"))
    }

    pub fn load() -> Settings {
        let Some(p) = Settings::path() else { return Settings::default() };
        let mut s = match std::fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).unwrap_or_else(|e| {
                log::warn!("{}: {e}; using defaults", p.display());
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        s.migrate();
        s
    }

    /// Bring settings written by older versions up to date (in memory; saved with the next
    /// change).
    ///
    /// Settings ▸ Actions items predate "Show in menu": every applicable item used to appear
    /// inline in the context menu. They keep that placement, up to [`MAX_INLINE_ACTIONS`] counted
    /// in list order together with items that already have the option set; any further ones move
    /// into the Quick Actions submenu, which the spec limits inline items to.
    pub fn migrate(&mut self) {
        let mut inline = self.actions.iter().filter(|a| a.show_in_menu == Some(true)).count();
        for a in &mut self.actions {
            if a.show_in_menu.is_none() {
                let on = inline < MAX_INLINE_ACTIONS;
                inline += on as usize;
                a.show_in_menu = Some(on);
            }
        }
    }

    /// "Show in menu" for an action added now: on while fewer than [`MAX_INLINE_ACTIONS`] own
    /// actions are inline.
    pub fn new_action_inline(&self) -> bool {
        self.actions.iter().filter(|a| a.inline()).count() < MAX_INLINE_ACTIONS
    }

    pub fn save(&self) {
        let Some(p) = Settings::path() else { return };
        enqueue(p, self.clone());
    }

    pub fn sound_prefs(&self) -> sound::SoundPrefs {
        sound::SoundPrefs {
            enabled: self.sounds.enabled,
            volume: self.sounds.volume,
            follow_system: self.sounds.follow_system,
        }
    }
}

/// View options remembered per folder (like Finder's .DS_Store, but kept in one state file so
/// nothing is written into the user's folders).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct FolderView {
    #[serde(default)]
    pub show_git: Option<bool>,
    /// View Options ▸ "Calculate all sizes".
    #[serde(default)]
    pub calc_sizes: Option<bool>,
    #[serde(default)]
    pub list_columns: Vec<(SortKey, f32)>,
    #[serde(default)]
    pub show_preview: Option<bool>,
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    #[serde(default)]
    pub icon_size: Option<f32>,
    #[serde(default)]
    pub group: Option<SortKey>,
    #[serde(default)]
    pub text_size: Option<f32>,
    /// View Options ▸ "Always open in … view": the folder opens in `view`.
    #[serde(default)]
    pub always: bool,
    /// View Options ▸ "Browse in … view": folders opened from this one use `view` too.
    #[serde(default)]
    pub browse: bool,
}

/// The per-folder view memory shared by all windows.
pub fn folder_views() -> std::sync::MutexGuard<'static, FolderViews> {
    static FV: std::sync::OnceLock<std::sync::Mutex<FolderViews>> = std::sync::OnceLock::new();
    FV.get_or_init(|| std::sync::Mutex::new(FolderViews::load())).lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct FolderViews {
    #[serde(default)]
    folders: BTreeMap<String, FolderView>,
    #[serde(skip)]
    dirty: bool,
}

impl FolderViews {
    fn path() -> Option<PathBuf> {
        state_dir().map(|d| d.join("folders.toml"))
    }

    pub fn load() -> FolderViews {
        Self::path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| toml::from_str(&s).ok()).unwrap_or_default()
    }

    pub fn get(&self, p: &Path) -> Option<&FolderView> {
        self.folders.get(&*p.to_string_lossy())
    }

    pub fn set(&mut self, p: &Path, v: FolderView) {
        let k = p.to_string_lossy().into_owned();
        if self.folders.get(&k) != Some(&v) {
            self.folders.insert(k, v);
            self.dirty = true;
        }
    }

    /// Save if changed; keeps the most recent 2000 folders.
    pub fn flush(&mut self) {
        if !self.dirty {
            return;
        }
        self.dirty = false;
        while self.folders.len() > 2000 {
            let k = self.folders.keys().next().cloned();
            if let Some(k) = k {
                self.folders.remove(&k);
            }
        }
        if let Some(path) = Self::path() { enqueue(path, self.clone()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_partial() {
        let s = Settings::default();
        let t = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&t).unwrap();
        assert_eq!(back, s);
        let partial: Settings = toml::from_str("[view]\nshow_path_bar = true\n").unwrap();
        assert!(partial.view.show_path_bar);
        assert!(partial.general.open_folders_in_tabs);
    }

    #[test]
    fn settings_files_from_before_software_update_still_load() {
        // A settings.toml written by 0.1.0 (no [updates] table, other tables partly filled).
        let old = "[general]\nvim = true\nmenu_bar = \"off\"\nnew_window_target = \"desktop\"\n\n[view]\nshow_path_bar = true\n\n[sidebar]\nrecents = false\n\n[integration]\nsingle_instance = false\n\n[[actions]]\nname = \"Mine\"\ncommand = \"true\"\n";
        let s: Settings = toml::from_str(old).unwrap();
        assert!(s.general.vim && s.general.menu_bar == "off" && s.general.new_window_target == "desktop");
        assert!(s.view.show_path_bar && !s.sidebar.recents && !s.integration.single_instance);
        assert_eq!(s.actions.len(), 1);
        // The new table takes its defaults: automatic checks on (and shown in Settings), no pre-releases.
        assert_eq!(s.updates, UpdatePrefs { auto_check: true, include_prereleases: false });
        // Saving and loading again keeps everything, including the new table.
        let again: Settings = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(again, s);
        // A partly filled [updates] table works too.
        let s: Settings = toml::from_str("[updates]\nauto_check = false\n").unwrap();
        assert!(!s.updates.auto_check && !s.updates.include_prereleases);
        // Unknown keys written by a newer version are ignored.
        let s: Settings = toml::from_str("[updates]\nfuture_flag = 1\n[general]\nfuture = \"x\"\n").unwrap();
        assert!(s.updates.auto_check);
    }

    #[test]
    fn quick_action_switches_roundtrip() {
        let mut s = Settings::default();
        s.actions.push(CustomAction::default());
        s.quick_actions.set("source:nautilus", false);
        s.quick_actions.set("thunar:a-1", false);
        s.quick_actions.set("thunar:a-1", true);
        let t = toml::to_string_pretty(&s).unwrap();
        let back: Settings = toml::from_str(&t).unwrap();
        assert_eq!(back, s);
        assert!(!back.quick_actions.is_on("source:nautilus"));
        assert!(back.quick_actions.is_on("thunar:a-1"));
    }

    #[test]
    fn old_actions_keep_inline_placement_up_to_three() {
        let old = "[[actions]]\nname = \"A\"\ncommand = \"true\"\n".repeat(5);
        let mut s: Settings = toml::from_str(&old).unwrap();
        assert!(s.actions.iter().all(|a| a.show_in_menu.is_none()));
        s.migrate();
        let inline: Vec<bool> = s.actions.iter().map(|a| a.inline()).collect();
        assert_eq!(inline, [true, true, true, false, false]);
        // Already migrated: unchanged.
        let before = s.clone();
        s.migrate();
        assert_eq!(s, before);
        // An explicit choice counts toward the three.
        let mut s: Settings = toml::from_str(&format!("[[actions]]\nname = \"X\"\nshow_in_menu = true\n[[actions]]\nname = \"Y\"\nshow_in_menu = false\n{}", "[[actions]]\nname = \"Z\"\n".repeat(3))).unwrap();
        s.migrate();
        assert_eq!(s.actions.iter().map(|a| a.inline()).collect::<Vec<_>>(), [true, false, true, true, false]);
        assert!(!s.new_action_inline());
    }
}
