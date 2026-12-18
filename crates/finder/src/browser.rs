//! A Finder browser window: toolbar, sidebar, content view, keyboard navigation.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gfx::{Color, FontSpec, Rect, pt, rect};
use platform::{Key, Waker, WindowId, WindowState};
use ui::anim::Spring;
use ui::theme::metrics as m;
use ui::{Id, Request, Ui};

use crate::chrome::{self, SegItem};
use crate::commands::{self, Cmd, MenuRequest, SelectionInfo, ShareTarget};
use crate::model::{Folder, SortKey, ViewMode, display_name, home_dir};
use crate::sidebar::{Place, Sidebar, SidebarAction};
use crate::views::column::ColumnAction;
use crate::views::list::ListAction;
use crate::alert::Alert;
use crate::views::{Rename, ViewAction, ViewCtx};

/// Things a browser window asks the application to do.
pub enum AppAction {
    TerminalPaste,
    TerminalFollow(bool),
    /// Run a file operation (the app owns the engine and the undo stack).
    Job(fsx::JobSpec),
    /// Paste files from the clipboard into a folder (move instead of copy with ⌥).
    Paste { dest: PathBuf, mv: bool },
    /// Answers to sheets raised by running jobs.
    AnswerConflict { key: u64, is_dir: bool, button: usize, all: bool },
    Authenticate { key: u64, request: Option<elevate::Request> },
    AnswerError { key: u64, choice: fsx::ErrorChoice, all: bool },
    /// Begin dragging these files out of the window.
    StartDrag(Vec<PathBuf>),
    /// Drag items out of the archive being browsed (`entries` are paths inside it).
    ArchiveDrag { archive: PathBuf, entries: Vec<PathBuf> },
    /// Mount a volume (by monitor id) and show it.
    Mount(String),
    Connect(crate::servers::Request),
    /// Run a search for this window (replaces its previous one).
    Search(crate::search_ui::SearchRequest),
    SaveSearch(search::SavedSearch),
    OpenAtLine(PathBuf, u64, usize),
    /// Palette results for this text (the app has the index and open history).
    PaletteQuery(String),
    /// Unmount/eject a volume (monitor id, or by mount point when there's no monitor).
    Eject { id: Option<String>, path: PathBuf },
    Undo,
    Redo,
    /// Toggle Quick Look for these items, starting at the given index.
    QuickLook(Vec<fsx::Entry>, usize),
    GetInfo(Vec<fsx::Entry>),
    /// File ▸ Show Disk Usage for this folder.
    DiskUsage(PathBuf),
    /// Add a folder to the sidebar's Favorites (saved in the settings).
    AddFavorite(PathBuf),
    /// An app-level command (View Options, Settings, …).
    Command(Cmd),
    /// Empty Trash with a count that may be out of date: recount on the worker first, then
    /// finish with `BrowserWindow::empty_trash`.
    CountTrashThenEmpty,
    /// The startup offer to become the default file manager was answered.
    OfferDefaultAnswer { make: bool, dont_ask: bool },
    /// Favorites dragged into a new order (keys from `sidebar::fav_key`).
    SidebarOrder(Vec<String>),
    /// Sidebar ▸ Remove from Sidebar.
    RemoveFromSidebar(Place),
    /// Collect the items of a virtual place.
    LoadPlace { place: Place, generation: u64 },
    NewWindow(PathBuf),
    Clipboard(Vec<(String, Vec<u8>)>),
}

/// Messages delivered to the event loop from worker threads.
#[allow(clippy::large_enum_variant)]
pub enum AppMsg {
    /// The saved session was read at launch (None: nothing to restore). See `session.rs`.
    Session(Option<Box<crate::session::Session>>),
    AirDrop(WindowId),
    /// Quick Actions: discovery, `test` commands and finished runs (see `quick.rs`).
    Quick(crate::quick::Msg),
    /// Whether authenticated operations are available was checked (see `admin::probe`).
    AdminProbed,
    /// An authenticated Get Info change finished (window, result).
    InfoElevated { win: WindowId, result: Result<elevate::Completed, elevate::ErrorInfo> },
    /// A Disk Usage snapshot (see `usage.rs`).
    Usage { win: WindowId, snap: fsx::UsageSnapshot },
    /// A calculated folder size for a list view (View Options ▸ "Calculate all sizes").
    DirSize { win: WindowId, result: fsx::FolderSizeResult },
    /// A detailed subtree for a zoomed Disk Usage folder.
    UsageDetail { win: WindowId, rel: PathBuf, node: Option<fsx::UsageNode>, seq: u64 },
    Archive { win: WindowId, generation: u64, event: fsx::ListEvent },
    ArchiveCached(crate::archives::Request, Result<Vec<fsx::Entry>, fsx::FsError>),
    SettingsTools,
    Terminal(WindowId, crate::terminal::Message),
    Git(crate::git::Message),
    Dir { win: WindowId, ev: fsx::DirEvent },
    FreeSpace { win: WindowId, generation: u64, bytes: Option<u64> },
    Thumb(crate::thumbs::ThumbReady),
    QuickLook(crate::quicklook::Loaded),
    /// A launch was forwarded from another process (see `LaunchInbox`).
    Launch,
    FolderSize { win: WindowId, size: crate::getinfo::FolderSize },
    /// The file chooser portal queued a request (see `--portal-backend`).
    Chooser,
    Ops(crate::jobs::OpsMsg),
    /// Wake-up with nothing to do (background services).
    Redraw,
    Volumes(Vec<desktop::volumes::Volume>),
    SearchHits { win: WindowId, generation: u64, entries: Vec<fsx::Entry>, replace: bool, done: bool, total: usize, warnings: Vec<String> },
    PaletteHits { win: WindowId, text: String, hits: Vec<search::PaletteHit>, files: bool },
    GrepHits { win: WindowId, generation: u64, files: Vec<search::FileMatches>, done: bool, note: Option<String> },
    VolumeOp { win: WindowId, op: crate::app::VolumeOp, result: Result<Option<PathBuf>, Box<desktop::Error>> },
    /// Show an informational alert in a window (results of background work).
    Alert { win: WindowId, title: String, message: String },
    /// The application index finished loading.
    AppsReady,
    /// Trash items older than 30 days to delete (Settings ▸ Advanced).
    PurgeTrash(Vec<PathBuf>),
    /// The default file manager status was computed.
    DefaultStatus(crate::defaultfm::Status),
    /// Making (`make`) or restoring the default file manager finished. `win`: the browser
    /// window that asked (None: Settings).
    DefaultFmDone { win: Option<WindowId>, make: bool, result: Result<(), String> },
    /// Go to Folder: the path checked (Some(true) folder, Some(false) file, None missing).
    GoTo { win: WindowId, path: PathBuf, is_dir: Option<bool> },
    /// Connect to Server finished.
    Connected { win: WindowId, id: u64, result: Box<desktop::Result<desktop::volumes::gio::ConnectOutcome>> },
    Servers(Arc<desktop::servers::ServerList>),
    /// Items of a virtual place.
    PlaceHits { win: WindowId, generation: u64, entries: Vec<fsx::Entry>, replace: bool, done: bool },
    /// The Trash was recounted (see `trashstate.rs`): `changed` when it went full↔empty or the
    /// mount table changed; `then` lists windows waiting to empty it with the true count.
    TrashState { changed: bool, then: Vec<WindowId> },
}

pub use crate::pane::{Pane, Split, WinTab};

/// What an open alert is about, so its answer can be acted on.
#[derive(Clone, Debug)]
pub enum AlertKind {
    TerminalPaste,
    Info,
    /// Confirm changing a file's extension: (old name, new name, old ext, new ext).
    ChangeExtension { old: Arc<str>, new: String },
    /// Confirm a name starting with a dot (the item becomes hidden).
    DotName { old: Arc<str>, new: String },
    /// Save panel: confirm replacing an existing file.
    ReplaceInPanel(PathBuf),
    Conflict { key: u64, is_dir: bool },
    Authenticate { key: u64, request: elevate::Request },
    ConfirmAdminDelete { key: u64, request: elevate::Request },
    JobError { key: u64, choices: Vec<fsx::ErrorChoice> },
    ConfirmDelete(Vec<PathBuf>),
    ConfirmEmptyTrash,
    /// The startup offer to become the default file manager.
    OfferDefault,
}

pub struct BrowserWindow {
    pub discovery: Option<crate::airdrop::Discovery>,
    archive_roots: ahash::AHashSet<PathBuf>,
    pub archive_prompts: std::collections::VecDeque<crate::archives::Password>,
    pub terminal: crate::terminal::Drawer,
    pub batch: Option<crate::batch::Sheet>,
    pub id: WindowId,
    /// The last context menu that can show Quick Actions (spec §7).
    pub quick_menu: Option<crate::quick::QuickMenu>,
    /// Mount points with (remote, removable), for Quick Action conditions.
    mounts: Vec<(PathBuf, bool, bool)>,
    /// Go to Folder / Connect to Server sheet.
    pub go_sheet: Option<crate::gosheet::GoSheet>,
    /// Pointer position of a drag over this window (drop highlight, spring-loading).
    pub dnd_pos: Option<gfx::Point>,
    /// Drop targets drawn in the last frame.
    drop_zones: Vec<crate::views::DropZone>,
    /// Folder the drag has rested on, and since when (spring-loaded folders).
    spring: Option<(PathBuf, f64)>,
    /// Destination chosen when the drop happened (its data arrives later).
    pub pending_drop: Option<crate::views::DropDest>,
    /// Window state (activation, fullscreen...) as of the current frame.
    pub state: WindowState,
    /// The focused pane of the active window tab (see `pane.rs` for the structure). Other
    /// window tabs live in `others`; the active one sits at `tab_index` in the full order
    /// (others[..tab_index], active, others[tab_index..]).
    pub pane: Pane,
    /// The active tab's second pane while split (View ▸ Show Split View).
    pub split: Option<Split>,
    pub others: Vec<WinTab>,
    pub tab_index: usize,
    /// Where the last closed split pane was (a new split opens there).
    last_split_place: Option<Place>,
    /// The divider's grab zone as drawn last frame.
    divider_zone: Option<Rect>,
    pub sidebar: Sidebar,
    pub show_path_bar: bool,
    pub show_status_bar: bool,
    pub show_tab_bar: bool,
    pub show_hidden: bool,
    pub(crate) waker: Waker,
    generation: u64,
    /// Set when the window should close.
    pub close: bool,
    blur_region: Option<Rect>,
    /// A menu to show after this frame.
    pub menu_request: Option<MenuRequest>,
    pub actions: Vec<AppAction>,
    pub alert: Option<Alert<AlertKind>>,
    /// Open/Save panel mode (file chooser for other apps).
    pub panel: Option<crate::panel::Panel>,
    /// Vertical offset of the toolbar/sidebar (save panels have the name field above them).
    top_off: f32,
    /// The in-window menu bar is showing (it stays while one of its menus is open).
    bar_shown: bool,
    bar_hold: bool,
    /// The clipboard holds files (set by the app from clipboard offers).
    pub paste_count: usize,
    /// Sidebar item a context menu was opened for.
    sidebar_ctx: Option<Place>,
    pub palette: Option<crate::palette::Palette>,
    /// The "Tags…" editor sheet.
    pub tag_sheet: Option<crate::tagsheet::TagSheet>,
    /// Keep folders on top when sorting by name (Settings ▸ Advanced).
    pub folders_on_top: bool,
    /// The icon size changed by dragging (saved once the drag ends).
    pub view_dirty: bool,
    pub git_available: bool,
    pub defaults: crate::prefs::ViewDefaults,
    /// Settings ▸ General and Advanced.
    pub general: crate::prefs::General,
    /// Scope of the last search ("Use the Previous Search Scope").
    last_search_in_folder: Option<bool>,
    vim_prefix: Option<(char, f64, u64)>,
    /// Vim selection mode, keyed by (pane uid, active folder generation) (see `vim.rs`).
    vim: Option<((u64, u64), crate::vim::Mode)>,
    /// Size of the window when it was last neither maximized, full screen nor tiled (session
    /// restore reopens it at this size).
    pub normal_size: crate::session::NormalSize,
}

/// Height of the Trash header line.
const TRASH_HEADER_H: f32 = 30.0;

/// Places whose items are collected (not a directory listing).
pub fn is_virtual_place(p: &Place) -> bool {
    matches!(p, Place::Recents | Place::Applications | Place::Network | Place::Tag(_) | Place::AirDrop)
}

pub(crate) fn place_path(p: &Place) -> Option<PathBuf> {
    match p {
        Place::Path(p) => Some(p.clone()),
        Place::Trash => {
            let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| home_dir().map(|h| h.join(".local/share")))?;
            Some(base.join("Trash/files"))
        }
        _ => None,
    }
}

/// The view a folder opens in, as in Finder: "Always open in" on the folder wins, then the
/// parent's "Browse in", then the view the folder was last shown in, and a folder never seen
/// before opens in the default view (View Options ▸ Use as Defaults). The window's current
/// view never carries over into another folder.
pub fn folder_view_mode(own: Option<&crate::prefs::FolderView>, parent_browse: Option<ViewMode>, default: ViewMode) -> ViewMode {
    match own {
        Some(v) if v.always => v.view,
        _ if parent_browse.is_some() => parent_browse.unwrap_or(default),
        Some(v) => v.view,
        None => default,
    }
}

pub fn place_title(p: &Place, path: &Path) -> String {
    match p {
        Place::Recents => "Recents".into(),
        Place::Applications => "Applications".into(),
        Place::Trash => "Trash".into(),
        Place::Network => "Network".into(),
        Place::AirDrop => "AirDrop".into(),
        Place::Tag(i) => crate::sidebar::TAG_NAMES[*i].into(),
        Place::Path(_) | Place::Volume(_) => display_name(path),
        Place::Saved(n) | Place::Server(n) => n.clone(),
    }
}

impl BrowserWindow {
    pub fn new(id: WindowId, waker: Waker, start: PathBuf) -> BrowserWindow {
        let place = Place::Path(start.clone());
        let mut w = BrowserWindow {
            discovery: None,
            terminal: Default::default(),
            id,
            state: WindowState::default(),
            pane: Pane::new(place.clone()),
            split: None,
            others: Vec::new(),
            last_split_place: None,
            divider_zone: None,
            tab_index: 0,
            sidebar: Sidebar::new(),
            show_path_bar: false,
            show_status_bar: false,
            show_tab_bar: false,
            show_hidden: false,
            waker,
            generation: 0,
            close: false,
            blur_region: None,
            menu_request: None,
            actions: Vec::new(),
            alert: None,
            panel: None,
            top_off: 0.0,
            bar_shown: false,
            bar_hold: false,
            paste_count: 0,
            sidebar_ctx: None,
            palette: None,
            tag_sheet: None,
            batch: None,
            archive_roots: Default::default(),
            archive_prompts: Default::default(),
            go_sheet: None,
            quick_menu: None,
            mounts: Vec::new(),
            dnd_pos: None,
            drop_zones: Vec::new(),
            spring: None,
            pending_drop: None,
            folders_on_top: false,
            view_dirty: false,
            git_available: false,
            defaults: Default::default(),
            general: Default::default(),
            last_search_in_folder: None,
            vim_prefix: None,
            vim: None,
            normal_size: Default::default(),
        };
        w.load(place, None);
        w
    }

    pub(crate) fn load(&mut self, place: Place, select: Option<Arc<str>>) {
        self.pane.query = None;
        self.pane.filter = None;
        self.pane.search = None;
        self.pane.pending_rename = None;
        self.pane.rename = None;
        self.generation += 1;
        let gen_ = self.generation;
        let path = place_path(&place).unwrap_or_else(|| home_dir().unwrap_or_else(|| PathBuf::from("/")));
        let mut folder = Folder::new(path.clone(), gen_);
        let win = self.id;
        let archive = if matches!(place, Place::Path(_)) {
            path.ancestors().find(|p| self.archive_roots.contains(*p))
        } else { None };
        let previous = self.pane.archive.take();
        if let Some(root) = archive {
            let state = previous.filter(|a| a.path == root).unwrap_or_else(|| {
                crate::archives::Archive::start(root.to_owned(), win, gen_, self.waker.clone(), None)
            });
            state.fill(&mut folder, None);
            self.pane.archive = Some(state);
        } else if place == Place::AirDrop {
            // The visible pane starts its own bounded discovery, never a home-directory listing.
            folder.loading = false;
        } else if is_virtual_place(&place) {
            // Recents, Applications, Network and tags are collected off the UI thread.
            folder.keep_order = place == Place::Recents;
            self.actions.push(AppAction::LoadPlace { place: place.clone(), generation: gen_ });
        } else {
            let waker = self.waker.clone();
            folder.handle = Some(fsx::open_dir(path.clone(), gen_, Arc::new(move |ev| waker.send(AppMsg::Dir { win, ev }))));
            // statvfs can block on network mounts, so it runs on a short-lived thread.
            let waker = self.waker.clone();
            let p2 = path.clone();
            std::thread::Builder::new()
                .name("statvfs".into())
                .spawn(move || waker.send(AppMsg::FreeSpace { win, generation: gen_, bytes: free_space(&p2) }))
                .ok();
        }
        self.pane.free_space = None;
        self.apply_folder_view(&place, &path);
        folder.group_by = self.pane.group;
        self.pane.folder = folder;
        self.pane.place = place;
        self.pane.sel.clear();
        if let Some(s) = select {
            self.pane.sel.set_single(s);
        }
        self.pane.icon.scroll = ui::Scroller::new();
        self.pane.list.scroll = ui::Scroller::new();
        self.pane.columns.reset();
    }

    /// The filter is cleared on navigation: it slides up with nothing to filter.
    fn dismiss_filter(&mut self) {
        if let Some(f) = self.pane.filter.as_mut() {
            f.closing = true;
            f.focused = false;
        }
    }

    /// Use the view options remembered for `path` (sort, groups, icon size and the view it
    /// was last shown in; see `folder_view_mode`).
    fn apply_folder_view(&mut self, place: &Place, path: &Path) {
        if !matches!(place, Place::Path(_)) {
            return;
        }
        let defaults = &self.defaults;
        self.pane.show_git = defaults.show_git;
        self.pane.calc_sizes = defaults.calculate_all_sizes;
        self.pane.list.restore_columns(&defaults.list_columns);
        self.pane.icon.show_preview = defaults.show_icon_preview;
        self.pane.group = defaults.group;
        self.pane.sort = defaults.sort;
        self.pane.ascending = defaults.ascending.unwrap_or_else(|| defaults.sort.default_ascending());
        self.pane.icon.icon_size = defaults.icon_size.clamp(16.0, 512.0);
        self.pane.icon.label_font = FontSpec::regular(defaults.text_size.clamp(10.0, 16.0));
        let fv = crate::prefs::folder_views();
        let parent_browse = path.parent().and_then(|p| fv.get(p)).filter(|v| v.browse).map(|v| v.view);
        if let Some(v) = fv.get(path) {
            self.pane.show_git = v.show_git.unwrap_or(defaults.show_git);
            self.pane.calc_sizes = v.calc_sizes.unwrap_or(defaults.calculate_all_sizes);
            self.pane.icon.show_preview = v.show_preview.unwrap_or(defaults.show_icon_preview);
            if !v.list_columns.is_empty() {
                self.pane.list.restore_columns(&v.list_columns);
            }
            self.pane.sort = v.sort;
            self.pane.ascending = v.ascending;
            self.pane.group = v.group;
            if let Some(s) = v.icon_size {
                self.pane.icon.icon_size = s.clamp(16.0, 512.0);
            }
            if let Some(s) = v.text_size {
                self.pane.icon.label_font = FontSpec::regular(s.clamp(10.0, 16.0));
            }
        }
        self.pane.view = folder_view_mode(fv.get(path), parent_browse, defaults.default_view);
    }

