//! Session restore (DESIGN-POWER-FEATURES §8): every browser window, its tabs and each tab's
//! panes are saved to `$XDG_STATE_HOME/macsuite-finder/session.toml` and reopened at launch.
//!
//! - **What is saved:** navigation state only — window size and maximized/full-screen state,
//!   bar visibility, sidebar width, the terminal drawer's visibility, height and Follow Folder,
//!   and per tab the panes left to right (folder, view, sort, selection, cursor, scroll), the
//!   divider ratio and which pane has focus. Never search terms, terminal contents, running
//!   commands, credentials or passwords.
//! - **When:** on quit (and when the last window closes, which quits), and ≤ 30 s after a change
//!   through a one-shot timer that the app arms only while the session is dirty (no idle
//!   timers). Writes go through `prefs::enqueue` (atomic: temp file, fsync, rename) and are
//!   skipped when nothing changed since the last write.
//! - **Restore:** the file is read and checked on a worker thread (`Session::read`), including
//!   the filesystem checks: a missing folder falls back to its nearest existing ancestor, and
//!   selected names that no longer exist are dropped. Archives reopen as the folder that holds
//!   the archive with the archive selected, search results as the folder the search started
//!   from, AirDrop as the home folder. The terminal drawer comes back visible, and its shell
//!   starts on the first frame that shows it, on its own thread, as for a drawer opened by hand.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::browser::BrowserWindow;
use crate::model::{SortKey, ViewMode};
use crate::pane::{Pane, Split};
use crate::sidebar::Place;

/// One-shot timer that writes a dirty session (armed only while dirty).
pub const SAVE_TIMER: u64 = u64::MAX - 37;
/// Fires if the session file hasn't been read by then: a default window opens meanwhile.
pub const RESTORE_TIMER: u64 = u64::MAX - 38;
/// The longest a change waits before it is written.
pub const SAVE_AFTER: std::time::Duration = std::time::Duration::from_secs(30);
/// How long launch waits for the session file before showing a default window.
pub const RESTORE_DEADLINE: std::time::Duration = std::time::Duration::from_millis(120);

const VERSION: u32 = 1;
const MAX_WINDOWS: usize = 32;
const MAX_TABS: usize = 64;

/// Save the normal client size across compositor-managed geometry. X11 WMs can deliver a
/// resize and the corresponding `_NET_WM_STATE` property change in either order. Keep the
/// latest normal size provisional until a subsequent configure clarifies it. Rendering still
/// uses each size immediately, and normal-window saves use the latest size without waiting.
#[derive(Debug)]
pub struct NormalSize {
    settled: (u32, u32),
    pending: Option<(u32, u32)>,
    entering: Option<((u32, u32), Instant)>,
    managed: Option<(u32, u32)>,
    exiting: Option<((u32, u32), Instant)>,
}

impl NormalSize {
    // State-first WMs normally follow with the resize in adjacent server events. Limit that
    // correlation to a short grace period so later monitor changes don't become normal sizes.
    const STATE_GRACE: Duration = Duration::from_millis(150);

    pub fn new(size: (u32, u32)) -> Self {
        Self { settled: size, pending: None, entering: None, managed: None, exiting: None }
    }