    /// Remember the current view options for this folder (see `apply_folder_view`).
    pub fn remember_view(&mut self) {
        let Place::Path(p) = &self.pane.place else { return };
        let mut fv = crate::prefs::folder_views();
        let old = fv.get(p).cloned();
        let t = &self.pane;
        fv.set(
            p,
            crate::prefs::FolderView {
                view: t.view,
                show_git: Some(t.show_git),
                calc_sizes: Some(t.calc_sizes),
                list_columns: t.list.column_settings(),
                show_preview: Some(t.icon.show_preview),
                sort: t.sort,
                ascending: t.ascending,
                icon_size: Some(t.icon.icon_size),
                group: t.group,
                text_size: Some(t.icon.label_font.size),
                always: old.as_ref().is_some_and(|o| o.always),
                browse: old.as_ref().is_some_and(|o| o.browse),
            },
        );
        fv.flush();
    }

    /// View Options checkboxes: (always open in, browse in) for the current folder.
    pub fn folder_flags(&self) -> Option<(bool, bool)> {
        let Place::Path(p) = &self.pane.place else { return None };
        Some(crate::prefs::folder_views().get(p).map(|v| (v.always, v.browse)).unwrap_or((false, false)))
    }

    pub fn set_folder_flags(&mut self, always: bool, browse: bool) {
        self.remember_view();
        let Place::Path(p) = &self.pane.place else { return };
        let mut fv = crate::prefs::folder_views();
        if let Some(mut v) = fv.get(p).cloned() {
            v.always = always;
            v.browse = browse;
            fv.set(p, v);
            fv.flush();
        }
    }

    /// Start loading `path` as an extra folder (column view columns).
    fn open_folder(&mut self, path: PathBuf) -> Folder {
        self.generation += 1;
        let g = self.generation;
        let mut f = Folder::new(path.clone(), g);
        let waker = self.waker.clone();
        let win = self.id;
        if let Some(a) = &self.pane.archive {
            a.fill(&mut f, None);
            return f;
        }
        f.handle = Some(fsx::open_dir(path, g, Arc::new(move |ev| waker.send(AppMsg::Dir { win, ev }))));
        f
    }

    fn apply_column_actions(&mut self, ca: Vec<ColumnAction>) {
        for a in ca {
            match a {
                ColumnAction::Open { after, path } => {
                    if self.pane.columns.cols.get(after).is_some_and(|c| c.folder.path == path) && self.pane.columns.cols.len() == after + 1 {
                        continue;
                    }
                    let f = self.open_folder(path);
                    self.pane.columns.set_child(after, f);
                }
                ColumnAction::Truncate { after } => self.pane.columns.truncate(after),
            }
        }
    }

    /// Navigate to a place, recording history.
    pub fn go(&mut self, place: Place) {
        if place == self.pane.place {
            if place == Place::AirDrop {
                self.end_search();
                self.discovery = None;
            }
            return;
        }
        if let Place::Saved(name) = &place {
            self.open_saved_search(name);
            return;
        }
        if let Place::Server(uri) = place {
            if let Some(uri) = crate::servers::address(&uri) {
                self.connect_server(crate::servers::Request::new(uri));
            }
            return;
        }
        if let Place::Volume(id) = place {
            // Mount first; the app navigates here when the mount point is known.
            self.actions.push(AppAction::Mount(id));
            return;
        }
        self.pane.history.push(self.pane.place.clone());
        self.load(place, None);
    }

    fn connect_server(&mut self, request: crate::servers::Request) {
        let mut sheet = crate::servers::ServerSheet::new(&self.sidebar.servers);
        sheet.wait(&request);
        self.go_sheet = Some(crate::gosheet::GoSheet::Server(Box::new(sheet)));
        self.actions.push(AppAction::Connect(request));
    }

    pub fn go_path(&mut self, p: PathBuf, select: Option<Arc<str>>) {
        self.pane.history.push(self.pane.place.clone());
        self.load(Place::Path(p), select);
    }

    pub fn back(&mut self) {
        if let Some(p) = self.pane.history.back(self.pane.place.clone()) {
            self.load(p, None);
        }
    }
    pub fn forward(&mut self) {
        if let Some(p) = self.pane.history.forward(self.pane.place.clone()) {
            self.load(p, None);
        }
    }

    pub fn enclosing(&mut self) {
        let cur = self.pane.folder.path.clone();
        if let Some(parent) = cur.parent() {
            let name: Option<Arc<str>> = cur.file_name().map(|n| Arc::from(n.to_string_lossy().as_ref()));
            self.go_path(parent.to_path_buf(), name);
        }
    }

    /// Every pane of every window tab: the focused one first, then the active tab's other one,
    /// then the inactive tabs' panes. The bool says whether it is on screen.
    pub(crate) fn all_panes_mut(&mut self) -> Vec<(&mut Pane, bool)> {
        let mut v: Vec<(&mut Pane, bool)> = vec![(&mut self.pane, true)];
        if let Some(sp) = self.split.as_mut() {
            v.push((&mut sp.other, true));
        }
        for t in self.others.iter_mut() {
            v.push((&mut t.pane, false));
            if let Some(sp) = t.split.as_mut() {
                v.push((&mut sp.other, false));
            }
        }
        v
    }

    /// The pane showing the folder (or search results) of `generation`.
    pub fn pane_by_generation(&mut self, generation: u64) -> Option<(&mut Pane, bool)> {
        self.all_panes_mut().into_iter().find(|(p, _)| p.folder.generation == generation)
    }

    /// Run `f` with the unfocused pane swapped into `self.pane` (None when not split). `f` must
    /// not change `self.split`.
    pub fn with_other<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> Option<R> {
        let mut sp = self.split.take()?;
        std::mem::swap(&mut self.pane, &mut sp.other);
        self.split = Some(sp);
        let r = f(self);
        if let Some(sp) = self.split.as_mut() {
            std::mem::swap(&mut self.pane, &mut sp.other);
        }
        Some(r)
    }

    pub fn on_dir_event(&mut self, ev: fsx::DirEvent) -> bool {
        let g = dir_event_generation(&ev);
        for (p, shown) in self.all_panes_mut() {
            if let Some(c) = p.columns.folder_mut(g) {
                if c.folder.apply(ev) {
                    c.sel.retain_existing(&c.folder);
                }
                return shown;
            }
            if p.folder.generation == g {
                // Changed subfolders are measured again ("Calculate all sizes"). Only a new
                // modification time or identity counts: walking a folder updates its access
                // time, which must not start another walk.
                if let (Some(sz), fsx::DirEvent::Upsert { entries, .. }) = (p.sizes.as_mut(), &ev) {
                    let dirs: Vec<Arc<str>> = entries
                        .iter()
                        .filter(|e| e.is_dir())
                        .filter(|e| p.folder.find(&e.name).map(|i| &p.folder.entries[i]).is_none_or(|old| old.modified != e.modified || old.ino != e.ino))
                        .map(|e| e.name.clone())
                        .collect();
                    sz.invalidate(&dirs);
                }
                let changed = p.folder.apply(ev);
                if changed {
                    p.sel.retain_existing(&p.folder);
                    p.apply_pending_selection();
                }
                return changed && shown;
            }
        }
        false
    }

    /// A calculated folder size (list view): applied to the pane showing that generation.
    pub fn on_dir_size(&mut self, r: fsx::FolderSizeResult) -> bool {
        match self.pane_by_generation(r.generation) {
            Some((p, shown)) => crate::dirsizes::deliver(&mut p.folder, r) && shown,
            None => false,
        }
    }

    pub fn on_free_space(&mut self, generation: u64, bytes: Option<u64>) -> bool {
        match self.pane_by_generation(generation) {
            Some((p, shown)) => {
                p.free_space = bytes;
                shown
            }
            None => false,
        }
    }

    pub fn tab_count(&self) -> usize {
        self.others.len() + 1
    }

    /// Make tab `i` (in display order) the active one.
    pub fn select_tab(&mut self, i: usize) {
        if i == self.tab_index || i >= self.tab_count() {
            return;
        }
        self.pane.rename = None;
        let j = if i > self.tab_index { i - 1 } else { i };
        let new = self.others.remove(j);
        let old = WinTab { pane: std::mem::replace(&mut self.pane, new.pane), split: std::mem::replace(&mut self.split, new.split) };
        // Old tab goes back to its slot; indices of `others` shift accordingly.
        let slot = if i > self.tab_index { self.tab_index } else { self.tab_index - 1 };
        self.others.insert(slot.min(self.others.len()), old);
        self.tab_index = i;
        self.pane.rename = None;
    }

    /// Open `place` in a new tab after the current one and switch to it.
    pub fn new_tab(&mut self, place: Place) {
        let mut t = Pane::new(place.clone());
        t.view = self.pane.view;
        let old = WinTab { pane: std::mem::replace(&mut self.pane, t), split: self.split.take() };
        self.others.insert(self.tab_index, old);
        self.tab_index += 1;
        self.load(place, None);
    }

    /// Places and views of every tab (their focused panes), in tab order (Merge All Windows).
    pub fn tab_places(&self) -> Vec<(Place, ViewMode)> {
        let mut v: Vec<(Place, ViewMode)> = self.others.iter().map(|t| (t.pane.place.clone(), t.pane.view)).collect();
        v.insert(self.tab_index.min(v.len()), (self.pane.place.clone(), self.pane.view));
        v
    }

    /// Add tabs at the end (Merge All Windows), keeping the current tab active.
    pub fn adopt_tabs(&mut self, tabs: Vec<(Place, ViewMode)>) {
        if tabs.is_empty() {
            return;
        }
        let keep = self.tab_index;
        for (place, view) in tabs {
            self.select_tab(self.tab_count() - 1);
            self.new_tab(place);
            self.pane.view = view;
        }
        self.select_tab(keep);
        self.show_tab_bar = true;
    }

    /// Close tab `i`; closing the last tab closes the window.
    pub fn close_tab(&mut self, i: usize) {
        if self.tab_count() <= 1 {
            self.close = true;
            return;
        }
        let take = |this: &mut Self, t: WinTab| {
            this.pane = t.pane;
            this.split = t.split;
        };
        if i == self.tab_index {
            // Activate the tab to the right, or the left one when closing the last.
            if self.tab_index < self.others.len() {
                let t = self.others.remove(self.tab_index);
                take(self, t);
            } else {
                let t = self.others.remove(self.tab_index - 1);
                take(self, t);
                self.tab_index -= 1;
            }
        } else if i < self.tab_index {
            self.others.remove(i);
            self.tab_index -= 1;
        } else {
            self.others.remove(i - 1);
        }
    }

    /// Titles of all tabs (their focused panes) in display order.
    fn tab_titles(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::with_capacity(self.tab_count());
        for (i, t) in self.others.iter().enumerate() {
            if i == self.tab_index {
                v.push(self.pane.title());
            }
            v.push(t.pane.title());
        }
        if self.tab_index >= self.others.len() {
            v.push(self.pane.title());
        }
        v
    }

    /// Whether the window shows two panes (not counting one sliding out).
    pub fn is_split(&self) -> bool {
        self.split.as_ref().is_some_and(|s| !s.closing)
    }

    /// View ▸ Show/Hide Split View. Opening adds a pane on the trailing side at the place the
    /// previous split showed (else this folder); closing keeps the focused pane. Both slide.
    pub fn toggle_split(&mut self) {
        if self.panel.is_some() {
            return;
        }
        match self.split.as_mut() {
            Some(sp) if !sp.closing => {
                sp.closing = true;
                sp.drag = None;
                self.last_split_place = Some(sp.other.place.clone()).filter(|p| matches!(p, Place::Path(_)));
            }
            Some(sp) => sp.closing = false, // reopened while sliding out
            None => {
                let place = match self.last_split_place.take() {
                    Some(Place::Path(p)) => Place::Path(p),
                    _ => self.pane.place.clone(),
                };
                let mut other = Pane::new(place.clone());
                other.view = self.pane.view;
                other.sort = self.pane.sort;
                other.ascending = self.pane.ascending;
                other.group = self.pane.group;
                other.list.columns.clone_from(&self.pane.list.columns);
                other.icon.icon_size = self.pane.icon.icon_size;
                other.icon.label_font = self.pane.icon.label_font;
                other.icon.show_preview = self.pane.icon.show_preview;
                self.split = Some(Split::new(other));
                self.with_other(|w| w.load(place, None));
            }
        }
    }

    /// F6 / ⌘⌥← / ⌘⌥→: move focus to the other pane.
    pub fn focus_other(&mut self) {
        if !self.is_split() {
            return;
        }
        // Leaving a pane commits its inline rename, like clicking elsewhere.
        if self.pane.rename.is_some() {
            self.commit_rename();
        }
        self.pane.pending_rename = None;
        if let Some(f) = self.pane.filter.as_mut() {
            f.focused = false;
        }
        if let Some(st) = self.pane.search.as_mut() {
            st.focused = false;
        }
        let Some(sp) = self.split.as_mut() else { return };
        std::mem::swap(&mut self.pane, &mut sp.other);
        sp.other_left = !sp.other_left;
    }

    /// Focus the left (`left`) or right pane.
    fn focus_side(&mut self, left: bool) {
        if self.split.as_ref().is_some_and(|s| !s.closing && s.other_left == left) {
            self.focus_other();
        }
    }

    fn open_items(&mut self, names: Vec<Arc<str>>) {
        if self.panel.is_some() {
            // In a panel, folders open in place and files are chosen.
            let first = names.first().and_then(|n| self.pane.folder.find(n)).map(|i| self.pane.folder.entries[i].clone());
            match first {
                Some(e) if e.is_dir() => self.go_path(e.path.to_path_buf(), None),
                Some(_) => self.panel_action(crate::panel::PanelAction::Accept),
                None => {}
            }
            return;
        }
        let mut dirs = Vec::new();
        let mut cached = Vec::new();
        for n in &names {
            let (folder, _) = self.pane.active_items();
            let Some(i) = folder.find(n) else { continue };
            let e = &folder.entries[i];
            if e.is_dir() {
                dirs.push(e.path.to_path_buf());
            } else if self.pane.archive.is_some() {
                cached.push(e.path.to_path_buf());
            } else if crate::archives::browsable(e) && self.pane.place != Place::Trash {
                let path = e.path.to_path_buf();
                if self.general.open_archives && names.len() == 1 {
                    self.archive_roots.insert(path.clone());
                    dirs.push(path);
                } else {
                    self.actions.push(AppAction::Job(fsx::JobSpec::Extract { archive: path, dest_dir: None }));
                }
            } else if e.path.extension().is_some_and(|x| x == "desktop") && {
                let waker = self.waker.clone();
                let win = self.id;
                crate::appdb::launch_desktop_file(&e.path, move |message| waker.send(AppMsg::Alert { win, title: "The application couldn’t be opened.".into(), message }))
            } {
                // Applications launch instead of opening their desktop file.
            } else {
                crate::launch::open_path(&e.path);
            }
        }
        if !cached.is_empty() {
            self.archive_cache(crate::archives::Purpose::Open, cached);
        }
        if let Some(d) = dirs.into_iter().next() {
            self.go_path(d, None);
        }
    }

    /// The two panes share chrome, but have separate hit regions, animations and scrolling.
    fn draw_pane(&mut self, ui: &mut Ui, area: Rect, top: f32, active: bool) -> Vec<ViewAction> {
        let salt = ui.set_id_salt(self.pane.uid);
        ui.push_clip(area, 0.0);
        let focused = self.state.activated && active;
        let airdrop = self.pane.showing_airdrop();
        let trash_header = self.pane.place == Place::Trash && self.pane.search.is_none() && self.panel.is_none();
        let filter_y = top + if trash_header { TRASH_HEADER_H } else { 0.0 };
        let ring = if active { self.vim_ring() } else { None };
        let tab = &mut self.pane;
        if tab.restore.is_some() && !tab.folder.loading && let Some(r) = tab.restore.take() {
            r.apply(tab);
        }
        tab.refresh_filter(self.show_hidden, self.folders_on_top);
        // Sorting by size re-sorts as folder sizes land, keeping the selected row where it is
        // on screen (so it never scrolls out of view).
        let resort = std::mem::take(&mut tab.folder.sizes_changed) && tab.sort == SortKey::Size;
        let anchor = if resort && tab.view == ViewMode::List {
            tab.sel.cursor.clone().filter(|c| tab.sel.contains(c)).or_else(|| tab.sel.items.iter().next().cloned())
                .and_then(|n| tab.folder.position(&n).map(|p| (n, tab.list.row_y(&tab.folder.groups, p))))
        } else {
            None
        };
        tab.folder.refresh_order(tab.sort, tab.ascending, self.show_hidden, self.folders_on_top && tab.sort == SortKey::Name, resort);
        if let Some((name, old_y)) = anchor
            && let Some(p) = tab.folder.position(&name)
        {
            let off = tab.list.scroll.offset().y;
            if old_y - off >= tab.top_inset - area.y && old_y - off <= area.h {
                let new_y = tab.list.row_y(&tab.folder.groups, p);
                tab.list.shift(new_y - old_y);
            }
        }
        let sizes_on = tab.calc_sizes && tab.view == ViewMode::List && tab.archive.is_none() && tab.search.is_none() && matches!(tab.place, Place::Path(_) | Place::Trash);
        tab.list.calc_sizes = sizes_on;
        let mut top_inset = filter_y;
        let mut progress = 0.0;
        if let Some(f) = &tab.filter {
            progress = ui.anim_from(Id::new("filter-open"), 0.0, if f.closing { 0.0 } else { 1.0 }, crate::motion::panel());
            if f.closing && progress <= 0.0 {
                tab.filter = None;
            } else {
                top_inset += crate::pane::FILTER_H * if crate::motion::reduced() { 1.0 } else { progress };
            }
        }
        let panel_ref = self.panel.as_ref();
        let enabled_fn = |e: &fsx::Entry| panel_ref.is_none_or(|p| p.enabled(e));
        let mut ctx = ViewCtx { folder: &tab.folder, sel: &mut tab.sel, focused, area, top_inset, cmd: crate::keymap::is_command(&ui.input.mods), shift: ui.input.mods.shift, rename: tab.rename.as_mut(), enabled: if panel_ref.is_some() { Some(&enabled_fn) } else { None }, ring };
        tab.rect = area;
        tab.top_inset = top_inset;
        let mut actions = Vec::new();
        let mut list_action = None;
        let mut col_actions = Vec::new();
        let grep_mode = tab.search.as_ref().is_some_and(|s| s.contents && !s.is_empty());
        let mut grep_open = None;
        let mut gallery_tags = false;
        match tab.view {
            _ if airdrop => {}
            _ if grep_mode => {
                if let Some(st) = tab.search.as_mut() {
                    grep_open = st.grep_view(ui, area, top_inset - area.y, 0.0, focused);
                }
            }
            ViewMode::Columns => actions = tab.columns.ui(ui, &mut ctx, self.show_hidden, &mut col_actions),
            ViewMode::Icons => actions = tab.icon.ui(ui, &mut ctx),
            ViewMode::Gallery => {
                let (a, ga) = tab.gallery.ui(ui, &mut ctx, area.right(), area.bottom());
                actions = a;
                match ga {
                    Some(crate::views::gallery::GalleryAction::EditTags) => gallery_tags = true,
                    Some(crate::views::gallery::GalleryAction::More(p)) => {
                        if let Some(c) = tab.sel.cursor.clone() {
                            actions.push(ViewAction::Context(Some(c), p));
                        }
                    }
                    None => {}
                }
            }
            ViewMode::List => {
                let (a, la) = tab.list.ui(ui, &mut ctx, tab.sort, tab.ascending);
                actions = a;
                list_action = la;
            }
        }
        // Folder sizes: rows on screen first, the rest after (a pane that doesn't show them
        // keeps no service).
        if sizes_on {
            let s = tab.sizes.get_or_insert_with(|| crate::dirsizes::PaneSizes::new(self.id, self.waker.clone()));
            s.tick(&mut tab.folder, tab.list.visible);
        } else if tab.sizes.is_some() {
            tab.sizes = None;
        }
        if !col_actions.is_empty() {
            self.apply_column_actions(col_actions);
        }
        if let Some((p, l, c)) = grep_open {
            self.actions.push(AppAction::OpenAtLine(p, l, c));
        }
        if gallery_tags {
            self.exec_now(Cmd::EditTags);
        }
        let tab = &mut self.pane;
        if let Some(ListAction::Sort(k)) = list_action {
            if k == tab.sort {
                tab.ascending = !tab.ascending;
            } else {
                tab.sort = k;
                tab.ascending = k.default_ascending();
            }
            tab.folder.refresh_order(tab.sort, tab.ascending, self.show_hidden, self.folders_on_top && tab.sort == SortKey::Name, true);
            self.remember_view();
        }
        if active && (self.view_dirty || self.pane.list.columns_changed) && !ui.input.left_down {
            self.pane.list.columns_changed = false;
            self.view_dirty = false;
            self.remember_view();
        }
        let tab = &mut self.pane;

        // Empty / error state.
        if !tab.folder.loading && tab.folder.order.is_empty() {
            let msg = match &tab.folder.error {
                Some(e) => e.message.clone(),
                None if tab.folder.filter().is_some() => "No Matching Items".into(),
                None => String::new(),
            };
            if !msg.is_empty() {
                let l = ui.layout(&msg, gfx::FontSpec::regular(13.0), gfx::TextOpts { max_width: Some((area.w - 80.0).max(100.0)), max_lines: 4, truncate: gfx::Truncate::End, align: gfx::Align::Center });
                let col = ui.theme.secondary;
                ui.text(&l, pt(area.center().x - l.width * 0.5, (top_inset + area.bottom() - l.height) * 0.5), col);
            }
        }

        // Scroll edge effect: content fades and blurs under the toolbar.
        let mut edge = ui.theme.glass_control();
        edge.refraction = 0.0;
        edge.edge = 0.0;
        edge.specular = 0.0;
        edge.chroma = 0.0;
        edge.tint = ui.theme.window_bg.with_alpha(0.55);
        edge.fade_bottom = 26.0;
        ui.glass(rect(area.x, self.top_off, area.w, top_inset - self.top_off + 14.0), 0.0, &edge);
        ui.glass_barrier();

        if airdrop {
            self.draw_airdrop(ui, area, top);
        }
        if trash_header && self.trash_header(ui, rect(area.x, top, area.w, TRASH_HEADER_H)) {
            self.exec_now(Cmd::EmptyTrash);
        }
        if let Some(f) = self.pane.filter.as_mut() {
            ui.push_clip(rect(area.x, filter_y, area.w, top_inset - filter_y), 0.0);
            ui.push_opacity(progress);
            f.draw(ui, rect(area.x, top_inset - crate::pane::FILTER_H, area.w, crate::pane::FILTER_H));
            ui.pop_opacity();
            ui.pop_clip();
        }
        let mut gen_ = self.generation;
        let req = self.pane.search.as_mut().and_then(|st| st.due(ui, || {
            gen_ += 1;
            gen_
        }));
        self.generation = gen_;
        if let Some(req) = req {
            self.begin_search_results(&req);
            self.actions.push(AppAction::Search(req));
        }
        self.drop_zones.extend(crate::views::take_drop_zones().into_iter().map(|(r, d, sb)| (r.intersect(&area), d, sb)));
        ui.pop_clip();
        ui.set_id_salt(salt);
        actions
    }

    fn split_geometry(&mut self, ui: &mut Ui, area: Rect) -> Option<(crate::pane::SplitLayout, f32)> {
        use crate::{motion, pane};
        let sp = self.split.as_mut()?;
        let id = Id::new(("split", self.pane.uid.min(sp.other.uid)));
        let presence = ui.anim_from(id, 0.0, if sp.closing { 0.0 } else { 1.0 }, motion::panel());
        if sp.closing && presence <= 0.0 {
            self.split = None;
            return None;
        }
        let (lo, hi) = pane::ratio_bounds(area.w);
        let rid = id.with("ratio");
        let ratio = if let Some(drag) = &mut sp.drag {
            let x = ui.pointer().x - area.x - drag.grab;
            drag.push(ui.time(), x);
            let displayed = pane::drag_ratio(x, area.w).clamp(0.15, 0.85);
            ui.anim_snap(rid, displayed);
            if !ui.input.left_down {
                let velocity = drag.velocity().clamp(-2000.0, 2000.0);
                sp.ratio = pane::release_ratio(x, velocity, area.w);
                sp.drag = None;
                ui.anim_kick(rid, velocity / area.w.max(1.0));
                ui.redraw_in(0.0);
            }
            displayed
        } else {
            ui.anim(rid, sp.ratio.clamp(lo, hi), motion::released()).clamp(0.15, 0.85)
        };
        let (slide, opacity) = if motion::reduced() { (1.0, presence) } else { (presence, 1.0) };
        Some((pane::split_layout(area, ratio, slide, sp.other_left), opacity))
    }

    fn divider(&mut self, ui: &mut Ui, area: Rect, top: f32, x: f32, opacity: f32) {
        use crate::pane::{DIVIDER_GRAB, DividerDrag};
        let Some(sp) = self.split.as_mut() else { return };
        let grip = rect(x - DIVIDER_GRAB * 0.5, top, DIVIDER_GRAB, area.bottom() - top);
        self.divider_zone = Some(grip);
        let r = ui.interact(Id::new("pane-divider"), grip, ui::Sense::DRAG);
        let hot = r.hovered || sp.drag.is_some();
        let color = if hot { ui.theme.secondary } else { ui.theme.separator };
        ui.fill(rect(x.round(), top, 1.0, grip.h), 0.0, color.mul_alpha(opacity));
        if hot { ui.set_cursor(platform::CursorIcon::ColResize); }
        if r.pressed && !sp.closing {
            if r.click_count == 2 {
                sp.ratio = 0.5;
                sp.drag = None;
                ui.redraw_in(0.0);
            } else if ui.input.left_down {
                sp.drag = Some(DividerDrag { grab: r.press_pos.x - x, samples: vec![(ui.time(), x - area.x)] });
            }
        }
    }

    /// Build and draw the window contents.
    pub fn ui(&mut self, ui: &mut Ui) {
        let w = ui.size.w;
        let h = ui.size.h;
        let win = rect(0.0, 0.0, w, h);
        let fullscreen = self.state.fullscreen;
        let radius = if fullscreen || self.state.maximized { 0.0 } else { m::WINDOW_RADIUS };
        ui.scene.clear = Color::TRANSPARENT;
        crate::views::take_drop_zones();
        self.drop_zones.clear();
        chrome::window_frame(ui, win, radius);
        ui.push_clip(win, radius);

        let panel = self.sidebar.panel(h);
        // The sidebar floats above a hole in the window: the compositor blurs the desktop
        // behind it, our glass shader adds tint, rim and highlights on top.
        ui.erase(panel, m::SIDEBAR_RADIUS);
        if self.blur_region != Some(panel) {
            self.blur_region = Some(panel);
            ui.request(Request::SetBlurRegion(ui::rounded_region(panel, m::SIDEBAR_RADIUS)));
        }
        let full_area = Rect::from_ltrb(panel.right(), 0.0, w, h);
        let tabs_visible = self.show_tab_bar || !self.others.is_empty();
        self.top_off = match &self.panel {
            Some(p) if p.is_save() => crate::panel::SAVE_TOP_H,
            _ => 0.0,
        };
        self.sidebar.top = self.top_off;
        self.sidebar.hide_traffic_space = self.panel.is_some();
        self.sidebar.bottom = if self.panel.is_some() { crate::panel::BOTTOM_H - m::SIDEBAR_INSET } else { 0.0 };
        let tabs_h = if tabs_visible { crate::bars::TAB_BAR_H + crate::bars::TAB_BAR_GAP } else { 0.0 };
        let scope_y = self.top_off + m::TOOLBAR_HEIGHT + tabs_h;
        let airdrop = self.pane.showing_airdrop();
        if !airdrop && !self.split.as_ref().is_some_and(|s| !s.closing && s.other.showing_airdrop()) {
            self.discovery = None;
        }
        let bottom_inset = if airdrop {
            0.0
        } else {
            (if self.panel.is_some() { crate::panel::BOTTOM_H } else { 0.0 })
                + if self.show_path_bar { crate::bars::PATH_BAR_H } else { 0.0 }
                + if self.show_status_bar { crate::bars::STATUS_BAR_H } else { 0.0 }
        };
        let mut area = Rect::from_ltrb(panel.right(), 0.0, w, h - bottom_inset);
        let focused = self.state.activated;
        let modal = !self.archive_prompts.is_empty() || self.batch.is_some() || self.alert.is_some() || self.palette.is_some() || self.tag_sheet.is_some() || self.go_sheet.is_some();

        let terminal_keys = self.terminal_layout(ui, &mut area, scope_y, modal, self.waker.clone());

        // The pointer chose a selection of its own: Vim mode starts following again.
        if !ui.input.pressed.is_empty() {
            self.vim = None;
        }
        // Split view: a press in the other pane focuses it before anything handles the press,
        // so the pane that receives a click is always the focused one.
        if !modal && self.is_split() {
            let zone = self.divider_zone;
            let other = self.split.as_ref().map(|s| s.other.rect).unwrap_or_default();
            if ui.input.pressed.iter().any(|(_, p)| p.y >= scope_y && other.contains(*p) && !zone.is_some_and(|z| z.contains(*p))) {
                self.focus_other();
            }
        }

        // Ownership must survive submission or dismissal in this frame. Never
        // dispatch a field's Return to the newly focused folder.
        let was_editing = self.pane.rename.is_some() || self.pane.search.as_ref().is_some_and(|s| s.focused)
            || self.pane.filter.as_ref().is_some_and(|f| f.focused && !f.closing)
            || self.panel.as_ref().is_some_and(|p| p.is_save() && p.name_focused);
        // The search field takes the keyboard while focused.
        let mut search_end = false;
        let mut search_cleared = false;
        if !modal
            && let Some(st) = self.pane.search.as_mut()
            && st.focused
        {
            let r = st.edit.handle_keys(ui);
            if r.changed {
                st.touch(ui.time());
                search_cleared = st.is_empty();
            }
            search_end = r.cancelled;
            if r.submitted || r.vertical == Some(1) {
                st.focused = false;
            }
        }
        if search_end {
            self.end_search();
        } else if search_cleared {
            self.search_restore();
        }
        // Then the rename field, then the filter field.
        let mut field_events = Vec::new();
        if !modal
            && let Some(rn) = self.pane.rename.as_mut()
        {
            let salt = ui.set_id_salt(self.pane.uid);
            field_events.push(rn.edit.handle_keys(ui));
            ui.set_id_salt(salt);
        }
        if !modal && self.pane.rename.is_none() && self.pane.filter.as_ref().is_some_and(|f| f.focused && !f.closing) {
            self.filter_keys(ui);
        }

        // Panes: the focused one, then the other one (sliding, or cross-fading) over it.
        let layout = self.split_geometry(ui, area);
        let focused_rect = layout.map(|(l, _)| l.focused).unwrap_or(area);
        let pane_top = |p: &Pane| scope_y + if p.search.is_some() { crate::search_ui::SCOPE_H } else { 0.0 };
        let top = pane_top(&self.pane);
        let actions = self.draw_pane(ui, focused_rect, top, true);
        self.scope_bar_ui(ui, rect(focused_rect.x, scope_y, focused_rect.w, crate::search_ui::SCOPE_H));
        match layout {
            Some((l, opacity)) => {
                let closing = self.split.as_ref().is_some_and(|s| s.closing);
                ui.push_clip(area, 0.0);
                if opacity < 1.0 {
                    ui.push_opacity(opacity);
                    // Reduced motion: the pane cross-fades over what's underneath.
                    let bg = ui.theme.window_bg;
                    ui.fill(l.other, 0.0, bg);
                }
                self.with_other(|w| {
                    let top = pane_top(&w.pane);
                    w.draw_pane(ui, l.other, top, false);
                    let salt = ui.set_id_salt(w.pane.uid);
                    w.scope_bar_ui(ui, rect(l.other.x, scope_y, l.other.w, crate::search_ui::SCOPE_H));
                    ui.set_id_salt(salt);
                    if let Some(n) = w.pane.reveal_pending.take() {
                        w.pane.reveal(&n);
                    }
                });
                if opacity < 1.0 {
                    ui.pop_opacity();
                }
                ui.pop_clip();
                if closing {
                    self.divider_zone = None;
                } else {
                    self.divider(ui, area, scope_y, l.divider, opacity);
                }
            }
            None => self.divider_zone = None,
        }

        self.terminal.draw(ui, &mut self.actions, self.dnd_pos);

        if self.vim_prefix.is_some_and(|(_, t, id)| t <= ui.time() || id != self.pane.uid || !self.general.vim || was_editing) {
            self.vim_prefix = None;
        }
        // Bottom bars.
        let mut by = h - bottom_inset;
        let mut path_nav = None;
        if bottom_inset > 0.0 {
            let wbg = ui.theme.window_bg;
            ui.fill(rect(full_area.x, by, full_area.w, bottom_inset), [0.0, 0.0, radius, 0.0], wbg);
        }
        if self.show_path_bar && !airdrop {
            path_nav = crate::bars::path_bar(ui, rect(full_area.x, by, full_area.w, crate::bars::PATH_BAR_H), &self.pane.active_items().0.path, self.pane.archive.as_ref().map(|a| a.path.as_path()));
            by += crate::bars::PATH_BAR_H;
        }
        if self.show_status_bar && !airdrop {
            let text = if let Some(b) = self.vim_badge() { format!("{b}   ·   {}", self.status_text()) } else { self.status_text() };
            let git = self.pane.active_items().0.git.summary();
            let t = &self.pane;
            let icon_size = if t.view == ViewMode::Icons { Some(t.icon.icon_size) } else { None };
            let usage = self.pane.dest_folder();
            let (size, free_clicked) = crate::bars::status_bar(ui, rect(full_area.x, by, full_area.w, crate::bars::STATUS_BAR_H), &text, icon_size, git.as_deref(), usage.is_some() && self.panel.is_none());
            if let Some(s) = size {
                self.pane.icon.icon_size = s;
                self.view_dirty = true;
            }
            // Clicking "N GB available" shows the folder's disk usage.
            if free_clicked && let Some(p) = usage {
                self.actions.push(AppAction::DiskUsage(p));
            }
        }
        if !self.show_status_bar && let Some(b) = self.vim_badge() {
            let w = ui.measure(&b, FontSpec::regular(13.)) + 20.;
            let r = rect(full_area.x + 10., area.bottom()-32., w.max(28.), 22.);
            let t = ui.theme.clone();
            ui.fill_bordered(r, 8., t.window_bg, t.separator, 1.);
            crate::widgets::section_label(ui, r.x+10., r.y+2., &b);
        }
        let mut panel_action = None;
        if self.panel.is_some() {
            let can = self.panel_can_accept();
            let br = rect(0.0, h - crate::panel::BOTTOM_H, w, crate::panel::BOTTOM_H);
            if let Some(pn) = self.panel.as_mut() {
                if pn.is_save() {
                    let top = rect(0.0, 0.0, w, crate::panel::SAVE_TOP_H);
                    pn.save_top(ui, top);
                    if pn.name_focused && self.pane.rename.is_none() && !modal {
                        let r = pn.name.handle_keys(ui);
                        if r.submitted {
                            panel_action = Some(crate::panel::PanelAction::Accept);
                        } else if r.cancelled {
                            panel_action = Some(crate::panel::PanelAction::Cancel);
                        }
                    }
                }
                if let Some(a) = pn.bottom(ui, br, can) {
                    panel_action = Some(a);
                }
            }
        }
        let mut tab_action = None;
        if tabs_visible {
            let titles = self.tab_titles();
            tab_action = crate::bars::tab_bar(ui, rect(area.x, self.top_off + m::TOOLBAR_HEIGHT, area.w, crate::bars::TAB_BAR_H), &titles, self.tab_index);
        }

        let sb_action = self.sidebar.draw(ui, h, Some(&self.pane.place), focused);
        self.drop_zones.extend(crate::views::take_drop_zones());
        // Window dragging from empty toolbar space (registered first so the toolbar's
        // controls, drawn after it, take the clicks).
        let drag_zone = rect(area.x, self.top_off, area.w, m::TOOLBAR_HEIGHT);
        let dz = ui.interact(Id::new("titlebar"), drag_zone, ui::Sense::DRAG);
        if dz.pressed && dz.click_count == 2 {
            ui.request(Request::ToggleMaximize);
        } else if dz.drag_started {
            ui.request(Request::BeginMove);
        }
        self.toolbar(ui, area);
        if self.panel.is_none() {
            chrome::traffic_lights(ui, focused, fullscreen);
        }
        self.window_menu_bar(ui, w);

        ui.pop_clip();

        if let Some(p) = path_nav {
            self.go_path(p, None);
        }
        if let Some(a) = panel_action {
            self.panel_action(a);
        }
        self.panel_follow_selection(ui, h);
        match tab_action {
            Some(crate::bars::TabBarAction::Select(i)) => self.select_tab(i),
            Some(crate::bars::TabBarAction::Close(i)) => self.close_tab(i),
            Some(crate::bars::TabBarAction::New) => {
                let p = self.pane.place.clone();
                self.new_tab(p);
            }
            None => {}
        }
        match sb_action {
            Some(SidebarAction::Open(p)) => self.go(p),
            Some(SidebarAction::Eject(id, path)) => self.actions.push(AppAction::Eject { id, path }),
            Some(SidebarAction::Reorder(keys)) => self.actions.push(AppAction::SidebarOrder(keys)),
            Some(SidebarAction::Context(place, pos)) => {
                let items = commands::sidebar_menu(&place, self.sidebar.item_for(&place));
                if !items.is_empty() {
                    self.sidebar_ctx = Some(place);
                    self.menu_request = Some(MenuRequest { items, anchor: rect(pos.x, pos.y, 1.0, 1.0), gravity: platform::Gravity::BottomRight, min_width: 0.0 });
                }
            }
            None => {}
        }
        // A press anywhere outside the rename field commits it (like clicking away in Finder).
        let mut rename_clicked = false;
        for a in &actions {
            if let ViewAction::RenameField(r) = a {
                rename_clicked |= r.clicked;
            }
        }
        if self.pane.rename.is_some() && !ui.input.pressed.is_empty() && !rename_clicked && self.alert.is_none() {
            self.commit_rename();
        }
        for r in field_events {
            if r.submitted || r.tab.is_some() {
                self.commit_rename();
            } else if r.cancelled {
                self.pane.rename = None;
            }
        }
        if let Some(n) = self.pane.reveal_pending.take() {
            self.pane.reveal(&n);
        }
        // Delayed click-to-rename (cancelled by a double click or another selection).
        if let Some((name, t0)) = self.pane.pending_rename.clone() {
            let still = self.pane.sel.len() == 1 && self.pane.sel.contains(&name) && ui.input.click_count < 2;
            if !still {
                self.pane.pending_rename = None;
            } else if ui.time() - t0 >= 0.55 {
                self.pane.pending_rename = None;
                self.start_rename(name);
            } else {
                ui.redraw_in(0.55 - (ui.time() - t0));
            }
        }
        // Clicking the items gives them the keyboard back (type-select works again).
        let content_top = self.pane.top_inset;
        let prect = self.pane.rect;
        if let Some(f) = self.pane.filter.as_mut()
            && f.focused
            && ui.input.pressed.iter().any(|(_, p)| p.y > content_top && prect.contains(*p))
        {
            f.focused = false;
        }
        for a in actions {
            self.view_action(a, ui);
        }
        self.drop_feedback(ui);
        if self.alert.is_none()
            && let Some(pal) = self.palette.as_mut()
        {
            match pal.ui(ui, win) {
                crate::palette::PaletteOutcome::Query(q) => self.actions.push(AppAction::PaletteQuery(q)),
                crate::palette::PaletteOutcome::Run(hit) => {
                    self.palette = None;
                    self.run_palette(hit);
                }
                crate::palette::PaletteOutcome::None => {}
            }
            if self.palette.as_ref().is_some_and(|p| p.close) {
                self.palette = None;
            }
            ui.pop_clip();
            return;
        }
        if self.alert.is_none() && !self.archive_prompts.is_empty() {
            self.archive_password(ui, win);
            ui.pop_clip();
            return;
        }
        if self.alert.is_none() && let Some(sheet) = self.batch.as_mut() {
            match sheet.ui(ui, win, &mut self.menu_request) {
                crate::batch::Outcome::Stay => {}
                crate::batch::Outcome::Close => self.batch = None,
                crate::batch::Outcome::Apply(job) => {
                    self.batch = None;
                    self.actions.push(AppAction::Job(job));
                }
            }
            if self.batch.is_none() { ui.redraw_in(0.0); }
            ui.pop_clip();
            return;
        }
        if let Some(ts) = self.tag_sheet.as_mut() {
            match ts.ui(ui, win) {
                crate::tagsheet::TagSheetOutcome::None => {}
                crate::tagsheet::TagSheetOutcome::Cancel => self.tag_sheet = None,
                crate::tagsheet::TagSheetOutcome::Apply(items) => {
                    self.tag_sheet = None;
                    if !items.is_empty() {
                        self.actions.push(AppAction::Job(fsx::JobSpec::SetTags { items }));
                    }
                }
            }
            ui.pop_clip();
            return;
        }
        if self.alert.is_none() && let Some(gs) = self.go_sheet.as_mut() {
            match gs.ui(ui, win, &self.sidebar.servers) {
                crate::gosheet::GoOutcome::None => {}
                crate::gosheet::GoOutcome::Cancel => self.go_sheet = None,
                crate::gosheet::GoOutcome::Go(path) => {
                    self.go_sheet = None;
                    // The path is checked off the UI thread (it can be on a slow mount).
                    let waker = self.waker.clone();
                    let win = self.id;
                    std::thread::Builder::new()
                        .name("goto".into())
                        .spawn(move || {
                            let is_dir = crate::gosheet::probe(&path);
                            waker.send(AppMsg::GoTo { win, path, is_dir });
                        })
                        .ok();
                }
                crate::gosheet::GoOutcome::Connect(request) => self.connect_server(request),
                crate::gosheet::GoOutcome::Favorite(uri) => crate::servers::update(self.waker.clone(), self.id, crate::servers::Edit::Favorite(uri)),
                crate::gosheet::GoOutcome::Menu(menu) => self.menu_request = Some(menu),
            }
            ui.pop_clip();
            return;
        }
        if let Some(al) = self.alert.as_mut() {
            if let Some(ans) = al.ui(ui, win) {
                self.alert = None;
                self.alert_answer(ans);
            }
        } else if !terminal_keys {
            let field = self.pane.rename.is_some() || self.pane.filter.as_ref().is_some_and(|f| f.focused && !f.closing);
            let used = self.pane_shortcuts(ui);
            if !was_editing && !field && used.len() < ui.input.keys.len() {
                self.keys(ui, &used);
            }
        }
    }