    pub fn observe(&mut self, size: (u32, u32), state: platform::WindowState, separate_state_events: bool, now: Instant) {
        if size.0 == 0 || size.1 == 0 {
            return;
        }
        let managed = state.maximized || state.fullscreen || state.tiled;
        if !separate_state_events {
            // Wayland configures size and state together.
            if !managed { self.settled = size; }
            return;
        }
        if managed {
            self.exiting = None;
            if self.managed.is_none() {
                if let Some(candidate) = self.pending.take() {
                    if candidate != size {
                        self.settled = candidate;
                    } else {
                        self.entering = Some((candidate, now));
                    }
                }
            } else if let Some((candidate, at)) = self.entering
                && (candidate != size || now.duration_since(at) >= Self::STATE_GRACE)
            {
                // Property-first: the subsequent resize confirms the previous size was normal.
                if candidate != size && now.duration_since(at) < Self::STATE_GRACE {
                    self.settled = candidate;
                }
                self.entering = None;
            }
            self.managed = Some(size);
            return;
        }
        self.entering = None;
        if self.managed.take() == Some(size) {
            // Exiting a managed state may likewise be announced before the normal resize.
            self.exiting = Some((size, now));
            return;
        }
        if self.exiting.is_some_and(|(candidate, _)| candidate == size) {
            return;
        }
        if let Some((candidate, at)) = self.exiting.take() && now.duration_since(at) >= Self::STATE_GRACE {
            self.settled = candidate;
        }
        if self.pending == Some(size) {
            return;
        }
        if let Some(previous) = self.pending.take() {
            self.settled = previous;
        }
        if size != self.settled {
            self.pending = Some(size);
        }
    }

    pub fn size(&self) -> (u32, u32) {
        self.size_at(Instant::now())
    }

    fn size_at(&self, now: Instant) -> (u32, u32) {
        self.pending
            .or_else(|| self.exiting.filter(|(_, at)| now.duration_since(*at) >= Self::STATE_GRACE).map(|(size, _)| size))
            .unwrap_or(self.settled)
    }
}

impl Default for NormalSize {
    fn default() -> Self { Self::new((1029, 592)) }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    pub windows: Vec<Window>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Window {
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub fullscreen: bool,
    /// Top-left in root pixels when the window was last in its normal state; `None` on
    /// Wayland (the compositor places windows) and in older session files.
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub sidebar_width: f32,
    pub path_bar: bool,
    pub status_bar: bool,
    pub tab_bar: bool,
    pub terminal: Terminal,
    /// Index of the active tab.
    pub selected: usize,
    pub tabs: Vec<Tab>,
}

impl Default for Window {
    fn default() -> Self {
        Window { width: 1029, height: 592, maximized: false, fullscreen: false, x: None, y: None, sidebar_width: ui::theme::metrics::SIDEBAR_WIDTH, path_bar: false, status_bar: false, tab_bar: false, terminal: Terminal::default(), selected: 0, tabs: Vec::new() }
    }
}

/// The terminal drawer (fields of `terminal::Drawer`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Terminal {
    pub visible: bool,
    pub fraction: f32,
    pub follow: bool,
}