    /// What the user did in the focused pane's view.
    fn view_action(&mut self, a: ViewAction, ui: &mut Ui) {
        match a {
            ViewAction::Rename(name) => {
                if self.pane.rename.is_none() {
                    self.pane.pending_rename = Some((name, ui.time()));
                }
            }
            ViewAction::RenameField(_) => {}
            ViewAction::Open(names) if crate::keymap::is_command(&ui.input.mods) && self.panel.is_none() && self.pane.archive.is_none() => {
                // ⌘-double-click opens folders in a new tab or window (Settings ▸ General).
                let (folder, _) = self.pane.active_items();
                let dirs: Vec<PathBuf> = names.iter().filter_map(|n| folder.find(n)).map(|i| &folder.entries[i]).filter(|e| e.is_dir()).map(|e| e.path.to_path_buf()).collect();
                let files: Vec<Arc<str>> = names.iter().filter(|n| folder.find(n).is_some_and(|i| !folder.entries[i].is_dir())).cloned().collect();
                for d in dirs {
                    if self.general.open_folders_in_tabs {
                        self.new_tab(Place::Path(d));
                    } else {
                        self.actions.push(AppAction::NewWindow(d));
                    }
                }
                if !files.is_empty() {
                    self.open_items(files);
                }
            }
            ViewAction::Open(names) => self.open_items(names),
            ViewAction::Context(target, pos) => {
                let items = match target {
                    Some(_) => {
                        let info = self.selection_info();
                        let mut items = commands::item_menu(&info, ui.theme.tag_colors().to_vec());
                        if info.count == 1 && info.all_dirs && !info.in_trash && self.pane.archive.is_none() {
                            commands::add_disk_usage(&mut items);
                        }
                        self.with_custom_actions(items, true, ui)
                    }
                    None => {
                        let mut items = commands::background_menu(self.pane.view, self.paste_count > 0, self.paste_count, self.pane.place == Place::Trash, self.pane.group, self.pane.sort);
                        if self.pane.dest_folder().is_some() {
                            commands::add_disk_usage(&mut items);
                        }
                        self.with_custom_actions(items, false, ui)
                    }
                };
                self.menu_request = Some(MenuRequest { items, anchor: rect(pos.x, pos.y, 1.0, 1.0), gravity: platform::Gravity::BottomRight, min_width: 0.0 });
            }
            ViewAction::Drag(names) => {
                let (folder, _) = self.pane.active_items();
                let paths: Vec<PathBuf> = names.iter().filter_map(|n| folder.find(n)).map(|i| folder.entries[i].path.to_path_buf()).collect();
                if !paths.is_empty() && self.panel.is_none() {
                    if self.pane.archive.is_some() {
                        if let Some(a) = self.archive_drag(&paths) {
                            self.actions.push(a);
                        }
                    } else {
                        self.actions.push(AppAction::StartDrag(paths));
                    }
                }
            }
        }
    }

    /// The search scope bar of `self.pane` (when it is searching).
    fn scope_bar_ui(&mut self, ui: &mut Ui, sr: Rect) {
        let Some(st) = self.pane.search.as_mut() else { return };
        match st.scope_bar(ui, sr) {
            Some(crate::search_ui::ScopeAction::OptionsMenu(r)) => {
                self.menu_request = Some(MenuRequest { items: crate::search_ui::options_menu(&st.options), anchor: r, gravity: platform::Gravity::Below, min_width: 0.0 });
            }
            Some(crate::search_ui::ScopeAction::Save) => {
                let name = st.text().to_string();
                let scope = if st.this_folder { search::Scope::folder(st.root.clone()) } else { search::Scope::Everywhere };
                self.actions.push(AppAction::SaveSearch(search::SavedSearch::new(name, st.text().to_string(), scope, st.options.clone())));
            }
            None => {}
        }
    }

    /// Status bar text for the focused pane ("12 of 340 items" while filtering).
    fn status_text(&self) -> String {
        let t = &self.pane;
        let (folder, sel) = t.active_items();
        if t.archive.is_some() {
            let n = folder.order.len();
            let count = if !sel.is_empty() { format!("{} of {n} selected", sel.len()) }
                else if folder.filter().is_some() { format!("{n} of {} items", folder.unfiltered) }
                else if n == 1 { "1 item".into() } else { format!("{n} items") };
            return format!("{count}, read-only archive");
        }
        if folder.filter().is_some() {
            let shown = folder.order.len();
            let items = if !sel.is_empty() { format!("{} of {shown} selected", sel.len()) } else { format!("{shown} of {} items", folder.unfiltered) };
            return match t.free_space {
                Some(b) => format!("{items}, {} available", crate::model::format_size(b)),
                None => items,
            };
        }
        crate::bars::status_text(t.folder.order.len(), t.sel.len(), t.free_space)
    }

    /// Apply view defaults from the settings (new windows).
    /// Save panels: a click in the file area moves focus out of the name field, and picking a
    /// file copies its name into it (so it can be replaced).
    fn panel_follow_selection(&mut self, ui: &Ui, h: f32) {
        let sel: Option<String> = match self.selected_entries().as_slice() {
            [e] if !e.is_dir() => Some(e.name.to_string()),
            _ => None,
        };
        let Some(p) = self.panel.as_mut() else { return };
        if !p.is_save() {
            return;
        }
        let in_files = ui.input.pressed.iter().any(|(_, m)| m.y > crate::panel::SAVE_TOP_H && m.y < h - crate::panel::BOTTOM_H);
        if in_files {
            p.name_focused = false;
        }
        if let Some(name) = sel
            && in_files
            && p.name.text != name
        {
            let stem = crate::model::stem_len(&name);
            p.name = ui::TextEdit::with_selection(name, 0, stem);
        }
    }

    fn panel_can_accept(&self) -> bool {
        let Some(p) = &self.panel else { return false };
        if p.is_save() {
            return p.kind == portal::ChooserKind::SaveFiles || !p.name.text.trim().is_empty();
        }
        if p.directory {
            return true;
        }
        self.selected_entries().iter().any(|e| p.enabled(e))
    }

    pub fn palette_hits(&mut self, text: &str, hits: Vec<search::PaletteHit>, files: bool) {
        if let Some(p) = self.palette.as_mut()
            && p.edit.text == text
        {
            if files { p.files = hits } else {
                p.hits = hits;
                if text.is_empty() {
                    p.files.clear();
                }
            }
        }
    }

    fn run_palette(&mut self, hit: search::PaletteHit) {
        if let Some(path) = hit.path.clone() {
            // Places and folders open here; files are revealed and opened.
            if path.is_dir() {
                self.go_path(path, None);
            } else if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
                let name: Arc<str> = Arc::from(name.to_string_lossy().as_ref());
                self.go_path(parent.to_path_buf(), Some(name.clone()));
                self.open_items(vec![name]);
            }
            return;
        }
        if let Some(entry) = crate::keymap::COMMANDS.iter().find(|c| c.id == hit.id) {
            self.exec_now(entry.cmd.clone());
            return;
        }
        let cmd = match hit.id.as_str() {
            "new-folder" => Some(Cmd::NewFolder),
            "new-window" => Some(Cmd::NewWindow),
            "new-tab" => Some(Cmd::NewTab),
            "settings" => Some(Cmd::ShowSettings),
            "go-to-folder" => Some(Cmd::GoToFolder),
            "connect-to-server" => Some(Cmd::ConnectToServer),
            "go-home" => Some(Cmd::GoPlace("home")),
            "go-computer" => Some(Cmd::GoPlace("computer")),
            "merge-windows" => Some(Cmd::MergeAllWindows),
            "view-options" => Some(Cmd::ShowViewOptions),
            "split" => Some(Cmd::ToggleSplit),
            "focus-pane" => Some(Cmd::FocusOtherPane),
            "filter" => Some(Cmd::FilterItems),
            "copy-pane" => Some(Cmd::CopyToOtherPane),
            "move-pane" => Some(Cmd::MoveToOtherPane),
            "view-icons" => Some(Cmd::SetView(ViewMode::Icons)),
            "view-list" => Some(Cmd::SetView(ViewMode::List)),
            "view-columns" => Some(Cmd::SetView(ViewMode::Columns)),
            "view-gallery" => Some(Cmd::SetView(ViewMode::Gallery)),
            "sort-name" => Some(Cmd::SortBy(Some(SortKey::Name))),
            "sort-kind" => Some(Cmd::SortBy(Some(SortKey::Kind))),
            "sort-modified" => Some(Cmd::SortBy(Some(SortKey::DateModified))),
            "sort-size" => Some(Cmd::SortBy(Some(SortKey::Size))),
            "toggle-hidden" => Some(Cmd::ToggleHidden),
            "select-all" => Some(Cmd::SelectAll),
            "get-info" => Some(Cmd::GetInfo),
            "quick-look" => Some(Cmd::QuickLook),
            "duplicate" => Some(Cmd::Duplicate),
            "make-alias" => Some(Cmd::MakeAlias),
            "rename" => Some(Cmd::Rename),
            "expand-archive" => Some(Cmd::ExpandArchive),
            "extract-archive" => Some(Cmd::ExtractArchive),
            "compress" => Some(Cmd::Compress),
            "trash" => Some(Cmd::MoveToTrash),
            "empty-trash" => Some(Cmd::EmptyTrash),
            "copy-path" => Some(Cmd::CopyAsPathname),
            "terminal" => Some(Cmd::OpenTerminalHere),
            "toggle-terminal" => Some(Cmd::ToggleTerminal),
            _ => None,
        };
        match hit.id.as_str() {
            "find" => self.start_search(),
            "toggle-path-bar" => self.show_path_bar = !self.show_path_bar,
            "toggle-status-bar" => self.show_status_bar = !self.show_status_bar,
            "toggle-tab-bar" => self.show_tab_bar = !self.show_tab_bar,
            "undo" => self.actions.push(AppAction::Undo),
            "redo" => self.actions.push(AppAction::Redo),
            _ => {}
        }
        if let Some(c) = cmd {
            self.exec_now(c);
        }
    }

    /// Sidebar locations for the palette.
    pub fn palette_locations(&self) -> Vec<search::PaletteItem> {
        self.sidebar.sections.iter().flat_map(|s| s.items.iter()).filter_map(|i| match &i.place {
            Place::Path(p) => Some(crate::palette::location_item(&i.title, p.clone())),
            Place::Trash => place_path(&Place::Trash).map(|p| crate::palette::location_item("Trash", p)),
            _ => None,
        }).collect()
    }

    fn open_saved_search(&mut self, name: &str) {
        let store = search::SavedSearches::from_config(&search::Config::default());
        let saved = match store.load(name) {
            Ok(s) => s,
            Err(e) => {
                self.alert = Some(Alert::new(AlertKind::Info, format!("The saved search “{name}” couldn’t be opened."), e.to_string()).caution());
                return;
            }
        };
        let (this_folder, root) = match &saved.scope {
            search::Scope::Folders(v) if !v.is_empty() => (true, v[0].clone()),
            _ => (false, home_dir().unwrap_or_else(|| PathBuf::from("/"))),
        };
        self.end_search();
        let mut st = crate::search_ui::SearchState::new(self.pane.place.clone(), root, self.generation);
        st.this_folder = this_folder;
        st.options = saved.options.clone();
        st.contents = saved.content.is_some();
        st.edit.set_text(saved.query.clone());
        st.focused = false;
        st.rerun(0.0);
        self.pane.search = Some(st);
    }

    /// A search was saved: show it in the sidebar.
    pub fn saved_searches_changed(&mut self) {
        self.sidebar.refresh_volumes_keep();
    }

    pub fn start_search(&mut self) {
        self.dismiss_filter();
        match self.pane.search.as_mut() {
            Some(st) => st.focused = true,
            None => {
                let root = self.pane.folder.path.clone();
                let mut st = crate::search_ui::SearchState::new(self.pane.place.clone(), root, self.generation);
                // Settings ▸ Advanced ▸ "When performing a search".
                let in_folder = matches!(self.pane.place, Place::Path(_));
                st.this_folder = match self.general.search_scope.as_str() {
                    "mac" => false,
                    "previous" => in_folder && self.last_search_in_folder.unwrap_or(true),
                    _ => in_folder,
                };
                self.pane.search = Some(st);
            }
        }
    }

    /// Leave search and show the folder it started from.
    pub fn end_search(&mut self) {
        if let Some(st) = self.pane.search.take() {
            self.last_search_in_folder = Some(st.this_folder);
            if st.sent_any() {
                self.load(st.prev, None);
            }
        }
    }

    /// The field was emptied: show the original folder again but keep searching.
    fn search_restore(&mut self) {
        let Some(st) = self.pane.search.as_mut() else { return };
        if st.sent_any() {
            st.forget_sent();
            let prev = st.prev.clone();
            let keep = self.pane.search.take();
            self.load(prev, None);
            self.pane.search = keep;
        }
    }

    /// Replace the listing with an empty result set for a new query.
    fn begin_search_results(&mut self, req: &crate::search_ui::SearchRequest) {
        self.pane.archive = None;
        let root = self.pane.search.as_ref().map(|s| s.root.clone()).unwrap_or_default();
        let mut f = Folder::new(root, req.generation);
        f.keep_order = true;
        f.group_by = self.pane.group;
        self.pane.folder = f;
        self.pane.sel.clear();
        self.pane.rename = None;
        self.pane.icon.scroll = ui::Scroller::new();
        self.pane.list.scroll = ui::Scroller::new();
        if self.pane.view == ViewMode::Columns {
            self.pane.view = ViewMode::List;
        }
    }

    /// The Trash header (SPEC "Places"): "Trash" in 13 pt bold secondary, baseline 72.5 pt from
    /// the window top, and a small Empty button 17 pt from the right edge. Returns true when
    /// Empty was clicked.
    fn trash_header(&mut self, ui: &mut Ui, r: Rect) -> bool {
        let t = ui.theme.clone();
        ui.fill(r, 0.0, t.window_bg);
        let l = ui.layout("Trash", FontSpec::bold(13.0), gfx::TextOpts::unbounded());
        let base = r.y + 72.5 - m::TOOLBAR_HEIGHT;
        ui.text(&l, pt(r.x + 20.5, base - l.first_baseline()), t.secondary);
        let enabled = !self.pane.folder.order.is_empty();
        let br = rect(r.right() - 17.0 - 44.0, base - l.first_baseline() + l.height * 0.5 - 8.0, 44.0, 16.0);
        let resp = ui.interact(ui::Id::new("trash-empty"), br, if enabled { ui::Sense::CLICK } else { ui::Sense::BLOCK });
        let fill = if t.is_dark() { Color::rgb8(0x2D, 0x2F, 0x31) } else { Color::rgba(0.0, 0.0, 0.0, 0.07) };
        ui.fill(br, 5.0, if resp.held { fill.lerp(t.label, 0.15) } else { fill });
        let bl = ui.layout("Empty", FontSpec::regular(11.0), gfx::TextOpts::unbounded());
        ui.text(&bl, pt(br.center().x - bl.width * 0.5, br.center().y - bl.height * 0.5), if enabled { t.label } else { t.tertiary });
        enabled && resp.clicked
    }

    /// Finish a context menu: pane transfer commands, archive commands, and the Quick Actions
    /// that apply (up to three inline, the rest in the Quick Actions submenu).
    fn with_custom_actions(&mut self, mut items: Vec<ui::menu::MenuItem<Cmd>>, on_items: bool, ui: &Ui) -> Vec<ui::menu::MenuItem<Cmd>> {
        use ui::menu::MenuItem;
        if self.panel.is_none() {
            if on_items {
                if let Some((label, enabled)) = self.transfer_target()
                    && let Some(i) = items.iter().position(|item| matches!(item, MenuItem::Action { cmd: Cmd::Copy, .. }))
                {
                    items.splice(i + 1..i + 1, [
                        MenuItem::action(format!("Copy to “{label}”"), Cmd::CopyToOtherPane).enabled(enabled),
                        MenuItem::action(format!("Move to “{label}”"), Cmd::MoveToOtherPane).enabled(enabled),
                    ]);
                }
            } else if let Some(MenuItem::Submenu { items, .. }) = items.iter_mut().find(|item| matches!(item, MenuItem::Submenu { title, .. } if title == "View")) {
                items.push(MenuItem::Separator);
                items.extend(self.pane_menu());
            }
        }
        if self.panel.is_none() {
            crate::archives::menu(&mut items, self.pane.archive.is_some(), on_items && self.can_expand());
            if self.pane.archive.is_some() { return items; }
        }
        let Some(ctx) = self.quick_context(on_items) else {
            self.quick_menu = None;
            return items;
        };
        // Finder puts Quick Actions after the Tags of an item menu, at the end otherwise.
        let at = items.iter().position(|i| matches!(i, MenuItem::Action { cmd: Cmd::EditTags, .. })).map(|i| i + 1).unwrap_or(items.len());
        let (q, items) = crate::quick::QuickMenu::new(ctx, items, at, Some(ui.res));
        // Discovery is lazy and cached by mtime; tests run within 150 ms. Both may add rows to
        // this menu while it is open (`FinderApp::update_quick_menus`).
        crate::quick::refresh(&self.waker);
        crate::quick::run_tests(&q.ctx, self.id, &self.waker);
        self.quick_menu = Some(q);
        items
    }

    /// What Quick Action conditions see for a menu on the selection (`on_items`) or on the folder
    /// background. None where Quick Actions don't apply (Trash, archives, panels, AirDrop, the
    /// background of a virtual place).
    fn quick_context(&self, on_items: bool) -> Option<ext::Context> {
        if self.panel.is_some() || self.pane.place == Place::Trash || self.pane.archive.is_some() || self.pane.showing_airdrop() {
            return None;
        }
        let items: Vec<ext::Item> = if on_items {
            self.selected_entries().iter().map(|e| ext::Item::new(e.path.to_path_buf(), e.is_dir(), if e.is_dir() { "inode/directory" } else { &*e.mime })).collect()
        } else {
            Vec::new()
        };
        let (active, _) = self.pane.active_items();
        let real = self.pane.dest_folder().is_some();
        // In search results and virtual places "the folder" is where the first item is.
        let folder = if real { active.path.clone() } else { items.first().and_then(|i| i.path.parent()).map(|p| p.to_path_buf())? };
        let (on_remote, on_removable) = self.volume_flags(&folder);
        Some(ext::Context { items, in_git_repo: real && active.git.in_repo(), on_remote, on_removable, window_geometry: None, folder })
    }

    /// (remote, removable) for the volume `path` is on (longest mount point), plus GVfs mounts.
    fn volume_flags(&self, path: &Path) -> (bool, bool) {
        let gvfs = std::env::var_os("XDG_RUNTIME_DIR").map(|d| PathBuf::from(d).join("gvfs"));
        let mut best: Option<&(PathBuf, bool, bool)> = None;
        for m in &self.mounts {
            if path.starts_with(&m.0) && best.is_none_or(|b| m.0.as_os_str().len() > b.0.as_os_str().len()) {
                best = Some(m);
            }
        }
        let (remote, removable) = best.map(|b| (b.1, b.2)).unwrap_or((false, false));
        (remote || gvfs.is_some_and(|g| path.starts_with(g)), removable)
    }

    fn pane_at(&self, pos: gfx::Point) -> Option<&Pane> {
        if self.pane.rect.contains(pos) {
            Some(&self.pane)
        } else {
            self.split.as_ref().filter(|s| !s.closing && s.other.rect.contains(pos)).map(|s| s.other.as_ref())
        }
    }

    /// The drop target under `pos`: a folder in the view or a sidebar place.
    pub fn drop_zone_at(&self, pos: gfx::Point) -> Option<crate::views::DropZone> {
        let pane = self.pane_at(pos);
        if pane.is_some_and(|p| p.archive.is_some()) { return None; }
        self.drop_zones.iter().rev().find(|(r, _, sb)| r.contains(pos) && (*sb || pane.is_some_and(|p| pos.y > p.top_inset))).cloned()
    }

    /// Where a drop at `pos` lands: the target under it or the open folder (None where
    /// nothing can be dropped, e.g. a virtual place).
    pub fn drop_dest_at(&self, pos: gfx::Point) -> Option<crate::views::DropDest> {
        if self.terminal.accepts_drop(pos) { return Some(crate::views::DropDest::Terminal); }
        if let Some((_, d, _)) = self.drop_zone_at(pos) {
            return Some(d);
        }
        let pane = self.pane_at(pos)?;
        if pos.y < pane.top_inset { return None; }
        if pane.showing_airdrop() {
            return Some(crate::views::DropDest::AirDrop(None));
        }
        if pane.place == Place::Trash {
            return Some(crate::views::DropDest::Trash);
        }
        pane.dest_folder().map(crate::views::DropDest::Folder)
    }

    /// Highlight the target under a drag and spring-load folders it rests on.
    fn drop_feedback(&mut self, ui: &mut Ui) {
        let Some(pos) = self.dnd_pos else {
            self.spring = None;
            return;
        };
        let t = ui.theme.clone();
        let Some((r, dest, sidebar)) = self.drop_zone_at(pos) else {
            self.spring = None;
            return;
        };
        if sidebar {
            ui.fill(r, m::SIDEBAR_SEL_RADIUS, t.accent.mul_alpha(0.28));
        } else {
            ui.fill(r, 6.0, t.accent.mul_alpha(0.16));
            ui.stroke(r.inset(1.0), 6.0, t.accent, 2.0);
        }
        // Spring-loaded folders: resting on a folder for a moment opens it.
        const SPRING_DELAY: f64 = 0.9;
        if let crate::views::DropDest::Folder(p) = dest {
            let now = ui.time();
            match &self.spring {
                Some((sp, since)) if *sp == p => {
                    if now - since >= SPRING_DELAY {
                        self.spring = None;
                        if !sidebar && self.split.as_ref().is_some_and(|s| s.other.rect.contains(pos)) {
                            self.with_other(|w| w.go(Place::Path(p)));
                        } else {
                            self.go(Place::Path(p));
                        }
                        ui.redraw_in(0.0);
                    } else {
                        ui.redraw_in(SPRING_DELAY - (now - since) + 0.01);
                    }
                }
                _ => {
                    self.spring = Some((p, now));
                    ui.redraw_in(SPRING_DELAY + 0.01);
                }
            }
        } else {
            self.spring = None;
        }
    }

    /// Items of a virtual place (Recents, Applications, Network, a tag).
    pub fn place_hits(&mut self, generation: u64, entries: Vec<fsx::Entry>, replace: bool, done: bool) {
        let Some((pane, _)) = self.pane_by_generation(generation) else { return };
        if pane.search.as_ref().is_some_and(|s| s.sent_any()) {
            return;
        }
        pane.folder.set_virtual(entries, replace);
        if done {
            pane.folder.loading = false;
        }
    }

    /// Reload a virtual place (e.g. a tag changed, the Trash was emptied).
    pub fn reload_virtual(&mut self) {
        if is_virtual_place(&self.pane.place) && self.pane.search.is_none() {
            let place = self.pane.place.clone();
            let sel = self.pane.sel.cursor.clone();
            self.load(place, sel);
        }
    }

    pub fn search_hits(&mut self, generation: u64, entries: Vec<fsx::Entry>, replace: bool, done: bool, total: usize, warnings: Vec<String>) {
        let Some((pane, _)) = self.pane_by_generation(generation) else { return };
        let Some(st) = pane.search.as_mut() else { return };
        if st.generation != generation {
            return;
        }
        st.done = done;
        st.total = total;
        st.warnings = warnings;
        pane.folder.set_virtual(entries, replace);
        if done {
            pane.folder.loading = false;
        }
    }

    pub fn grep_hits(&mut self, generation: u64, files: Vec<search::FileMatches>, done: bool, note: Option<String>) {
        let Some((pane, _)) = self.pane_by_generation(generation) else { return };
        let Some(st) = pane.search.as_mut() else { return };
        if st.generation != generation {
            return;
        }
        st.files.extend(files);
        st.done = done;
        if note.is_some() {
            st.grep_note = note;
        }
    }

    /// A volume was mounted at `path` for this window: show it.
    pub fn show_mounted(&mut self, path: PathBuf) {
        self.go_path(path, None);
    }

    /// Volumes changed: refresh the sidebar and leave folders that disappeared (an ejected disk).
    pub fn volumes_changed(&mut self, vols: &[desktop::volumes::Volume]) {
        use desktop::volumes::VolumeKind;
        self.sidebar.refresh_volumes(vols);
        self.mounts = vols
            .iter()
            .flat_map(|v| {
                let remote = v.kind == VolumeKind::Network;
                let removable = v.removable || matches!(v.kind, VolumeKind::Removable | VolumeKind::Phone | VolumeKind::Camera | VolumeKind::Optical);
                v.mount_points.iter().map(move |m| (m.clone(), remote, removable))
            })
            .collect();
        let cur = self.pane.folder.path.clone();
        if !cur.exists() {
            let home = home_dir().unwrap_or_else(|| PathBuf::from("/"));
            self.load(Place::Path(home), None);
        }
    }

    pub fn panel_action(&mut self, a: crate::panel::PanelAction) {
        use crate::panel::PanelAction;
        log::debug!("panel action {}", match &a { PanelAction::Accept => "accept", PanelAction::Cancel => "cancel", PanelAction::NewFolder => "new-folder", _ => "menu" });
        let folder = self.pane.folder.path.clone();
        match a {
            PanelAction::Cancel => {
                if let Some(p) = self.panel.as_mut() {
                    p.cancel();
                }
                self.close = true;
            }
            PanelAction::NewFolder => {
                let name = crate::fileops::unique_name(&folder, "untitled folder");
                match std::fs::create_dir(folder.join(&name)) {
                    Ok(()) => {
                        let n: Arc<str> = Arc::from(name.as_str());
                        self.pane.sel.set_single(n.clone());
                        self.pane.rename = Some(Rename::new(n, true));
                        if let Some(p) = self.panel.as_mut() {
                            p.name_focused = false;
                        }
                    }
                    Err(e) => {
                        self.alert = Some(Alert::new(AlertKind::Info, "The folder couldn’t be created.", fsx::FsError::from_io(&e, &folder).message).caution());
                    }
                }
            }
            PanelAction::FilterMenu(r) => {
                if let Some(p) = &self.panel {
                    let items = p.filters.iter().enumerate().map(|(i, f)| ui::menu::MenuItem::action(f.name.clone(), Cmd::SetFilter(i)).checked(p.current_filter == Some(i))).collect();
                    self.menu_request = Some(MenuRequest { items, anchor: r, gravity: platform::Gravity::Below, min_width: r.w });
                }
            }
            PanelAction::ChoiceMenu(ci, r) => {
                if let Some(p) = &self.panel {
                    let c = &p.choices[ci];
                    let items = c.options.iter().map(|(id, label)| ui::menu::MenuItem::action(label.clone(), Cmd::SetChoice(ci, id.clone())).checked(p.choice_values[ci] == *id)).collect();
                    self.menu_request = Some(MenuRequest { items, anchor: r, gravity: platform::Gravity::Below, min_width: r.w });
                }
            }
            PanelAction::Accept => {
                if !self.panel_can_accept() {
                    return;
                }
                let sel: Vec<fsx::Entry> = self.selected_entries().into_iter().cloned().collect();
                let Some(p) = self.panel.as_mut() else { return };
                if p.is_save() {
                    if p.kind == portal::ChooserKind::SaveFiles {
                        if p.finish(Vec::new(), &folder) {
                            self.close = true;
                        }
                        return;
                    }
                    let name = p.name.text.trim().to_string();
                    if name.contains('/') || name == "." || name == ".." {
                        self.alert = Some(Alert::new(AlertKind::Info, format!("The name “{name}” can’t be used."), "Try using a name with no slashes.").caution());
                        return;
                    }
                    let target = folder.join(&name);
                    if let Ok(m) = std::fs::symlink_metadata(&target) {
                        if m.is_dir() {
                            self.alert = Some(Alert::new(AlertKind::Info, format!("“{name}” is a folder."), "Choose a different name.").caution());
                        } else {
                            self.alert = Some(
                                Alert::new(AlertKind::ReplaceInPanel(target), format!("“{name}” already exists. Do you want to replace it?"), format!("A file with the same name already exists in “{}”. Replacing it will overwrite its current contents.", display_name(&folder)))
                                    .buttons(&["Cancel", "Replace"], Some(0), Some(0))
                                    .destructive(1)
                                    .caution(),
                            );
                        }
                        return;
                    }
                    if !dir_writable(&folder) {
                        self.alert = Some(Alert::new(AlertKind::Info, format!("You don’t have permission to save in “{}”.", display_name(&folder)), "Choose a different location.").caution());
                        return;
                    }
                    if p.finish(vec![target], &folder) {
                        self.close = true;
                    }
                } else {
                    let mut paths: Vec<PathBuf> = sel.iter().filter(|e| p.enabled(e)).map(|e| e.path.to_path_buf()).collect();
                    if p.directory {
                        let dirs: Vec<PathBuf> = sel.iter().filter(|e| e.is_dir()).map(|e| e.path.to_path_buf()).collect();
                        paths = if dirs.is_empty() { vec![folder.clone()] } else { dirs };
                    } else if paths.len() == 1 && sel.len() == 1 && sel[0].is_dir() {
                        // "Open" on a folder enters it.
                        let d = sel[0].path.to_path_buf();
                        self.go_path(d, None);
                        return;
                    } else {
                        paths.retain(|p| !p.is_dir());
                    }
                    if !p.multiple {
                        paths.truncate(1);
                    }
                    if !paths.is_empty() && p.finish(paths, &folder) {
                        self.close = true;
                    }
                }
            }
        }
    }

    /// Settings that apply to open windows right away (the rest apply to new windows).
    pub fn live_settings(&mut self, s: &crate::prefs::Settings) {
        if self.general.follow_folder != s.general.follow_folder { self.terminal.follow = s.general.follow_folder; }
        self.general = s.general.clone();
        crate::model::set_show_extensions(s.general.show_all_extensions);
        self.folders_on_top = s.general.folders_on_top;
        if self.show_hidden != s.view.show_hidden {
            self.show_hidden = s.view.show_hidden;
            let t = &mut self.pane;
            t.folder.refresh_order(t.sort, t.ascending, self.show_hidden, self.folders_on_top && t.sort == SortKey::Name, true);
        }
    }

    pub fn apply_settings(&mut self, s: &crate::prefs::Settings) {
        self.terminal.follow = s.general.follow_folder;
        self.general = s.general.clone();
        crate::model::set_show_extensions(s.general.show_all_extensions);
        self.sidebar.set_prefs(&s.sidebar);
        self.folders_on_top = s.general.folders_on_top;
        self.show_path_bar = s.view.show_path_bar;
        self.show_status_bar = s.view.show_status_bar;
        self.show_tab_bar = s.view.show_tab_bar;
        self.show_hidden = s.view.show_hidden;
        self.pane.view = s.view.default_view;
        self.pane.sort = s.view.sort;
        self.pane.ascending = s.view.sort.default_ascending();
        self.pane.icon.icon_size = s.view.icon_size.clamp(16.0, 512.0);
        self.pane.icon.label_font = FontSpec::regular(s.view.text_size.clamp(10.0, 16.0));
        self.pane.icon.show_preview = s.view.show_icon_preview;
        self.defaults = s.view.clone();
        self.apply_folder_view(&self.pane.place.clone(), &self.pane.folder.path.clone());
        self.pane.folder.group_by = self.pane.group;
    }

    pub fn start_rename(&mut self, name: Arc<str>) {
        self.pane.start_rename(name);
    }

    /// Finish an inline rename: validate the name like Finder and rename on disk.
    fn commit_rename(&mut self) {
        let Some(rn) = self.pane.rename.take() else { return };
        let new = rn.edit.text.trim_end_matches(['\n', '\r']).to_string();
        let old = rn.name.clone();
        if new == *old || new.is_empty() {
            return;
        }
        if new.contains('/') || new == "." || new == ".." || new.contains('\0') {
            self.alert = Some(Alert::new(AlertKind::Info, format!("The name “{new}” can’t be used."), "Try using a name with fewer characters or with no punctuation marks.").caution());
            return;
        }
        if new.len() > 255 {
            self.alert = Some(Alert::new(AlertKind::Info, format!("The name “{new}” can’t be used."), "Try using a shorter name.").caution());
            return;
        }
        if new.starts_with('.') && !old.starts_with('.') {
            self.alert = Some(
                Alert::new(AlertKind::DotName { old, new: new.clone() }, "Are you sure you want to use a name that begins with a dot “.”?".to_string(), "Names that begin with a dot are hidden from view.")
                    .buttons(&["Cancel", "Use “.”"], Some(1), Some(0)),
            );
            return;
        }
        let is_dir = self.pane.folder.find(&old).map(|i| self.pane.folder.entries[i].is_dir()).unwrap_or(false);
        let ext = |s: &str| {
            let n = crate::model::stem_len(s);
            if n < s.len() { s[n + 1..].to_string() } else { String::new() }
        };
        let (oe, ne) = (ext(&old), ext(&new));
        if !is_dir && oe != ne && !oe.is_empty() && self.general.warn_before_changing_extension {
            let msg = if ne.is_empty() {
                "If you remove the extension, your document may open in a different app.".to_string()
            } else {
                "If you make this change, your document may open in a different app.".to_string()
            };
            let title = if ne.is_empty() { format!("Are you sure you want to remove the extension “.{oe}”?") } else { format!("Are you sure you want to change the extension from “.{oe}” to “.{ne}”?") };
            let use_label = if ne.is_empty() { "Remove".to_string() } else { format!("Use .{ne}") };
            let keep = format!("Keep .{oe}");
            let buttons = [keep.as_str(), use_label.as_str()];
            self.alert = Some(Alert::new(AlertKind::ChangeExtension { old, new }, title, msg).buttons(&buttons, Some(0), Some(0)));
            return;
        }
        self.do_rename(&old, &new);
    }

    fn do_rename(&mut self, old: &str, new: &str) {
        let dir = self.pane.folder.path.clone();
        // Keep the item selected under its new name once the folder reports it.
        self.pane.select_when_listed = vec![dir.join(new)];
        self.actions.push(AppAction::Job(fsx::JobSpec::Rename { path: dir.join(old), new_name: new.to_string() }));
    }

    /// Select items (by path) once they appear in the listing; optionally start renaming. They
    /// go to the pane showing their folder (the focused one when both or neither do).
    pub fn select_paths(&mut self, paths: Vec<PathBuf>, rename: bool) {
        let parent = paths.first().and_then(|p| p.parent()).map(|p| p.to_path_buf());
        let in_other = parent.is_some_and(|d| d != self.pane.folder.path && self.split.as_ref().is_some_and(|s| !s.closing && s.other.folder.path == d));
        let apply = move |w: &mut Self| {
            w.pane.select_when_listed = paths;
            w.pane.rename_when_listed = rename;
            w.pane.apply_pending_selection();
        };
        if in_other {
            self.with_other(apply);
        } else {
            apply(self);
        }
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_entries().iter().map(|e| e.path.to_path_buf()).collect()
    }

    fn toggle_tag(&mut self, i: usize) {
        let Some(color) = fsx::TagColor::ALL.get(i).copied() else { return };
        let sel = self.selected_paths();
        // Finder: if every selected item has the tag, remove it; otherwise add it to all.
        let current: Vec<(PathBuf, Vec<String>)> = sel.into_iter().map(|p| {
            let t = fsx::read_tags(&p).unwrap_or_default();
            (p, t)
        }).collect();
        let all_have = current.iter().all(|(_, t)| t.iter().any(|x| fsx::TagColor::from_name(x) == Some(color)));
        let items = current.into_iter().map(|(p, mut t)| {
            t.retain(|x| fsx::TagColor::from_name(x) != Some(color));
            if !all_have {
                t.push(color.name().to_string());
            }
            (p, t)
        }).collect::<Vec<_>>();
        if !items.is_empty() {
            self.actions.push(AppAction::Job(fsx::JobSpec::SetTags { items }));
        }
    }

    fn alert_answer(&mut self, ans: crate::alert::AlertAnswer<AlertKind>) {
        match ans.kind {
            AlertKind::TerminalPaste => self.terminal.finish_paste(ans.button == 1),
            AlertKind::Info => {}
            AlertKind::ChangeExtension { old, new } => {
                if ans.button == 1 {
                    self.do_rename(&old, &new);
                } else {
                    // Keep the old extension: apply the new stem only.
                    let stem = &new[..crate::model::stem_len(&new)];
                    let oe = &old[crate::model::stem_len(&old)..];
                    let name = format!("{stem}{oe}");
                    if name != *old {
                        self.do_rename(&old, &name);
                    }
                }
            }
            AlertKind::ReplaceInPanel(target) => {
                if ans.button == 1 {
                    let folder = self.pane.folder.path.clone();
                    if let Some(p) = self.panel.as_mut()
                        && p.finish(vec![target], &folder)
                    {
                        self.close = true;
                    }
                }
            }
            AlertKind::DotName { old, new } => {
                if ans.button == 1 {
                    self.do_rename(&old, &new);
                }
            }
            AlertKind::Authenticate { key, request } if ans.button == 1 && matches!(request.op, elevate::Op::Delete { .. }) => {
                self.alert = Some(crate::admin::confirm(key, request));
            }
            AlertKind::Authenticate { key, request } | AlertKind::ConfirmAdminDelete { key, request } => {
                self.actions.push(AppAction::Authenticate { key, request: (ans.button == 1).then_some(request) });
            }
            AlertKind::Conflict { key, is_dir } => self.actions.push(AppAction::AnswerConflict { key, is_dir, button: ans.button, all: ans.checked }),
            AlertKind::JobError { key, choices } => self.actions.push(AppAction::AnswerError { key, choice: choices.get(ans.button).copied().unwrap_or(fsx::ErrorChoice::Stop), all: ans.checked }),
            AlertKind::ConfirmDelete(items) => {
                if ans.button == 1 {
                    self.actions.push(AppAction::Job(fsx::JobSpec::DeleteImmediately { items }));
                }
            }
            AlertKind::ConfirmEmptyTrash => {
                if ans.button == 1 {
                    self.actions.push(AppAction::Job(fsx::JobSpec::EmptyTrash));
                }
            }
            AlertKind::OfferDefault => self.actions.push(AppAction::OfferDefaultAnswer { make: ans.button == 1, dont_ask: ans.checked }),
        }
    }


    /// The menu bar that slides down from the top edge (see `menubar`).
    fn window_menu_bar(&mut self, ui: &mut Ui, w: f32) {
        if !self.general.window_menu_bar || self.panel.is_some() {
            self.bar_shown = false;
            self.bar_hold = false;
            return;
        }
        let ptr = ui.input.pointer;
        let inside = ui.input.pointer_inside;
        if inside && ptr.y > crate::menubar::H + 8.0 {
            self.bar_hold = false;
        }
        let touching = inside && ptr.y <= 3.0;
        let over = inside && ptr.y <= crate::menubar::H;
        let want = touching || self.bar_hold || (self.bar_shown && over);
        self.bar_shown = want;
        let a = ui.anim_bool(Id::new("menubar"), want, Spring::new(0.22, 1.0));
        if a < 0.01 {
            return;
        }
        let t = ui.theme.clone();
        let h = crate::menubar::H;
        let bar = rect(0.0, -(1.0 - a) * h, w, h);
        let g = t.glass_sidebar();
        ui.shadow(bar, 0.0, pt(0.0, 1.0), 6.0, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.18 * a));
        ui.glass(bar, 0.0, &g);
        let base = if ui.is_dark() { Color::rgba(0.17, 0.17, 0.18, 0.9) } else { Color::rgba(0.96, 0.96, 0.97, 0.9) };
        ui.fill(bar, 0.0, base);
        ui.block(bar);
        ui.fill(rect(0.0, bar.bottom() - 1.0, w, 1.0), 0.0, t.separator);
        ui.interact(Id::new("menubar-bg"), bar, ui::Sense::CLICK);
        let mut x = 12.0;
        let mut open: Option<(usize, Rect)> = None;
        for (i, (title, _)) in crate::menubar::menus(self.pane.view).iter().enumerate() {
            let font = if i == 0 { FontSpec::bold(13.0) } else { FontSpec::regular(13.0) };
            let l = ui.layout(title, font, gfx::TextOpts::unbounded());
            let r = rect(x - 8.0, bar.y + 3.0, l.width + 16.0, h - 6.0);
            let resp = ui.interact(Id::new(("menubar", i)), r, ui::Sense::CLICK);
            if resp.hovered {
                ui.fill(r, 5.0, t.label.mul_alpha(0.1));
            }
            ui.text(&l, pt(x, bar.y + (h - l.height) * 0.5), t.label);
            if resp.clicked {
                open = Some((i, r));
            }
            x += l.width + 18.0;
        }
        if let Some((i, r)) = open {
            let items = crate::menubar::menus(self.pane.view).swap_remove(i).1;
            self.bar_hold = true;
            self.menu_request = Some(MenuRequest { items, anchor: r, gravity: platform::Gravity::Below, min_width: 0.0 });
        }
    }

    fn toolbar(&mut self, ui: &mut Ui, area: Rect) {
        let y = m::TOOLBAR_CONTROL_TOP + self.top_off;
        let x = area.x + 8.0;
        let in_panel = self.panel.is_some();
        let nav = [
            SegItem { symbol: "chevron.left", enabled: self.pane.history.can_back(), tooltip: "Back", width: 38.0, chevron: false },
            SegItem { symbol: "chevron.right", enabled: self.pane.history.can_forward(), tooltip: "Forward", width: 38.0, chevron: false },
        ];
        let r = chrome::capsule_group(ui, Id::new("tb-nav"), x, y, &nav, None, true);
        match r.clicked {
            Some(0) => self.back(),
            Some(1) => self.forward(),
            _ => {}
        }
        let nav_right = x + 76.0;

        // Right side, laid out from the right edge.
        let mut rx = area.right() - 8.0;
        if self.pane.archive.is_some() {
            rx -= 36.0;
            let extract = [SegItem { symbol: "archivebox", enabled: true, tooltip: "Extract", width: 36.0, chevron: false }];
            if chrome::capsule_group(ui, Id::new("tb-extract"), rx, y, &extract, None, false).clicked.is_some() {
                self.exec_now(Cmd::ExtractArchive);
            }
            rx -= 10.0;
        }
        let field_w = ui.anim(Id::new("tb-search-w"), if self.pane.search.is_some() { crate::search_ui::FIELD_W } else { 36.0 }, ui::anim::Spring::SMOOTH);
        rx -= field_w;
        if self.pane.search.is_some() && field_w > 60.0 {
            let fr = rect(rx, y, field_w, m::TOOLBAR_CONTROL_H);
            if let Some(st) = self.pane.search.as_mut()
                && st.field(ui, fr)
            {
                st.focused = true;
                self.search_restore();
            }
        } else {
            let search = [SegItem { symbol: "magnifyingglass", enabled: true, tooltip: "Search", width: field_w, chevron: false }];
            let sr = chrome::capsule_group(ui, Id::new("tb-search"), rx, y, &search, None, false);
            if sr.clicked == Some(0) && self.panel.is_none() {
                self.start_search();
            }
        }
        let browsing = !self.pane.showing_airdrop();
        let more = [
            SegItem { symbol: "square.and.arrow.up", enabled: self.can_share(), tooltip: "Share", width: 38.0, chevron: false },
            SegItem { symbol: "tag", enabled: self.pane.archive.is_none() && !self.pane.sel.is_empty(), tooltip: "Tags", width: 38.0, chevron: false },
            SegItem { symbol: "ellipsis.circle", enabled: browsing, tooltip: "Action", width: 38.0, chevron: false },
        ];
        let mr = if in_panel {
            chrome::SegResult { clicked: None, pressed: None, rects: Vec::new() }
        } else {
            rx -= 10.0 + 114.0;
            chrome::capsule_group(ui, Id::new("tb-more"), rx, y, &more, None, false)
        };
        if mr.pressed == Some(0) && self.can_share() {
            let items = commands::share_menu(self.pane.active_items().1.len());
            self.menu_request = Some(MenuRequest { items, anchor: mr.rects[0], gravity: platform::Gravity::BelowCentered, min_width: 164.0 });
        }
        if mr.clicked == Some(1) && !self.pane.sel.is_empty() {
            self.exec_now(Cmd::EditTags);
        }
        if mr.pressed == Some(2) {
            let info = self.selection_info();
            let items = commands::action_menu(&info, self.pane.view, ui.theme.tag_colors().to_vec(), self.pane.group, self.pane.sort);
            let has_sel = info.count > 0;
            let items = self.with_custom_actions(items, has_sel, ui);
            let a = mr.rects[2];
            self.menu_request = Some(MenuRequest { items, anchor: a, gravity: platform::Gravity::Below, min_width: 0.0 });
        }
        let group = [SegItem { symbol: "square.grid.3x1.below.line.grid.1x2", enabled: browsing, tooltip: "Group", width: 54.0, chevron: true }];
        rx -= 10.0 + 54.0;
        let gr = chrome::capsule_group(ui, Id::new("tb-group"), rx, y, &group, None, false);
        if gr.pressed == Some(0) {
            let items = commands::group_menu(self.pane.group, Some(self.pane.sort));
            self.menu_request = Some(MenuRequest { items, anchor: gr.rects[0], gravity: platform::Gravity::Below, min_width: 0.0 });
        }
        let views = [
            SegItem { symbol: "square.grid.2x2", enabled: browsing, tooltip: "Icons", width: 38.0, chevron: false },
            SegItem { symbol: "list.bullet", enabled: browsing, tooltip: "List", width: 38.0, chevron: false },
            SegItem { symbol: "rectangle.split.3x1", enabled: browsing, tooltip: "Columns", width: 38.0, chevron: false },
            SegItem { symbol: "rectangle.gallery", enabled: browsing, tooltip: "Gallery", width: 38.0, chevron: false },
        ];
        rx -= 10.0 + 152.0;
        let cur = match self.pane.view {
            ViewMode::Icons => 0,
            ViewMode::List => 1,
            ViewMode::Columns => 2,
            ViewMode::Gallery => 3,
        };
        // Animated pill position for the view switcher.
        let vr = chrome::capsule_group(ui, Id::new("tb-view"), rx, y, &views, browsing.then_some(cur), false);
        if let Some(i) = vr.clicked {
            self.pane.view = [ViewMode::Icons, ViewMode::List, ViewMode::Columns, ViewMode::Gallery][i];
        }

        let title = match (self.pane.view, self.pane.columns.deepest()) {
            _ if in_panel && self.pane.view != ViewMode::Columns => self.panel.as_ref().map(|p| p.title.clone()).unwrap_or_default(),
            _ if self.pane.search.as_ref().is_some_and(|s| !s.is_empty()) => {
                let s = self.pane.search.as_ref().expect("checked");
                if s.this_folder { format!("Searching “{}”", display_name(&s.root)) } else { "Searching “This Computer”".into() }
            }
            (ViewMode::Columns, Some(p)) => display_name(p),
            _ => place_title(&self.pane.place, &self.pane.folder.path),
        };
        let max_w = rx - 12.0 - (nav_right + 12.0);
        if max_w > 30.0 {
            chrome::title(ui, &title, nav_right + 12.0, y + m::TOOLBAR_CONTROL_H * 0.5, max_w);
        }
        let _ = Spring::QUICK;
    }

    fn pane_menu(&self) -> Vec<ui::menu::MenuItem<Cmd>> {
        let mut items = commands::pane_menu(self.is_split(), self.pane.filter.as_ref().is_some_and(|f| !f.closing));
        items.push(ui::menu::MenuItem::action(if self.terminal.visible { "Hide Terminal" } else { "Show Terminal" }, Cmd::ToggleTerminal));
        items
    }

    fn transfer_target(&self) -> Option<(String, bool)> {
        let dest = self.split.as_ref().filter(|s| !s.closing)?.other.dest_folder()?;
        if self.pane.place == Place::Trash { return None; }
        let entries = self.selected_entries();
        if entries.is_empty() { return None; }
        let enabled = entries.iter().all(|e| e.path.parent() != Some(dest.as_path()) && !dest.starts_with(&e.path));
        let mut label = display_name(&dest);
        if label.chars().count() > 32 {
            label = format!("{}…{}", label.chars().take(17).collect::<String>(), label.chars().skip(label.chars().count() - 14).collect::<String>());
        }
        Some((label, enabled))
    }

    fn can_expand(&self) -> bool {
        self.pane.archive.is_none() && self.pane.place != Place::Trash
            && matches!(self.selected_entries().as_slice(), [entry] if crate::archives::browsable(entry))
    }

    pub fn add_pane_actions(&self, items: &mut Vec<search::PaletteItem>) {
        if self.pane.archive.is_some() {
            items.push(search::PaletteItem::action("extract-archive", "Extract", &["archive", "unzip"]));
        } else if self.can_expand() {
            items.push(search::PaletteItem::action("expand-archive", "Expand", &["archive", "unzip"]));
        }
        if let Some(rename) = items.iter_mut().find(|i| i.id == "rename") {
            let n = self.pane.active_items().1.len();
            if n > 1 { rename.title = format!("Rename {n} Items…"); }
        }
        if self.terminal.visible && let Some(item) = items.iter_mut().find(|i| i.id == "toggle-terminal") {
            item.title = "Hide Terminal".into();
        }
        if self.is_split() {
            if let Some(split) = items.iter_mut().find(|i| i.id == "split") { split.title = "Hide Split View".into(); }
            items.push(search::PaletteItem::action("focus-pane", "Focus Other Pane", &["switch", "F6"]));
            if let Some((label, true)) = self.transfer_target() {
                items.push(search::PaletteItem::action("copy-pane", format!("Copy to “{label}”"), &["other pane"]));
                items.push(search::PaletteItem::action("move-pane", format!("Move to “{label}”"), &["other pane"]));
            }
        }
        if self.pane.filter.as_ref().is_some_and(|f| !f.closing)
            && let Some(filter) = items.iter_mut().find(|i| i.id == "filter")
        {
            filter.title = "Hide Filter".into();
        }
    }

    /// Split view and filter shortcuts. They work even while a text field has the keyboard;
    /// returns the indices of the keys they used (the rest go to `keys`).
    fn pane_shortcuts(&mut self, ui: &Ui) -> Vec<usize> {
        let mut used = Vec::new();
        if self.panel.is_some() { return used; }
        for (i, k) in ui.input.keys.iter().enumerate() {
            match crate::keymap::lookup(k) {
                Some(Cmd::FilterItems) if self.pane.filter.as_ref().is_some_and(|f| !f.closing && !f.focused) => self.pane.toggle_filter(),
                Some(c @ (Cmd::ToggleSplit | Cmd::FocusOtherPane | Cmd::FocusLeft | Cmd::FocusRight | Cmd::FilterItems | Cmd::ToggleTerminal)) => {
                    if !k.repeat { self.exec_now(c); }
                }
                _ if k.key == Key::Escape && self.pane.filter.as_ref().is_some_and(|f| !f.closing) => self.dismiss_filter(),
                _ => continue,
            }
            used.push(i);
        }
        used
    }

    fn filter_keys(&mut self, ui: &mut Ui) {
        let Some(f) = self.pane.filter.as_mut() else { return };
        let r = f.edit.handle_keys(ui);
        if r.cancelled {
            self.dismiss_filter();
            return;
        }
        if r.vertical.is_some() || r.tab.is_some() { f.focused = false; }
        self.pane.refresh_filter(self.show_hidden, self.folders_on_top);
        if r.submitted {
            let (folder, _) = self.pane.active_items();
            if let [idx] = folder.order.as_slice() {
                let name = folder.entry(*idx).name.clone();
                self.open_items(vec![name]);
            } else if !folder.order.is_empty() {
                if let Some(f) = self.pane.filter.as_mut() { f.focused = false; }
                self.arrow(&Key::Down, false, ui);
            }
        } else if let Some(dir) = r.vertical {
            self.arrow(if dir > 0 { &Key::Down } else { &Key::Up }, false, ui);
        }
    }

    fn keys(&mut self, ui: &mut Ui, used: &[usize]) {
        let now = ui.time();
        let panel = self.panel.is_some();
        if self.panel.as_ref().is_some_and(|p| p.is_save() && p.name_focused) || self.pane.search.as_ref().is_some_and(|s| s.focused) {
            return;
        }
        // A key moves the selection or the cursor after this frame was laid out: draw the
        // next frame now so the scroll that reveals it (G, End, Ctrl+d, type-select…) starts
        // at once instead of waiting for the next input.
        if ui.input.keys.iter().enumerate().any(|(i, _)| !used.contains(&i)) {
            ui.redraw_in(0.0);
        }
        for (i, k) in ui.input.keys.clone().iter().enumerate() {
            if used.contains(&i) { continue; }
            if let Some(st) = self.pane.search.as_mut() && st.contents && !st.is_empty() {
                if let Some((p, l, c)) = st.grep_key(&k.key) {
                    self.actions.push(AppAction::OpenAtLine(p, l, c));
                }
                if crate::keymap::matches(k, &Cmd::Find) { st.focused = true; }
                if k.key == Key::Escape { self.end_search(); }
                continue;
            }
            if panel && matches!(k.key, Key::Enter | Key::Escape | Key::Char('.') if k.key != Key::Char('.') || crate::keymap::command_chord(k, '.')) {
                self.panel_action(if k.key == Key::Enter { crate::panel::PanelAction::Accept } else { crate::panel::PanelAction::Cancel });
                return;
            }
            if !panel && self.general.vim && self.vim_key(k, ui) { continue; }
            if let Some(mut cmd) = crate::keymap::lookup(k) {
                if panel && !matches!(cmd, Cmd::GoPlace(_) | Cmd::Enclosing | Cmd::Back | Cmd::Forward | Cmd::SetView(_) | Cmd::ToggleHidden | Cmd::NewFolder | Cmd::SelectAll | Cmd::QuickLook) {
                    continue;
                }
                if k.repeat && !matches!(cmd, Cmd::Back | Cmd::Forward | Cmd::Enclosing) { continue; }
                if cmd == Cmd::MoveToTrash && self.pane.place == Place::Trash { cmd = Cmd::DeleteImmediately; }
                self.exec_now(cmd);
                if self.palette.is_some() || self.alert.is_some() || self.pane.rename.is_some() || self.go_sheet.is_some() { return; }
                continue;
            }
            match &k.key {
                Key::Escape if self.pane.search.is_some() && self.pane.sel.is_empty() => self.end_search(),
                Key::Escape => self.pane.active_selection().clear(),
                Key::Up | Key::Down | Key::Left | Key::Right | Key::Home | Key::End if !k.mods.ctrl && !k.mods.logo && !k.mods.alt => self.arrow(&k.key, k.mods.shift, ui),
                Key::Char(c) if !k.mods.ctrl && !k.mods.logo && !k.mods.alt && !c.is_control() => {
                    if now - self.pane.type_time > 1.0 { self.pane.type_buf.clear(); }
                    self.pane.type_time = now;
                    if let Some(t) = &k.text { self.pane.type_buf.push_str(t); } else { self.pane.type_buf.push(*c); }
                    let needle = self.pane.type_buf.to_lowercase();
                    let f = self.pane.active_items().0;
                    if let Some(pos) = f.order.iter().position(|&i| f.label(f.entry(i)).to_lowercase().starts_with(&needle)) {
                        self.choose_index(pos);
                    }
                }
                _ => {}
            }
        }
    }

    fn choose_index(&mut self, index: usize) {
        let p = &mut self.pane;
        let folder = p.active_items().0;
        let Some(&i) = folder.order.get(index) else { return };
        let name = folder.entry(i).name.clone();
        p.active_selection().set_single(name.clone());
        let column = p.active_column();
        if column == 0 { p.reveal(&name); } else { p.columns.reveal(column, index, p.top_inset); }
    }

    /// The Vim selection mode of the focused pane's active folder (reset when the pane, the
    /// folder or the column changes, or the pointer changes the selection).
    fn vim_mode(&mut self) -> crate::vim::Mode {
        let key = (self.pane.uid, self.pane.active_items().0.generation);
        match &self.vim {
            Some((k, m)) if *k == key => m.clone(),
            _ => {
                self.vim = None;
                crate::vim::Mode::Follow
            }
        }
    }

    fn set_vim_mode(&mut self, mode: crate::vim::Mode) {
        let key = (self.pane.uid, self.pane.active_items().0.generation);
        self.vim = (mode != crate::vim::Mode::Follow).then_some((key, mode));
    }

    /// Run a `vim` selection operation on the focused pane's active folder and scroll the
    /// cursor into view.
    fn vim_op(&mut self, op: impl FnOnce(&mut crate::vim::Mode, &mut crate::model::Selection, &[Arc<str>])) {
        let mut mode = self.vim_mode();
        let order: Vec<Arc<str>> = {
            let f = self.pane.active_items().0;
            f.order.iter().map(|&i| f.entry(i).name.clone()).collect()
        };
        op(&mut mode, self.pane.active_selection(), &order);
        self.set_vim_mode(mode);
        let Some(cursor) = self.pane.active_items().1.cursor.clone() else { return };
        let Some(index) = order.iter().position(|n| *n == cursor) else { return };
        let p = &mut self.pane;
        let column = p.active_column();
        if column == 0 { p.reveal(&cursor); } else { p.columns.reveal(column, index, p.top_inset); }
    }

    fn vim_move(&mut self, index: usize) {
        self.vim_op(|m, s, o| crate::vim::motion(m, s, o, index));
    }

    /// The Vim cursor's ring for the focused pane (None unless it can differ from the
    /// selection).
    fn vim_ring(&mut self) -> Option<Arc<str>> {
        if !self.general.vim || self.panel.is_some() || !self.vim_mode().detached() {
            return None;
        }
        self.pane.active_items().1.cursor.clone()
    }

    /// Text of the transient Vim label: a pending prefix, or VISUAL during a range.
    fn vim_badge(&self) -> Option<String> {
        if let Some((c, _, _)) = self.vim_prefix {
            return Some(c.to_string());
        }
        let key = (self.pane.uid, self.pane.active_items().0.generation);
        match &self.vim {
            Some((k, crate::vim::Mode::Visual { .. })) if *k == key && self.general.vim => Some("VISUAL".into()),
            _ => None,
        }
    }

    fn vim_key(&mut self, k: &ui::KeyPress, ui: &mut Ui) -> bool {
        let now = ui.time();
        let prefix = self.vim_prefix.take().filter(|(_, until, uid)| now < *until && *uid == self.pane.uid).map(|p| p.0);
        let half = ((self.pane.rect.h - self.pane.top_inset) / 40.).max(1.) as usize;
        if k.mods.alt || k.mods.logo { return false; }
        if k.key == Key::Escape {
            let mut mode = self.vim_mode();
            let kept = crate::vim::escape(&mut mode);
            self.set_vim_mode(mode);
            return kept;
        }
        // Ctrl+d / Ctrl+u are literal Ctrl (Vim's keys), not the ⌘ modifier.
        if k.mods.ctrl {
            if k.mods.shift { return false; }
            let direction = match k.key { Key::Char('d') => 1, Key::Char('u') => -1, _ => return false };
            let (folder, selection) = self.pane.active_items();
            let cur = selection.cursor.as_ref().and_then(|n| folder.position(n)).unwrap_or(0);
            let end = folder.order.len().saturating_sub(1);
            let count = match self.pane.view {
                ViewMode::Icons => (half/6).max(1) * self.pane.icon.grid(self.pane.rect, &folder.groups).cols,
                ViewMode::Gallery => (self.pane.rect.w / 118.).max(1.) as usize,
                _ => half,
            };
            self.vim_move(cur.saturating_add_signed(direction * count as isize).min(end));
            return true;
        }
        let c = match k.key {
            Key::Enter => { self.exec_now(Cmd::Open); return true; }
            Key::Char(';') if k.mods.shift => ':',
            Key::Char(c) if k.mods.shift => c.to_ascii_uppercase(),
            Key::Char(c) => c,
            _ => return false,
        };
        if k.repeat && !matches!(c, 'j'|'k'|'n'|'N') { return true; }
        match (prefix,c) {
            (Some('g'),'t') => self.exec_now(Cmd::NextTab),
            (Some('g'),'T') => self.exec_now(Cmd::PreviousTab),
            (Some('g'),'g') => self.vim_move(0),
            (Some('y'),'y') => self.exec_now(Cmd::Copy),
            // In the Trash `dd` deletes immediately, after the usual confirmation sheet.
            (Some('d'),'d') if self.pane.place == Place::Trash => self.exec_now(Cmd::DeleteImmediately),
            (Some('d'),'d') => self.exec_now(Cmd::MoveToTrash),
            // `cw` ("change word"): rename the item, or Rename N Items… for a multi-selection.
            (Some('c'),'w') => self.exec_now(Cmd::Rename),
            (_, 'g'|'y'|'d'|'c') => {
                self.vim_prefix = Some((c,now + 1.,self.pane.uid));
                ui.redraw_in(1.);
                ui.animate_continuously();
            }
            (_, 'G') => self.vim_move(self.pane.active_items().0.order.len().saturating_sub(1)),
            (_, 'h') => self.exec_now(Cmd::Enclosing),
            (_, 'l') => self.exec_now(Cmd::Open),
            (_, 'p') => self.exec_now(Cmd::Paste),
            (_, '/') => self.exec_now(Cmd::FilterItems),
            (_, ':') => self.palette = Some(crate::palette::Palette::commands()),
            (_, 'v') => self.vim_op(crate::vim::toggle),
            (_, 'V') => self.vim_op(crate::vim::visual),
            (_, 'j'|'k'|'n'|'N') => {
                let (f,s) = self.pane.active_items();
                let n = f.order.len();
                if n == 0 { return true; }
                let current = s.cursor.as_ref().and_then(|name| f.position(name));
                let idx = match (current, c) {
                    (Some(i),'k') => i.saturating_sub(1),
                    (Some(i),'j') => (i+1).min(n-1),
                    (Some(i),'N') => (i+n-1)%n,
                    (Some(i),_) => (i+1)%n,
                    (None,'N') => n-1,
                    _ => 0,
                };
                self.vim_move(idx);
            }
            _ => {}
        }
        true
    }

    fn select_and_reveal(&mut self, name: Arc<str>, ui: &mut Ui) {
        self.pane.sel.set_single(name.clone());
        self.reveal(name, ui);
    }

    fn reveal(&mut self, name: Arc<str>, _ui: &mut Ui) {
        self.pane.reveal(&name);
    }

    fn arrow(&mut self, key: &Key, shift: bool, ui: &mut Ui) {
        if self.pane.view == ViewMode::Columns {
            let mut ca = Vec::new();
            let t = &mut self.pane;
            let r = t.columns.arrow(key, &t.folder, &mut t.sel, &mut ca);
            self.apply_column_actions(ca);
            if let Some((ci, pos)) = r {
                let top = self.pane.top_inset;
                self.pane.columns.reveal(ci, pos, top);
            }
            return;
        }
        let f = &self.pane.folder;
        let n = f.order.len();
        if n == 0 {
            return;
        }
        let cur = self.pane.sel.cursor.as_ref().and_then(|c| f.position(c));
        let area = self.pane.rect;
        let gallery = self.pane.view == ViewMode::Gallery;
        let cols = match self.pane.view {
            ViewMode::List | ViewMode::Gallery => 1,
            _ => self.pane.icon.grid(area, &f.groups).cols,
        };
        let grouped_grid = (cols > 1 && !f.groups.is_empty()).then(|| self.pane.icon.grid(area, &f.groups));
        let next = match (cur, key) {
            (None, Key::End) => n - 1,
            (None, _) => 0,
            (Some(_), Key::Home) => 0,
            (Some(_), Key::End) => n - 1,
            (Some(c), Key::Left) if cols > 1 || gallery => c.saturating_sub(1),
            (Some(c), Key::Right) if cols > 1 || gallery => (c + 1).min(n - 1),
            (Some(c), Key::Up | Key::Down) if gallery => c,
            (Some(c), Key::Up) if grouped_grid.is_some() => grouped_grid.as_ref().map(|g| g.nearest_in_row(n, c, -1)).unwrap_or(c),
            (Some(c), Key::Down) if grouped_grid.is_some() => grouped_grid.as_ref().map(|g| g.nearest_in_row(n, c, 1)).unwrap_or(c),
            (Some(c), Key::Up) => c.saturating_sub(cols),
            (Some(c), Key::Down) => {
                if c + cols < n {
                    c + cols
                } else {
                    c
                }
            }
            (Some(c), _) => c,
        };
        let name = f.entry(f.order[next]).name.clone();
        if shift {
            let folder = &self.pane.folder;
            self.pane.sel.extend_to(folder, name.clone(), false);
            if let Some(pos) = self.pane.folder.position(&name) {
                match self.pane.view {
                    ViewMode::List => self.pane.list.reveal(area, pos, &self.pane.folder.groups, true),
                    _ => self.pane.icon.reveal(area, pos, &self.pane.folder.groups, self.pane.top_inset, true),
                }
            }
        } else {
            self.select_and_reveal(name, ui);
        }
    }

    /// Selected entries in display order.
    fn selected_entries(&self) -> Vec<&fsx::Entry> {
        let (f, sel) = self.pane.active_items();
        f.order.iter().map(|&i| f.entry(i)).filter(|e| sel.contains(&e.name)).collect()
    }

    /// Names of the selected items in display order (Quick Look follows the selection).
    pub fn selected_names(&self) -> Vec<Arc<str>> {
        self.selected_entries().iter().map(|e| e.name.clone()).collect()
    }

    pub fn selected_owned(&self) -> Vec<fsx::Entry> {
        self.selected_entries().into_iter().cloned().collect()
    }

    pub fn selection_info(&self) -> SelectionInfo {
        let sel = self.selected_entries();
        SelectionInfo {
            count: sel.len(),
            single_name: if sel.len() == 1 { Some(self.pane.active_items().0.label(sel[0]).to_string()) } else { None },
            can_share: self.can_share() && !sel.is_empty(),
            all_dirs: !sel.is_empty() && sel.iter().all(|e| e.is_dir()),
            any_dir: sel.iter().any(|e| e.is_dir()),
            in_trash: self.pane.place == Place::Trash,
            in_search: self.pane.search.as_ref().is_some_and(|s| !s.is_empty()),
            tag_state: tag_state(&sel),
            open_with: if sel.is_empty() || sel.iter().any(|e| e.is_dir()) {
                Vec::new()
            } else {
                let mut mimes: Vec<&str> = Vec::new();
                for e in &sel {
                    if !mimes.contains(&&*e.mime) {
                        mimes.push(&e.mime);
                    }
                }
                crate::appdb::open_with_candidates(&mimes)
            },
        }
    }

    fn exec_now(&mut self, cmd: Cmd) {
        let a = self.exec(cmd);
        self.actions.extend(a);
    }

    /// Empty Trash once `count`, the true number of items in it, is known: ask first (unless
    /// Settings says not to), or do nothing when it is already empty.
    pub fn empty_trash(&mut self, count: usize) -> Vec<AppAction> {
        if count == 0 {
            return Vec::new();
        }
        if !self.general.warn_before_emptying_trash {
            return vec![AppAction::Job(fsx::JobSpec::EmptyTrash)];
        }
        self.alert = Some(Alert::new(AlertKind::ConfirmEmptyTrash, "Are you sure you want to permanently erase the items in the Trash?", "You can’t undo this action.").buttons(&["Cancel", "Empty Trash"], Some(0), Some(0)).destructive(1).caution());
        Vec::new()
    }

    /// Run a command from a menu or shortcut.
    pub fn exec(&mut self, cmd: Cmd) -> Vec<AppAction> {
        let mut out = Vec::new();
        if self.pane.archive.is_some() && crate::archives::blocked(&cmd) { return out; }
        // Virtual AirDrop has no filesystem destination. In particular never
        // let Paste, New Folder or Add to Sidebar fall through to $HOME.
        if self.pane.showing_airdrop() && matches!(cmd,
            Cmd::NewFolder | Cmd::Paste | Cmd::GetInfo | Cmd::AddToSidebar | Cmd::Enclosing |
            Cmd::FilterItems | Cmd::ShowViewOptions | Cmd::SetView(_) | Cmd::QuickAction(_)
        ) { return out; }
        match cmd {
            Cmd::ExtractArchive => out.extend(self.archive_extract(None)),
            Cmd::ExpandArchive => {
                if self.can_expand() && let Some(archive) = self.selected_paths().pop() {
                    out.push(AppAction::Job(fsx::JobSpec::Extract { archive, dest_dir: None }));
                }
            }
            Cmd::CopyToOtherPane if self.pane.archive.is_some() => {
                if !self.selected_entries().is_empty() && let Some(dest) = self.split.as_ref().and_then(|s| s.other.dest_folder()) {
                    out.extend(self.archive_extract(Some(dest)));
                }
            }
            Cmd::Copy if self.pane.archive.is_some() => self.archive_cache(crate::archives::Purpose::Copy, self.selected_paths()),
            Cmd::QuickLook if self.pane.archive.is_some() => self.archive_cache(crate::archives::Purpose::Preview, self.selected_paths()),
            Cmd::NewWindow if self.pane.archive.is_some() => {
                if let Some(parent) = self.pane.archive.as_ref().and_then(|a| a.path.parent()) {
                    out.push(AppAction::NewWindow(parent.to_owned()));
                }
            }
            Cmd::ToggleTerminal => {
                if self.panel.is_none() { self.terminal.toggle(); }
            }
            Cmd::Back => self.back(),
            Cmd::Forward => self.forward(),
            Cmd::Enclosing => self.enclosing(),
            Cmd::CloseTab => self.close_tab(self.tab_index),
            Cmd::NextTab | Cmd::PreviousTab => {
                let n = self.tab_count();
                self.select_tab((self.tab_index + if cmd == Cmd::NextTab { 1 } else { n-1 }) % n);
            }
            Cmd::ToggleTabBar => self.show_tab_bar = !self.show_tab_bar,
            Cmd::TogglePathBar => self.show_path_bar = !self.show_path_bar,
            Cmd::ToggleStatusBar => self.show_status_bar = !self.show_status_bar,
            Cmd::Undo => out.push(AppAction::Undo),
            Cmd::Redo => out.push(AppAction::Redo),
            Cmd::PasteMove => {
                if let Some(dest) = self.pane.dest_folder() { out.push(AppAction::Paste { dest, mv: true }); }
            }
            Cmd::Find => self.start_search(),
            Cmd::Palette => self.palette = Some(crate::palette::Palette::new()),
            Cmd::FocusLeft | Cmd::FocusRight => { if self.is_split() { self.focus_side(cmd == Cmd::FocusLeft); } }
            Cmd::Quit => out.push(AppAction::Command(Cmd::Quit)),
            Cmd::ToggleSplit => self.toggle_split(),
            Cmd::FocusOtherPane => self.focus_other(),
            Cmd::FilterItems => {
                if self.panel.is_none() {
                    self.end_search();
                    if self.pane.filter.as_ref().is_some_and(|f| !f.closing) {
                        self.dismiss_filter();
                    } else {
                        self.pane.toggle_filter();
                    }
                }
            }
            Cmd::CopyToOtherPane | Cmd::MoveToOtherPane => {
                if let Some((_, true)) = self.transfer_target()
                    && let Some(dest_dir) = self.split.as_ref().and_then(|s| s.other.dest_folder())
                {
                    let sources = self.selected_paths();
                    let job = if cmd == Cmd::CopyToOtherPane {
                        fsx::JobSpec::Copy { sources, dest_dir }
                    } else {
                        fsx::JobSpec::Move { sources, dest_dir }
                    };
                    out.push(AppAction::Job(job));
                }
            }
            Cmd::Open => {
                let names: Vec<_> = self.pane.active_items().1.items.iter().cloned().collect();
                self.open_items(names);
            }
            Cmd::OpenInNewWindow => {
                for e in self.selected_entries() {
                    if e.is_dir() {
                        out.push(AppAction::NewWindow(e.path.to_path_buf()));
                    }
                }
            }
            Cmd::OpenInNewTab => {
                let dirs: Vec<PathBuf> = self.selected_entries().iter().filter(|e| e.is_dir()).map(|e| e.path.to_path_buf()).collect();
                for d in dirs {
                    self.new_tab(Place::Path(d));
                }
            }
            Cmd::NewWindow => out.push(AppAction::NewWindow(self.pane.folder.path.clone())),
            Cmd::NewTab => {
                let p = self.pane.place.clone();
                self.new_tab(p);
            }
            Cmd::SetView(v) => {
                self.pane.view = v;
                self.remember_view();
            }
            Cmd::TextSize(s) => {
                self.pane.icon.label_font = FontSpec::regular(s as f32);
                self.remember_view();
            }
            Cmd::SortBy(Some(k)) => {
                self.pane.sort = k;
                self.pane.ascending = k.default_ascending();
                let t = &mut self.pane;
                t.folder.refresh_order(t.sort, t.ascending, self.show_hidden, self.folders_on_top && t.sort == SortKey::Name, true);
                self.remember_view();
            }
            Cmd::ToggleHidden => {
                self.show_hidden = !self.show_hidden;
                let (hidden, first) = (self.show_hidden, self.folders_on_top);
                for (t, _) in self.all_panes_mut() {
                    t.folder.refresh_order(t.sort, t.ascending, hidden, first && t.sort == SortKey::Name, true);
                    for c in &mut t.columns.cols {
                        c.folder.refresh_order(SortKey::Name, true, hidden, false, true);
                    }
                }
            }
            Cmd::SelectAll => {
                let f = self.pane.active_items().0;
                self.pane.active_selection().items = f.order.iter().map(|&i| f.entry(i).name.clone()).collect();
            }
            Cmd::CopyAsPathname => {
                let paths: Vec<String> = self.selected_entries().iter().map(|e| e.path.to_string_lossy().into_owned()).collect();
                let text = paths.join("\n");
                out.push(AppAction::Clipboard(vec![("text/plain;charset=utf-8".into(), text.clone().into_bytes()), ("UTF8_STRING".into(), text.into_bytes())]));
            }
            Cmd::Copy => {
                let sel = self.selected_entries();
                if !sel.is_empty() {
                    out.push(AppAction::Clipboard(clipboard_files(&sel, false)));
                }
            }
            Cmd::Cut => {
                let sel = self.selected_entries();
                if !sel.is_empty() {
                    out.push(AppAction::Clipboard(clipboard_files(&sel, true)));
                }
            }
            Cmd::OpenTerminalHere => {
                if let Some(e) = self.selected_entries().first() {
                    crate::launch::open_terminal(&e.path);
                }
            }
            Cmd::ShowDiskUsage => {
                let target = match self.selected_entries().as_slice() {
                    [e] if e.is_dir() && self.pane.place != Place::Trash => Some(e.path.to_path_buf()),
                    _ => self.pane.dest_folder(),
                };
                if let Some(p) = target {
                    out.push(AppAction::DiskUsage(p));
                }
            }
            Cmd::GetInfo => {
                let mut items: Vec<fsx::Entry> = self.selected_entries().into_iter().cloned().collect();
                if items.is_empty() {
                    // Get Info on the folder itself.
                    if let Ok(e) = fsx::Entry::from_path(&self.pane.folder.path) {
                        items.push(e);
                    }
                }
                out.push(AppAction::GetInfo(items));
            }
            Cmd::SidebarOpen(how) => {
                if let Some(place) = self.sidebar_ctx.take() {
                    match (how, &place) {
                        (0, _) => self.go(place),
                        (1, Place::Path(p)) => out.push(AppAction::NewWindow(p.clone())),
                        (2, Place::Path(p)) => self.new_tab(Place::Path(p.clone())),
                        _ => self.go(place),
                    }
                }
            }
            Cmd::SidebarEject => {
                if let Some(place) = self.sidebar_ctx.take()
                    && let Place::Path(p) = &place
                {
                    let id = self.sidebar.item_for(&place).and_then(|i| i.volume.clone());
                    out.push(AppAction::Eject { id, path: p.clone() });
                }
            }
            Cmd::RemoveFromSidebar => {
                if let Some(place) = self.sidebar_ctx.take() {
                    if let Place::Server(uri) = place {
                        crate::servers::update(self.waker.clone(), self.id, crate::servers::Edit::Forget(uri));
                    } else {
                        out.push(AppAction::RemoveFromSidebar(place));
                    }
                }
            }
            Cmd::SidebarInfo => {
                if let Some(Place::Path(p)) = self.sidebar_ctx.take()
                    && let Ok(e) = fsx::Entry::from_path(&p)
                {
                    out.push(AppAction::GetInfo(vec![e]));
                }
            }
            Cmd::SearchMode(i) => {
                if let Some(st) = self.pane.search.as_mut() {
                    st.options.mode = crate::search_ui::mode_from_index(i);
                    st.rerun(0.0);
                }
            }
            Cmd::SearchToggle(i) => {
                if let Some(st) = self.pane.search.as_mut() {
                    match i {
                        0 => st.options.case = if st.options.case == search::CaseMode::Sensitive { search::CaseMode::Insensitive } else { search::CaseMode::Sensitive },
                        1 => st.options.whole_word = !st.options.whole_word,
                        _ => st.options.include_hidden = if st.options.include_hidden == Some(true) { None } else { Some(true) },
                    }
                    st.rerun(0.0);
                }
            }
            Cmd::MoveToTrash => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::Trash { items }));
                }
            }
            Cmd::DeleteImmediately => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    let what = match items.as_slice() {
                        [one] => format!("“{}”", display_name(one)),
                        v => format!("these {} items", v.len()),
                    };
                    self.alert = Some(Alert::new(AlertKind::ConfirmDelete(items), format!("Are you sure you want to delete {what} immediately?"), "You can’t undo this action.").buttons(&["Cancel", "Delete"], Some(0), Some(0)).destructive(1).caution());
                }
            }
            Cmd::EmptyTrash => match crate::trashstate::current_count() {
                Some(n) => out.extend(self.empty_trash(n)),
                // Counting reads every trash folder (maybe on a slow mount): not here.
                None => out.push(AppAction::CountTrashThenEmpty),
            },
            Cmd::PutBack => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::PutBack { items }));
                }
            }
            Cmd::Duplicate => {
                let sources = self.selected_paths();
                if !sources.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::Duplicate { sources }));
                }
            }
            Cmd::MakeAlias => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::MakeSymlink { items, dest_dir: None }));
                }
            }
            Cmd::Compress => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::Compress { items }));
                }
            }
            Cmd::NewFolder => {
                if self.pane.place != Place::Trash {
                    out.push(AppAction::Job(fsx::JobSpec::NewFolder { parent: self.pane.folder.path.clone(), name: None }));
                }
            }
            Cmd::NewFolderWithSelection => {
                let items = self.selected_paths();
                if !items.is_empty() {
                    out.push(AppAction::Job(fsx::JobSpec::NewFolderWithSelection { items, name: None }));
                }
            }
            Cmd::Paste => {
                if self.pane.place != Place::Trash {
                    out.push(AppAction::Paste { dest: self.pane.folder.path.clone(), mv: false });
                }
            }
            Cmd::ToggleTag(i) => self.toggle_tag(i),
            Cmd::RenameOption(i, value) => {
                if let Some(sheet) = &mut self.batch { sheet.choose(i, value); }
            }
            Cmd::Rename if self.pane.place == Place::Trash || self.panel.is_some() => {}
            Cmd::Rename if self.pane.active_items().1.len() > 1 => {
                let selected = self.selected_entries();
                let (folder, _) = self.pane.active_items();
                let batch = fsx::RenameBatch::new(selected.into_iter().map(fsx::RenameItem::from_entry).collect())
                    .with_names_in(&folder.path, folder.entries.iter().filter_map(|e| e.path.file_name().map(|n| n.to_owned())));
                self.batch = Some(crate::batch::Sheet::new(batch));
            }
            Cmd::Rename => {
                if let Some(n) = self.pane.sel.items.iter().next().cloned()
                    && self.pane.sel.len() == 1
                {
                    self.start_rename(n);
                }
            }
            Cmd::SetFilter(i) => {
                if let Some(p) = self.panel.as_mut() {
                    p.current_filter = Some(i);
                    // Selected items that no longer match are deselected.
                    let keep: Vec<Arc<str>> = self.selected_entries().iter().filter(|e| self.panel.as_ref().is_some_and(|p| p.enabled(e))).map(|e| e.name.clone()).collect();
                    self.pane.sel.items = keep.into_iter().collect();
                }
            }
            Cmd::SetChoice(i, v) => {
                if let Some(p) = self.panel.as_mut()
                    && let Some(slot) = p.choice_values.get_mut(i)
                {
                    *slot = v;
                }
            }
            Cmd::QuickLook => {
                let items: Vec<fsx::Entry> = self.selected_entries().into_iter().cloned().collect();
                let cur = self.pane.sel.cursor.clone();
                let idx = cur.and_then(|c| items.iter().position(|e| e.name == c)).unwrap_or(0);
                if !items.is_empty() {
                    out.push(AppAction::QuickLook(items, idx));
                }
            }
            Cmd::OpenWith(id) => {
                let paths = self.selected_paths();
                if !paths.is_empty() {
                    let waker = self.waker.clone();
                    let win = self.id;
                    crate::appdb::open_with(&id, paths, move |message| waker.send(AppMsg::Alert { win, title: "The document couldn’t be opened.".into(), message }));
                }
            }
            Cmd::ForgetServer(uri) => crate::servers::update(self.waker.clone(), self.id, crate::servers::Edit::Forget(uri)),
            c @ (Cmd::GoToFolder | Cmd::ConnectToServer) => {
                if self.panel.is_none() {
                    use crate::gosheet::{FolderSheet, GoSheet};
                    let waker = self.waker.clone();
                    self.go_sheet = Some(if c == Cmd::GoToFolder {
                        GoSheet::Folder(FolderSheet::new(Arc::new(move || waker.send(AppMsg::Redraw))))
                    } else {
                        GoSheet::Server(Box::new(crate::servers::ServerSheet::new(&self.sidebar.servers)))
                    });
                }
            }
            Cmd::QuickAction(id) => {
                // The selection the menu was opened on (it is still selected; a menu is modal).
                let ctx = self.quick_menu.as_ref().map(|q| q.ctx.clone()).or_else(|| self.quick_context(!self.pane.sel.is_empty()));
                if let Some(ctx) = ctx {
                    crate::quick::run(&id, ctx, self.id, &self.waker);
                }
            }
            Cmd::GoPlace(which) => {
                use crate::sidebar::user_dir;
                let place = match which {
                    "home" => home_dir().map(Place::Path),
                    "desktop" => user_dir("DESKTOP", "Desktop").map(Place::Path),
                    "documents" => user_dir("DOCUMENTS", "Documents").map(Place::Path),
                    "downloads" => user_dir("DOWNLOAD", "Downloads").map(Place::Path),
                    "applications" => Some(Place::Applications),
                    "recents" => Some(Place::Recents),
                    "network" => Some(Place::Network),
                    "computer" => Some(Place::Path(PathBuf::from("/"))),
                    _ => None,
                };
                if let Some(p) = place {
                    self.go(p);
                }
            }
            Cmd::EditTags => {
                log::debug!("edit tags for {} items", self.pane.sel.len());
                let paths = self.selected_paths();
                if !paths.is_empty() && self.pane.place != Place::Trash {
                    self.tag_sheet = Some(crate::tagsheet::TagSheet::new(paths));
                }
            }
            Cmd::ShowInEnclosingFolder => {
                if let Some(e) = self.selected_entries().first()
                    && let Some(parent) = e.path.parent()
                {
                    let name = e.name.clone();
                    let parent = parent.to_path_buf();
                    self.end_search();
                    self.go_path(parent, Some(name));
                }
            }
            Cmd::OpenAirDrop if self.panel.is_none() && crate::airdrop::installed() => self.go(Place::AirDrop),
            Cmd::OpenAirDrop => {}
            Cmd::Share(_) if !self.can_share() => {}
            Cmd::Share(ShareTarget::AirDrop) => self.airdrop(crate::airdrop::Request::Share(self.selected_paths(), None)),
            Cmd::Share(ShareTarget::Mail) => {
                let paths = self.selected_paths();
                if let Err(message) = crate::launch::share_by_email(&paths) {
                    self.alert = Some(Alert::new(AlertKind::Info, "The items couldn’t be shared.", message).caution());
                }
            }
            Cmd::Share(ShareTarget::Clipboard) => {
                let sel = self.selected_entries();
                if !sel.is_empty() {
                    out.push(AppAction::Clipboard(clipboard_files(&sel, false)));
                }
            }
            Cmd::AddToSidebar => {
                let target = match self.selected_entries().as_slice() {
                    [e] if e.is_dir() => Some(e.path.to_path_buf()),
                    [] => Some(self.pane.folder.path.clone()),
                    _ => None,
                };
                if let Some(p) = target {
                    out.push(AppAction::AddFavorite(p));
                }
            }
            Cmd::GroupBy(k) => {
                self.pane.group = k;
                let show_hidden = self.show_hidden;
                let fot = self.folders_on_top && self.pane.sort == SortKey::Name;
                let t = &mut self.pane;
                t.folder.group_by = k;
                t.folder.refresh_order(t.sort, t.ascending, show_hidden, fot, true);
                self.remember_view();
            }
            Cmd::ShowViewOptions => out.push(AppAction::Command(Cmd::ShowViewOptions)),
            Cmd::ShowSettings => out.push(AppAction::Command(Cmd::ShowSettings)),
            Cmd::MergeAllWindows => out.push(AppAction::Command(Cmd::MergeAllWindows)),
            other => log::info!("command not available yet: {other:?}"),
        }
        out
    }
}