impl Default for Terminal {
    fn default() -> Self {
        Terminal { visible: false, fraction: 1.0 / 3.0, follow: true }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Tab {
    /// One pane, or two from left to right while split.
    pub panes: Vec<Location>,
    /// Which of `panes` has focus.
    pub focused: usize,
    /// The left pane's share of the width while split.
    pub ratio: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Location {
    /// A place that isn't a folder: "recents", "applications", "trash", "network" or "tag-N".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    /// The folder shown (for folder places).
    pub folder: PathBuf,
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    pub selection: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub scroll: f32,
}

impl Default for Location {
    fn default() -> Self {
        Location { place: None, folder: PathBuf::new(), view: ViewMode::Icons, sort: SortKey::Name, ascending: true, selection: Vec::new(), cursor: None, scroll: 0.0 }
    }
}

/// Selection and scroll waiting for a restored pane's listing (`Pane::restore`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PaneRestore {
    pub selection: Vec<String>,
    pub cursor: Option<String>,
    pub scroll: f32,
}

impl PaneRestore {
    /// Apply once the folder is listed, unless the user already selected or scrolled.
    pub fn apply(self, p: &mut Pane) {
        if p.sel.is_empty() {
            for s in &self.selection {
                if let Some(i) = p.folder.find(s) {
                    p.sel.items.insert(p.folder.entries[i].name.clone());
                }
            }
            p.sel.cursor = self.cursor.as_deref().and_then(|c| p.folder.find(c)).map(|i| p.folder.entries[i].name.clone()).filter(|c| p.sel.contains(c)).or_else(|| p.sel.items.iter().next().cloned());
            p.sel.anchor = p.sel.cursor.clone();
        }
        let pos = if self.scroll.is_finite() { self.scroll.clamp(0.0, 1e7) } else { 0.0 };
        let axis = match p.view {
            ViewMode::Icons => &mut p.icon.scroll.y,
            ViewMode::List => &mut p.list.scroll.y,
            ViewMode::Columns => &mut p.columns.first_scroll.y,
            ViewMode::Gallery => &mut p.gallery.strip.x,
        };
        if axis.pos == 0.0 {
            axis.pos = pos;
        }
    }
}

fn place_key(place: &Place) -> Option<String> {
    Some(match place {
        Place::Recents => "recents".into(),
        Place::Applications => "applications".into(),
        Place::Trash => "trash".into(),
        Place::Network => "network".into(),
        Place::Tag(i) => format!("tag-{i}"),
        _ => return None,
    })
}

fn home() -> PathBuf {
    crate::model::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// The nearest existing folder at or above `path` (home for relative or unreadable paths).
pub fn nearest_existing(path: &Path) -> PathBuf {
    if path.is_absolute()
        && let Some(p) = path.ancestors().find(|p| p.is_dir())
    {
        return p.to_owned();
    }
    home()
}

impl Location {
    pub fn capture(p: &Pane) -> Self {
        let mut loc = Location { view: p.view, sort: p.sort, ascending: p.ascending, ..Default::default() };
        // Search results: the place the search started from, without selection.
        if let Some(st) = &p.search {
            match &st.prev {
                Place::Path(path) => loc.folder = path.clone(),
                other => match place_key(other) {
                    Some(k) => loc.place = Some(k),
                    None => loc.folder = home(),
                },
            }
            return loc;
        }
        // Inside an archive: the folder holding it, with the archive selected.
        if let Some(a) = &p.archive {
            loc.folder = a.path.parent().map(Path::to_path_buf).unwrap_or_else(home);
            if let Some(name) = a.path.file_name() {
                loc.selection = vec![name.to_string_lossy().into_owned()];
                loc.cursor = loc.selection.first().cloned();
            }
            loc.view = if p.view == ViewMode::Columns { ViewMode::List } else { p.view };
            return loc;
        }
        match &p.place {
            Place::Path(path) => {
                // Column view: the active column's folder.
                loc.folder = if p.active_column() == 0 { path.clone() } else { p.active_items().0.path.clone() };
            }
            other => match place_key(other) {
                Some(k) => loc.place = Some(k),
                None => {
                    loc.folder = home();
                    return loc;
                }
            },
        }
        let (_, sel) = p.active_items();
        let mut selection: Vec<String> = sel.items.iter().map(ToString::to_string).collect();
        selection.sort_unstable();
        selection.truncate(10_000);
        loc.selection = selection;
        loc.cursor = sel.cursor.as_deref().map(str::to_owned);
        loc.scroll = match p.view {
            ViewMode::Icons => p.icon.scroll.offset().y,
            ViewMode::List => p.list.scroll.offset().y,
            ViewMode::Columns if p.active_column() == 0 => p.columns.first_scroll.offset().y,
            ViewMode::Columns => p.columns.cols[p.active_column() - 1].scroll.offset().y,
            ViewMode::Gallery => p.gallery.strip.offset().x,
        };
        // A pane captured again before its restore was applied keeps the restored values.
        if let Some(r) = &p.restore {
            loc.selection.clone_from(&r.selection);
            loc.cursor.clone_from(&r.cursor);
            loc.scroll = r.scroll;
        }
        loc
    }

    pub fn place(&self) -> Place {
        match self.place.as_deref() {
            Some("recents") => Place::Recents,
            Some("applications") => Place::Applications,
            Some("trash") => Place::Trash,
            Some("network") => Place::Network,
            Some(s)
                if let Some(i) = s.strip_prefix("tag-").and_then(|s| s.parse::<usize>().ok()).filter(|&i| i < crate::sidebar::TAG_NAMES.len()) =>
            {
                Place::Tag(i)
            }
            Some(_) => Place::Path(home()),
            None => Place::Path(self.folder.clone()),
        }
    }

    /// Filesystem checks (worker thread): the nearest existing folder, existing names only.
    fn check(&mut self) {
        if self.place.is_some() {
            return;
        }
        let path = nearest_existing(&self.folder);
        if path != self.folder {
            self.folder = path;
            self.selection.clear();
            self.cursor = None;
            self.scroll = 0.0;
            return;
        }
        let dir = self.folder.clone();
        self.selection.retain(|n| !n.contains('/') && dir.join(n).symlink_metadata().is_ok());
        if self.cursor.as_ref().is_some_and(|c| !self.selection.contains(c)) {
            self.cursor = None;
        }
    }

    /// Show this location in the focused pane of `w`.
    fn apply(self, w: &mut BrowserWindow) {
        let place = self.place();
        if w.pane.place != place {
            w.load(place, None);
        }
        let p = &mut w.pane;
        p.view = self.view;
        p.sort = self.sort;
        p.ascending = self.ascending;
        if !self.selection.is_empty() || self.scroll > 0.0 {
            p.restore = Some(PaneRestore { selection: self.selection, cursor: self.cursor, scroll: self.scroll });
        }
    }
}

impl Tab {
    pub fn capture(p: &Pane, split: Option<&Split>) -> Self {
        match split.filter(|s| !s.closing) {
            Some(s) => {
                let (focused, other) = (Location::capture(p), Location::capture(&s.other));
                if s.other_left {
                    Tab { panes: vec![other, focused], focused: 1, ratio: s.ratio }
                } else {
                    Tab { panes: vec![focused, other], focused: 0, ratio: s.ratio }
                }
            }
            None => Tab { panes: vec![Location::capture(p)], focused: 0, ratio: 0.5 },
        }
    }

    /// The focused location (where a tab opens).
    fn focused_location(&self) -> Option<&Location> {
        self.panes.get(self.focused).or(self.panes.first())
    }
}

impl Window {
    /// `size`: the window's size when not maximized (see `BrowserWindow::normal_size`).
    pub fn capture(w: &BrowserWindow, size: (u32, u32), maximized: bool, fullscreen: bool) -> Self {
        let mut tabs: Vec<Tab> = w.others.iter().map(|t| Tab::capture(&t.pane, t.split.as_ref())).collect();
        let selected = w.tab_index.min(tabs.len());
        tabs.insert(selected, Tab::capture(&w.pane, w.split.as_ref()));
        Window {
            width: size.0,
            height: size.1,
            maximized,
            fullscreen,
            x: None,
            y: None,
            sidebar_width: w.sidebar.width,
            path_bar: w.show_path_bar,
            status_bar: w.show_status_bar,
            tab_bar: w.show_tab_bar,
            terminal: Terminal { visible: w.terminal.visible, fraction: w.terminal.fraction, follow: w.terminal.follow },
            selected,
            tabs,
        }
    }

    pub fn set_position(&mut self, pos: Option<(i32, i32)>) {
        (self.x, self.y) = (pos.map(|p| p.0), pos.map(|p| p.1));
    }

    /// Where to create the window, when a position was saved.
    pub fn position(&self) -> Option<(i32, i32)> {
        Some((self.x?, self.y?))
    }

    /// Window size to create the window with.
    pub fn size(&self) -> (u32, u32) {
        (self.width.clamp(520, 8192), self.height.clamp(300, 8192))
    }

    /// The folder a new `BrowserWindow` for this window starts in.
    pub fn start(&self) -> PathBuf {
        match self.tabs.first().and_then(Tab::focused_location).map(Location::place) {
            Some(Place::Path(p)) => p,
            _ => home(),
        }
    }

    /// Restore tabs, panes, bars and the drawer into a freshly created window.
    pub fn apply(self, w: &mut BrowserWindow) {
        if self.sidebar_width.is_finite() {
            w.sidebar.width = self.sidebar_width.clamp(140.0, 380.0);
        }
        w.show_path_bar = self.path_bar;
        w.show_status_bar = self.status_bar;
        w.show_tab_bar = self.tab_bar;
        let count = self.tabs.len();
        for (i, tab) in self.tabs.into_iter().enumerate() {
            let focused = tab.focused.min(tab.panes.len().saturating_sub(1));
            let mut panes = tab.panes.into_iter();
            let (first, second) = (panes.next(), panes.next());
            let (mine, other) = match (first, second) {
                (Some(a), Some(b)) if focused == 1 => (b, Some((a, true))),
                (Some(a), Some(b)) => (a, Some((b, false))),
                (Some(a), None) => (a, None),
                (None, _) => continue,
            };
            if i > 0 {
                w.select_tab(w.tab_count() - 1);
                w.new_tab(mine.place());
            }
            mine.apply(w);
            if let Some((loc, other_left)) = other {
                let place = loc.place();
                w.split = Some(Split::new(Pane::new(place.clone())));
                w.with_other(|w| {
                    w.load(place, None);
                    loc.apply(w);
                });
                if let Some(s) = &mut w.split {
                    s.other_left = other_left;
                    if tab.ratio.is_finite() {
                        s.ratio = tab.ratio.clamp(0.1, 0.9);
                    }
                }
            }
        }
        if count > 0 {
            w.select_tab(self.selected.min(w.tab_count() - 1));
        }
        w.terminal.visible = self.terminal.visible;
        w.terminal.follow = self.terminal.follow;
        if self.terminal.fraction.is_finite() {
            w.terminal.fraction = self.terminal.fraction.clamp(0.1, 0.7);
        }
    }
}

impl Session {
    pub fn path() -> Option<PathBuf> {
        crate::prefs::state_dir().map(|d| d.join("session.toml"))
    }

    /// Parse and check a session file's text (no windows when it can't be used).
    pub fn parse(text: &str) -> Option<Session> {
        let mut s: Session = match toml::from_str(text) {
            Ok(s) => s,
            Err(e) => {
                log::warn!("session.toml: {e}; not restoring");
                return None;
            }
        };
        if s.version > VERSION {
            log::warn!("session.toml was written by a newer version; not restoring");
            return None;
        }
        // A damaged file must not open an unlimited number of windows or folder watches.
        s.windows.truncate(MAX_WINDOWS);
        for w in &mut s.windows {
            w.tabs.retain(|t| !t.panes.is_empty());
            w.tabs.truncate(MAX_TABS);
            for t in &mut w.tabs {
                t.panes.truncate(2);
            }
        }
        s.windows.retain(|w| !w.tabs.is_empty());
        Some(s)
    }

    /// Read, parse and check the session file. Blocking: call it on a worker thread.
    pub fn read() -> Option<Session> {
        use std::io::Read;
        let mut text = String::new();
        std::fs::File::open(Self::path()?).ok()?.take(4 * 1024 * 1024).read_to_string(&mut text).ok()?;
        let mut s = Self::parse(&text)?;
        for w in &mut s.windows {
            for t in &mut w.tabs {
                for loc in &mut t.panes {
                    loc.check();
                }
            }
        }
        Some(s)
    }

    /// Start reading the session on a worker; the result arrives as `AppMsg::Session`.
    pub fn read_async(waker: platform::Waker) -> bool {
        std::thread::Builder::new()
            .name("session-restore".into())
            .spawn(move || waker.send(crate::browser::AppMsg::Session(Self::read().map(Box::new))))
            .is_ok()
    }

    /// Write atomically on the settings writer thread.
    pub fn save(&self) {
        if let Some(path) = Self::path() {
            crate::prefs::enqueue(path, self.clone());
        }
    }

    pub fn new(windows: Vec<Window>) -> Session {
        Session { version: VERSION, windows }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_position_round_trips_and_old_files_have_none() {
        let mut w = Window::default();
        assert_eq!(w.position(), None);
        w.set_position(Some((-40, 120)));
        let s = Session::new(vec![w]);
        let back: Session = toml::from_str(&toml::to_string_pretty(&s).unwrap()).unwrap();
        assert_eq!(back.windows[0].position(), Some((-40, 120)));
        let old: Window = toml::from_str("width = 800\nheight = 600\n").unwrap();
        assert_eq!(old.position(), None);
    }

    #[test]
    fn x11_geometry_first_preserves_the_last_normal_size() {
        let at = Instant::now();
        let normal = platform::WindowState::default();
        for managed in [
            platform::WindowState { maximized: true, ..normal },
            platform::WindowState { fullscreen: true, ..normal },
            platform::WindowState { tiled: true, ..normal },
        ] {
            let mut size = NormalSize::new((1029, 592));
            size.observe((860, 480), normal, true, at);
            assert_eq!(size.size_at(at), (860, 480)); // quit immediately after a normal resize
            size.observe((1400, 1000), normal, true, at + Duration::from_millis(1));
            size.observe((1400, 1000), managed, true, at + Duration::from_secs(1));
            // Even a slow draw can separate the two events. Managed geometry must not win.
            assert_eq!(size.size_at(at + Duration::from_secs(1)), (860, 480));
            size.observe((860, 480), managed, true, at + Duration::from_secs(2));
            size.observe((860, 480), normal, true, at + Duration::from_secs(2));
            assert_eq!(size.size_at(at + Duration::from_secs(2)), (860, 480));
        }
    }

    #[test]
    fn x11_property_first_preserves_a_rapid_resize_and_ignores_managed_exit() {
        let at = Instant::now();
        let normal = platform::WindowState::default();
        let managed = platform::WindowState { maximized: true, ..normal };
        let mut size = NormalSize::new((1029, 592));
        size.observe((860, 480), normal, true, at);
        size.observe((860, 480), managed, true, at + Duration::from_millis(1));
        size.observe((1400, 1000), managed, true, at + Duration::from_millis(2));
        assert_eq!(size.size_at(at + Duration::from_millis(2)), (860, 480));
        size.observe((1400, 1000), normal, true, at + Duration::from_secs(1));
        size.observe((1400, 1000), normal, true, at + Duration::from_secs(1));
        assert_eq!(size.size_at(at + Duration::from_secs(1)), (860, 480));
        size.observe((860, 480), normal, true, at + Duration::from_secs(1));
        size.observe((800, 440), normal, true, at + Duration::from_secs(1));
        assert_eq!(size.size_at(at + Duration::from_secs(1)), (800, 440));
    }

    #[test]
    fn restored_seed_and_paired_wayland_configures_keep_normal_geometry() {
        let at = Instant::now();
        let normal = platform::WindowState::default();
        let managed = platform::WindowState { fullscreen: true, ..normal };
        let mut restored = NormalSize::new((860, 480));
        restored.observe((1400, 1000), normal, true, at);
        restored.observe((1400, 1000), managed, true, at);
        assert_eq!(restored.size_at(at), (860, 480));

        let mut wayland = NormalSize::new((1029, 592));
        wayland.observe((860, 480), normal, false, at);
        wayland.observe((1400, 1000), managed, false, at);
        assert_eq!(wayland.size_at(at), (860, 480));
        wayland.observe((800, 440), normal, false, at);
        assert_eq!(wayland.size_at(at), (800, 440));
    }

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("finder-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn missing_folders_fall_back_to_the_nearest_ancestor() {
        let d = tmp("fallback");
        std::fs::create_dir_all(d.join("a/b")).unwrap();
        std::fs::write(d.join("a/b/keep.txt"), b"x").unwrap();
        assert_eq!(nearest_existing(&d.join("a/b/gone/deeper")), d.join("a/b"));
        let mut loc = Location { folder: d.join("a/b/gone"), selection: vec!["x".into()], scroll: 40.0, ..Default::default() };
        loc.check();
        assert_eq!(loc.folder, d.join("a/b"));
        assert!(loc.selection.is_empty() && loc.scroll == 0.0);
        // In an existing folder only names that still exist stay selected.
        let mut loc = Location { folder: d.join("a/b"), selection: vec!["keep.txt".into(), "gone.txt".into(), "../a".into()], cursor: Some("gone.txt".into()), ..Default::default() };
        loc.check();
        assert_eq!(loc.selection, vec!["keep.txt".to_string()]);
        assert_eq!(loc.cursor, None);
        // Relative (damaged) paths go home.
        assert_eq!(nearest_existing(Path::new("relative/path")), home());
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn split_tab_round_trips_through_toml() {
        let mut p = Pane::new(Place::Tag(2));
        p.view = ViewMode::List;
        p.sort = SortKey::DateModified;
        p.ascending = false;
        p.sel.set_single("one".into());
        let mut other = Pane::new(Place::Path(PathBuf::from("/tmp")));
        other.view = ViewMode::Columns;
        let mut sp = Split::new(other);
        sp.other_left = true;
        sp.ratio = 0.36;
        let t = Tab::capture(&p, Some(&sp));
        assert_eq!(t.focused, 1);
        assert_eq!(t.panes[0].folder, PathBuf::from("/tmp"));
        assert_eq!(t.panes[1].place(), Place::Tag(2));
        let w = Window { tabs: vec![t.clone(), Tab { panes: vec![Location { folder: "/".into(), ..Default::default() }], focused: 0, ratio: 0.5 }], selected: 1, terminal: Terminal { visible: true, fraction: 0.5, follow: false }, ..Default::default() };
        let s = Session::new(vec![w]);
        let text = toml::to_string_pretty(&s).unwrap();
        let back = Session::parse(&text).unwrap();
        assert_eq!(back, s);
        assert_eq!(back.windows[0].tabs[0], t);
        assert_eq!(back.windows[0].tabs[0].panes[1].selection, vec!["one".to_string()]);
    }

    #[test]
    fn damaged_or_future_files_are_not_restored() {
        assert!(Session::parse("windows = 3").is_none());
        assert!(Session::parse("version = 99\n").is_none());
        // Windows without tabs are dropped; unknown fields are ignored.
        let s = Session::parse("version = 1\nfuture = true\n[[windows]]\nwidth = 800\n").unwrap();
        assert!(s.windows.is_empty());
        // Missing fields take defaults.
        let s = Session::parse("[[windows]]\n[[windows.tabs]]\n[[windows.tabs.panes]]\nfolder = \"/\"\n").unwrap();
        assert_eq!(s.windows[0].size(), (1029, 592));
        assert_eq!(s.windows[0].tabs[0].panes[0].view, ViewMode::Icons);
    }

    #[test]
    fn restore_waits_for_the_listing_and_respects_user_changes() {
        let mut p = Pane::new(Place::Path(PathBuf::from("/")));
        p.view = ViewMode::List;
        let r = PaneRestore { selection: vec!["etc".into()], cursor: Some("etc".into()), scroll: 120.0 };
        // Names that aren't listed are skipped; scroll applies while untouched.
        r.clone().apply(&mut p);
        assert!(p.sel.is_empty());
        assert_eq!(p.list.scroll.y.pos, 120.0);
        p.list.scroll.y.pos = 10.0;
        r.apply(&mut p);
        assert_eq!(p.list.scroll.y.pos, 10.0);
    }
}