/// Clipboard representation of files, understood by GTK/Qt file managers and browsers.
pub(crate) fn clipboard_files(sel: &[&fsx::Entry], cut: bool) -> Vec<(String, Vec<u8>)> {
    let uris: Vec<String> = sel.iter().map(|e| path_to_uri(&e.path)).collect();
    let list = uris.join("\r\n") + "\r\n";
    let gnome = format!("{}\n{}", if cut { "cut" } else { "copy" }, uris.join("\n"));
    let text = sel.iter().map(|e| e.path.to_string_lossy().into_owned()).collect::<Vec<_>>().join("\n");
    vec![
        ("text/uri-list".into(), list.into_bytes()),
        ("x-special/gnome-copied-files".into(), gnome.into_bytes()),
        ("application/x-kde-cutselection".into(), if cut { b"1".to_vec() } else { b"0".to_vec() }),
        ("text/plain;charset=utf-8".into(), text.into_bytes()),
    ]
}

/// `file://` URI with percent-encoding of everything outside the unreserved set and '/'.
pub fn path_to_uri(p: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut s = String::from("file://");
    for &b in p.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            s.push(b as char);
        } else {
            s.push_str(&format!("%{b:02X}"));
        }
    }
    s
}

/// Finder's tag dot state for the selection: 0 none, 1 all, 2 some (from the listing's masks).
fn tag_state(sel: &[&fsx::Entry]) -> Vec<u8> {
    (0..fsx::TagColor::ALL.len())
        .map(|i| {
            let n = sel.iter().filter(|e| e.tag_colors & (1 << i) != 0).count();
            if n == 0 { 0 } else if n == sel.len() { 1 } else { 2 }
        })
        .collect()
}

fn dir_event_generation(ev: &fsx::DirEvent) -> u64 {
    use fsx::DirEvent::*;
    match ev {
        Batch { generation, .. } | Done { generation, .. } | Upsert { generation, .. } | Remove { generation, .. } | Sniffed { generation, .. } | Gone { generation } => *generation,
    }
}

/// Bytes available to unprivileged users on the filesystem holding `p`.
pub fn free_space(p: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(p.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid path and out-pointer.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// Whether the current user may create files in `dir`.
fn dir_writable(dir: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_bytes()) else { return false };
    // SAFETY: valid NUL-terminated path.
    unsafe { libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::FolderView;

    fn remembered(view: ViewMode, always: bool, browse: bool) -> FolderView {
        FolderView { show_git: None, calc_sizes: None, list_columns: Vec::new(), show_preview: None, view, sort: SortKey::Name, ascending: true, icon_size: None, group: None, text_size: None, always, browse }
    }

    #[test]
    fn folders_reopen_in_their_own_view() {
        use ViewMode::*;
        // Never seen: the default view, whatever the window showed before.
        assert_eq!(folder_view_mode(None, None, Icons), Icons);
        assert_eq!(folder_view_mode(None, None, Columns), Columns);
        // Last shown in List: List again.
        assert_eq!(folder_view_mode(Some(&remembered(List, false, false)), None, Icons), List);
        // The parent's "Browse in" beats the folder's last view, "Always open in" beats both.
        assert_eq!(folder_view_mode(Some(&remembered(List, false, false)), Some(Gallery), Icons), Gallery);
        assert_eq!(folder_view_mode(None, Some(Gallery), Icons), Gallery);
        assert_eq!(folder_view_mode(Some(&remembered(Columns, true, false)), Some(Gallery), Icons), Columns);
    }
}
