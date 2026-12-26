//! The application: owns the GPU context, theme and all windows; routes platform events.

use std::path::PathBuf;

use ahash::AHashMap;
use platform::{App, Event, Platform, WindowId, WindowOptions};
use ui::theme::{Accent, Appearance, Theme};
use ui::{Gfx, WindowRuntime, timer_window};

use crate::browser::{AppAction, AppMsg, BrowserWindow};
use crate::commands::Cmd;
use crate::menuhost::{self, HostEvent, MenuPopup};

pub const APP_ID: &str = "dev.macsuite.Finder";

#[derive(Clone, Copy, Debug)]
pub enum VolumeOp {
    Mount,
    Eject,
}
const PROGRESS_TIMER: u64 = u64::MAX - 11;
/// Fires shortly after a menu lost keyboard focus; the menus close unless focus came back.
/// `trash:/` or `trash:///`: the address launchers use for the Trash.
pub fn is_trash_uri(s: &str) -> bool {
    s.trim_end_matches('/') == "trash:"
}

const MENU_FOCUS_TIMER: u64 = u64::MAX - 12;
const PASTE_REQ_BASE: u64 = 1 << 40;

const DRAG_ICON_W: u32 = 112;
const DRAG_ICON_H: u32 = 104;
const DRAG_ICON_SIZE: u32 = 64;

struct DragIcon {
    rt: WindowRuntime,
    entries: Vec<fsx::Entry>,
    label: String,
}

pub struct FinderApp {
    git: Option<vcs::StatusService>,
    gfx: Gfx,
    theme: Theme,
    windows: AHashMap<WindowId, (WindowRuntime, BrowserWindow)>,
    menus: AHashMap<WindowId, MenuPopup>,
    /// A command chosen in a menu, run once the menu finished closing.
    pending_cmd: Vec<(WindowId, Cmd)>,
    exit: bool,
    script: Option<crate::script::Script>,
    jobs: crate::jobs::Jobs,
    /// The progress window ("Copy") for long file operations.
    progress: Option<WindowRuntime>,
    paste_seq: u64,
    volumes: Option<desktop::volumes::VolumeMonitor>,
    volume_list: Vec<desktop::volumes::Volume>,
    /// Files we are dragging (to choose move vs copy on drop).
    drag_sources: Vec<PathBuf>,
    /// The picture that follows the pointer while files are dragged out of a window.
    drag_icon: Option<DragIcon>,
    /// The surface that has keyboard focus (a window or a menu popup).
    kb_focus: Option<WindowId>,
    /// Menu bar surfaces floating above browser windows (`menubar`), by their own window id.
    menubars: AHashMap<WindowId, crate::menubar::BarSurface>,
    /// Owners whose bar could not be created (do not retry every frame).
    bar_failed: ahash::AHashSet<WindowId>,
    /// The last press landed on a menu bar while one of its menus was open (it closed that menu).
    bar_press: bool,
    /// Frames each window has drawn (a bar waits until its window is surely mapped).
    frames: AHashMap<WindowId, u32>,
    /// Items being dragged out of an archive (staged for other apps).
    archive_drag: Option<crate::archives::DragStage>,
    /// Indexed search (started in the background; not in portal mode).
    search: Option<search::SearchService>,
    palette_handles: AHashMap<WindowId, search::QueryHandle>,
    ql: Option<(WindowRuntime, crate::quicklook::QuickLook)>,
    pub settings: crate::prefs::Settings,
    inbox: std::sync::Arc<crate::LaunchInbox>,
    pub sounds: sound::Sounds,
    last_window: Option<WindowId>,
    /// View ▸ Show View Options window (one at a time; follows the front browser window).
    viewopts: Option<WindowRuntime>,
    /// The Settings window.
    settings_win: Option<(WindowRuntime, crate::settings_ui::SettingsWin)>,
    /// Software Update: what it knows, and its window (Finder ▸ Check for Updates…).
    update: crate::updates::Controller,
    update_win: Option<(WindowRuntime, crate::update_ui::UpdateWin)>,
    /// The startup offer to become the default file manager was shown this run.
    offered_default: bool,
    infos: AHashMap<WindowId, (WindowRuntime, crate::getinfo::GetInfo)>,
    /// File ▸ Show Disk Usage windows.
    usage: AHashMap<WindowId, (WindowRuntime, crate::usage::DiskUsage)>,
    /// Portal mode: incoming chooser requests; the process outlives its windows.
    chooser: Option<std::sync::mpsc::Receiver<portal::ChooserEvent>>,
    /// Session restore and saving (see `session.rs`).
    session: SessionState,
}

/// Session bookkeeping: the save timer runs only while `dirty`.
#[derive(Default)]
struct SessionState {
    dirty: bool,
    /// The last session written (identical snapshots aren't written again).
    last: Option<crate::session::Session>,
    /// The session file is being read at launch; nothing is saved meanwhile.
    restoring: bool,
    /// When the read started (logged, to check it stays within the first frames).
    read_started: Option<std::time::Instant>,
    /// The default window opened because the file took longer than the deadline, and whether
    /// the user has used it yet.
    placeholder: Option<(WindowId, bool)>,
}

fn event_window(ev: &Event) -> Option<WindowId> {
    Some(match ev {
        Event::Configure { win, .. }
        | Event::Draw { win }
        | Event::CloseRequested { win }
        | Event::PopupDone { win }
        | Event::PointerEnter { win, .. }
        | Event::PointerLeave { win }
        | Event::PointerMotion { win, .. }
        | Event::PointerButton { win, .. }
        | Event::Scroll { win, .. }
        | Event::KeyboardFocus { win, .. }
        | Event::DndEnter { win, .. }
        | Event::DndMotion { win, .. }
        | Event::DndLeave { win }
        | Event::DndDrop { win, .. }
        | Event::DropData { win, .. } => *win,
        Event::Key { win, .. } => (*win)?,
        _ => return None,
    })
}

/// Read the desktop appearance preference (GNOME/GTK setting, then the portal default).
pub fn system_appearance() -> Appearance {
    if let Ok(v) = std::env::var("MACSUITE_APPEARANCE") {
        return if v.eq_ignore_ascii_case("light") { Appearance::Light } else { Appearance::Dark };
    }
    let out = std::process::Command::new("gsettings").args(["get", "org.gnome.desktop.interface", "color-scheme"]).output();
    match out {
        Ok(o) if String::from_utf8_lossy(&o.stdout).contains("light") => Appearance::Light,
        Ok(o) if String::from_utf8_lossy(&o.stdout).contains("dark") => Appearance::Dark,
        _ => Appearance::Light,
    }
}

impl FinderApp {
    pub fn new(p: &mut Platform, settings: crate::prefs::Settings, inbox: std::sync::Arc<crate::LaunchInbox>, start: Option<Vec<PathBuf>>, chooser: Option<std::sync::mpsc::Receiver<portal::ChooserEvent>>) -> Result<FinderApp, String> {
        crate::keymap::init(&settings.general.command_key);
        let text = gfx::TextSystem::new();
        let res = gfx::Resources::new(text);
        let mut app = FinderApp { git: None, gfx: Gfx::new(res), theme: Theme::new(system_appearance(), Accent::Blue), windows: AHashMap::new(), menus: AHashMap::new(), pending_cmd: Vec::new(), exit: false, script: crate::script::Script::from_env(), jobs: crate::jobs::Jobs::new(p.waker()), progress: None, paste_seq: 0, volumes: None, volume_list: Vec::new(), drag_sources: Vec::new(), drag_icon: None, kb_focus: None, menubars: AHashMap::new(), bar_failed: Default::default(), bar_press: false, frames: AHashMap::new(), archive_drag: None, search: None, palette_handles: AHashMap::new(), ql: None, settings: Default::default(), inbox: Default::default(), sounds: sound::Sounds::new(sound::SoundPrefs::default()), last_window: None, infos: AHashMap::new(), usage: AHashMap::new(), chooser, viewopts: None, settings_win: None, offered_default: false, session: SessionState::default(), update: crate::updates::Controller::new(p.waker()), update_win: None };
        if app.script.is_some() {
            p.set_timer(crate::script::TIMER_ID, std::time::Duration::from_millis(1500));
        }
        // Disks: UDisks2 when available, the mount table otherwise. The first list arrives
        // asynchronously, so startup never waits on D-Bus.
        crate::trashstate::start(p.waker());
        let vw = p.waker();
        app.volumes = Some(desktop::volumes::VolumeMonitor::start(desktop::volumes::MonitorConfig::default(), move |v| vw.send(AppMsg::Volumes(v.to_vec()))));
        if app.chooser.is_none() {
            crate::git::init(p.waker());
            // Indexing runs at idle priority with its own limits (search.toml); a broken config
            // falls back to the defaults rather than disabling search.
            let cfg = search::Config::load(&search::Config::default_path()).unwrap_or_else(|e| {
                log::warn!("search config: {e}; using defaults");
                search::Config::default()
            });
            let sw = p.waker();
            app.search = Some(search::SearchService::start(cfg, move || sw.send(AppMsg::Redraw)));
        }
        let waker = p.waker();
        let mw = p.waker();
        crate::motion::init(move || mw.send(AppMsg::Redraw));
        crate::thumbs::init(move |t| waker.send(AppMsg::Thumb(t)));
        let aw = p.waker();
        crate::appdb::start(move || aw.send(AppMsg::AppsReady));
        app.settings = settings;
        // Software Update: repair an interrupted install, note the first run, and (once, after a
        // delay, only if due) check. Not in portal mode (no windows of its own) and not in
        // scripted runs unless a test build asks for it.
        if app.chooser.is_none() && (app.script.is_none() || crate::updates::STARTUP_CHECK_IN_SCRIPTS) {
            app.update.startup();
            p.set_timer(crate::updates::TIMER, crate::updates::startup_delay());
        }
        crate::quick::configure(&app.settings);
        app.inbox = inbox;
        app.sounds = sound::Sounds::new(app.settings.sound_prefs());
        app.purge_old_trash(p);
        if let Some(start) = start {
            // Started without paths: reopen the last session (Settings ▸ General ▸ "Reopen
            // windows when launching"). The file is read on a worker; its windows open as soon
            // as it arrives (a few ms), and a default window opens if it takes longer than
            // `RESTORE_DEADLINE`, so the first frame never waits on the disk.
            if start.is_empty() && app.chooser.is_none() && app.settings.general.reopen_windows && crate::session::Session::read_async(p.waker()) {
                app.session.restoring = true;
                app.session.read_started = Some(std::time::Instant::now());
                p.set_timer(crate::session::RESTORE_TIMER, crate::session::RESTORE_DEADLINE);
            } else if start.is_empty() {
                let t = app.new_window_target();
                app.open_window(p, t);
            }
            for s in start {
                app.open_location(p, s);
            }
        }
        Ok(app)
    }

    pub fn open_window(&mut self, p: &mut Platform, start: PathBuf) {
        self.open_window_sized(p, start, (1029, 592), None);
    }

    fn open_window_sized(&mut self, p: &mut Platform, start: PathBuf, (width, height): (u32, u32), position: Option<(i32, i32)>) -> WindowId {
        let opts = WindowOptions {
            title: crate::model::display_name(&start),
            app_id: APP_ID.into(),
            width,
            height,
            min_size: (520, 300),
            parent: None,
            modal: false,
            position,
        };
        let id = p.create_window(&opts);
        let rt = WindowRuntime::new(id);
        let mut w = BrowserWindow::new(id, p.waker(), start);
        w.normal_size = crate::session::NormalSize::new((width, height));
        w.apply_settings(&self.settings);
        crate::servers::update(p.waker(), id, crate::servers::Edit::Load);
        if !self.volume_list.is_empty() {
            w.volumes_changed(&self.volume_list);
        }
        self.windows.insert(id, (rt, w));
        self.last_window = Some(id);
        self.session_touch(p);
        id
    }

    /// The saved session arrived (or there is none): open its windows.
    fn restore_session(&mut self, p: &mut Platform, session: Option<Box<crate::session::Session>>) {
        if !self.session.restoring {
            return;
        }
        self.session.restoring = false;
        p.cancel_timer(crate::session::RESTORE_TIMER);
        let windows = session.map(|s| s.windows).unwrap_or_default();
        if windows.is_empty() {
            if self.windows.is_empty() {
                let t = self.new_window_target();
                self.open_window(p, t);
            }
            return;
        }
        let placeholder = self.session.placeholder.take().filter(|(id, used)| !used && self.windows.contains_key(id)).map(|(id, _)| id);
        for win in windows {
            let size = win.size();
            let (maximized, fullscreen) = (win.maximized, win.fullscreen);
            let id = self.open_window_sized(p, win.start(), size, win.position());
            if maximized {
                p.set_maximized(id, true);
            }
            if fullscreen {
                p.set_fullscreen(id, true);
            }
            if let Some((_, w)) = self.windows.get_mut(&id) {
                win.apply(w);
            }
            p.request_redraw(id);
        }
        // The stand-in window nobody used yet gives way to the restored ones.
        if let Some(id) = placeholder {
            self.close_window(p, id);
        }
        log::info!("session restored: {} window(s), read in {:?}", self.windows.len(), self.session.read_started.map(|t| t.elapsed()));
    }

    /// The session changed: write it within `SAVE_AFTER` (one timer, armed only while dirty).
    fn session_touch(&mut self, p: &mut Platform) {
        if self.chooser.is_some() || self.session.dirty {
            return;
        }
        self.session.dirty = true;
        p.set_timer(crate::session::SAVE_TIMER, crate::session::SAVE_AFTER);
    }

    /// Snapshot every browser window (in the order they were opened).
    fn capture_session(&self, p: &Platform) -> crate::session::Session {
        let mut ids: Vec<&WindowId> = self.windows.iter().filter(|(_, (_, w))| w.panel.is_none()).map(|(id, _)| id).collect();
        ids.sort_unstable();
        let windows = ids
            .into_iter()
            .filter_map(|id| self.windows.get(id))
            .map(|(rt, w)| {
                let size = w.normal_size.size();
                let mut win = crate::session::Window::capture(w, size, rt.state.maximized, rt.state.fullscreen);
                // A maximized / full-screen window's origin is the monitor's, not a place to return to.
                if !rt.state.maximized && !rt.state.fullscreen {
                    win.set_position(p.window_position(w.id));
                }
                win
            })
            .collect();
        crate::session::Session::new(windows)
    }

    /// Write the session now if it changed (quit, last window closed, save timer).
    fn save_session(&mut self, p: &mut Platform) {
        p.cancel_timer(crate::session::SAVE_TIMER);
        self.session.dirty = false;
        if self.chooser.is_some() || self.session.restoring {
            return;
        }
        let s = self.capture_session(p);
        if s.windows.is_empty() || self.session.last.as_ref() == Some(&s) {
            return;
        }
        s.save();
        self.session.last = Some(s);
    }

    /// Show an Open/Save panel for another application's request.
    fn open_panel(&mut self, p: &mut Platform, req: portal::ChooserRequest, reply: portal::ChooserReply) {
        let (panel, start) = crate::panel::Panel::from_request(req, reply);
        let start = start.filter(|d| d.is_dir()).unwrap_or_else(|| crate::model::home_dir().unwrap_or_else(|| PathBuf::from("/")));
        let opts = WindowOptions { title: panel.title.clone(), app_id: APP_ID.into(), width: 820, height: if panel.is_save() { 500 } else { 460 }, min_size: (560, 340), parent: None, modal: true, position: None };
        let id = p.create_window(&opts);
        let mut w = BrowserWindow::new(id, p.waker(), start);
        w.apply_settings(&self.settings);
        w.panel = Some(panel);
        w.sidebar.hide_traffic_space = true;
        w.sidebar.refresh_volumes_keep();
        self.windows.insert(id, (WindowRuntime::new(id), w));
        p.activate(id);
    }

    fn handle_chooser(&mut self, p: &mut Platform) {
        let mut events = Vec::new();
        if let Some(rx) = &self.chooser {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                portal::ChooserEvent::Open(req, reply) => self.open_panel(p, *req, reply),
                portal::ChooserEvent::Cancel(rid) => {
                    let ids: Vec<WindowId> = self.windows.iter().filter(|(_, (_, w))| w.panel.as_ref().and_then(|pn| pn.reply.as_ref()).is_some_and(|r| r.id() == &rid)).map(|(id, _)| *id).collect();
                    for id in ids {
                        self.close_window(p, id);
                    }
                }
            }
        }
    }

    /// Folder new windows start in (General settings).
    fn new_window_target(&self) -> PathBuf {
        let home = crate::model::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        match self.settings.general.new_window_target.as_str() {
            "home" | "recents" => home,
            "desktop" => crate::sidebar::xdg_user_dir("DESKTOP").unwrap_or(home),
            "documents" => crate::sidebar::xdg_user_dir("DOCUMENTS").unwrap_or(home),
            p if p.starts_with('/') && std::path::Path::new(p).is_dir() => PathBuf::from(p),
            _ => home,
        }
    }

    /// Open a folder in a new window, or reveal a file in its folder.
    pub fn open_location(&mut self, p: &mut Platform, path: PathBuf) {
        if crate::browser::place_path(&crate::sidebar::Place::Trash).as_deref() == Some(path.as_path()) {
            self.open_trash(p);
        } else if path.is_dir() {
            self.open_window(p, path);
        } else if let Some(parent) = path.parent() {
            self.open_window(p, parent.to_path_buf());
            if let (Some(name), Some(id)) = (path.file_name(), self.last_window)
                && let Some((_, w)) = self.windows.get_mut(&id)
            {
                w.pane.sel.set_single(std::sync::Arc::from(name.to_string_lossy().as_ref()));
            }
        }
    }

    /// A new window showing the Trash (with its Put Back / Empty controls).
    fn open_trash(&mut self, p: &mut Platform) {
        let t = self.new_window_target();
        self.open_window(p, t);
        if let Some(id) = self.last_window
            && let Some((_, w)) = self.windows.get_mut(&id)
        {
            w.go(crate::sidebar::Place::Trash);
        }
    }

    fn handle_launches(&mut self, p: &mut Platform) {
        let fm: Vec<crate::FmRequest> = self.inbox.fm.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for r in fm {
            match r {
                crate::FmRequest::Folders(paths) => {
                    for path in paths {
                        self.open_location(p, path);
                    }
                }
                crate::FmRequest::Reveal(paths) => {
                    // One window per folder, with its items selected.
                    let mut by_parent: Vec<(PathBuf, Vec<std::sync::Arc<str>>)> = Vec::new();
                    for path in paths {
                        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { continue };
                        let name: std::sync::Arc<str> = std::sync::Arc::from(name.to_string_lossy().as_ref());
                        match by_parent.iter_mut().find(|(d, _)| d == parent) {
                            Some((_, v)) => v.push(name),
                            None => by_parent.push((parent.to_path_buf(), vec![name])),
                        }
                    }
                    for (dir, names) in by_parent {
                        self.open_window(p, dir);
                        if let Some(id) = self.last_window
                            && let Some((_, w)) = self.windows.get_mut(&id)
                        {
                            for (i, n) in names.into_iter().enumerate() {
                                if i == 0 {
                                    w.pane.sel.set_single(n);
                                } else {
                                    w.pane.sel.toggle(n);
                                }
                            }
                        }
                    }
                }
                crate::FmRequest::Info(paths) => {
                    for path in paths {
                        if let Ok(e) = fsx::Entry::from_path(&path) {
                            self.open_info(p, e);
                        }
                    }
                }
            }
        }
        let reqs: Vec<portal::LaunchRequest> = self.inbox.queue.lock().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
        for r in reqs {
            match r {
                portal::LaunchRequest::Activate => {
                    if self.windows.is_empty() {
                        let t = self.new_window_target();
                        self.open_window(p, t);
                    } else if let Some(id) = self.last_window {
                        p.activate(id);
                    }
                }
                portal::LaunchRequest::Open(uris) => {
                    for u in uris {
                        if is_trash_uri(&u) {
                            self.open_trash(p);
                        } else if let Ok(path) = portal::file_uri_to_path(&u) {
                            self.open_location(p, path);
                        }
                    }
                }
                portal::LaunchRequest::Action { name, .. } => {
                    if name == "new-window" {
                        let t = self.new_window_target();
                        self.open_window(p, t);
                    }
                }
            }
        }
    }

    /// Destroy a menu popup and all its submenus.
    fn destroy_menu(&mut self, p: &mut Platform, id: WindowId) {
        if let Some(mut m) = self.menus.remove(&id) {
            if let Some(c) = m.child.take() {
                self.destroy_menu(p, c);
            }
            if let Some(parent) = m.parent
                && let Some(pm) = self.menus.get_mut(&parent)
            {
                pm.child = None;
                pm.st.open_sub = None;
                p.request_redraw(parent);
            }
            m.rt.destroy(p);
        }
    }

    fn menu_root(&self, mut id: WindowId) -> WindowId {
        while let Some(parent) = self.menus.get(&id).and_then(|m| m.parent) {
            id = parent;
        }
        id
    }

    /// Give each ordinary window a menu bar above it, or take them away, as the setting says.
    fn sync_menubars(&mut self, p: &mut Platform) {
        let want = self.settings.general.menu_bar_enabled();
        let eligible: Vec<WindowId> = if want {
            self.windows.iter().filter(|(id, (rt, w))| w.panel.is_none() && rt.configured && !rt.state.fullscreen && self.frames.get(*id).is_some_and(|n| *n >= 3)).map(|(id, _)| *id).collect()
        } else {
            Vec::new()
        };
        let stale: Vec<WindowId> = self.menubars.iter().filter(|(_, b)| !eligible.contains(&b.owner)).map(|(id, _)| *id).collect();
        for id in stale {
            if let Some(mut b) = self.menubars.remove(&id) {
                b.rt.destroy(p);
            }
        }
        self.bar_failed.retain(|o| eligible.contains(o));
        for owner in eligible {
            if self.bar_failed.contains(&owner) || self.menubars.values().any(|b| b.owner == owner) {
                continue;
            }
            let view = self.windows.get(&owner).map(|(_, w)| w.pane.view).unwrap_or_default();
            match crate::menubar::create(p, &mut self.gfx, owner, view) {
                Some(b) => {
                    log::info!("menu bar surface {:?} above window {:?}", b.rt.id, owner);
                    self.menubars.insert(b.rt.id, b);
                }
                None => {
                    log::warn!("menu bar surface for window {owner:?} could not be created");
                    self.bar_failed.insert(owner);
                }
            }
        }
    }

    fn menubar_event(&mut self, p: &mut Platform, win: WindowId, ev: Event) {
        match ev {
            Event::Draw { win } => {
                let Some(owner) = self.menubars.get(&win).map(|b| b.owner) else { return };
                let view = self.windows.get(&owner).map(|(_, w)| w.pane.view).unwrap_or_default();
                let theme = self.theme.clone();
                let clicked = match self.menubars.get_mut(&win) {
                    Some(b) => b.frame(p, &mut self.gfx, &theme, view),
                    None => None,
                };
                if let Some((i, anchor)) = clicked {
                    self.open_bar_menu(p, win, owner, i, anchor, view);
                }
            }
            Event::PopupDone { win } => {
                if let Some(mut b) = self.menubars.remove(&win) {
                    self.bar_failed.insert(b.owner);
                    b.rt.destroy(p);
                }
            }
            ev => {
                if let Some(b) = self.menubars.get_mut(&win)
                    && let Err(e) = b.rt.handle(p, &mut self.gfx, &ev)
                {
                    log::error!("menu bar surface: {e}");
                }
            }
        }
    }

    fn open_bar_menu(&mut self, p: &mut Platform, bar: WindowId, owner: WindowId, index: usize, anchor: gfx::Rect, view: crate::model::ViewMode) {
        // The press that started this click already closed the menu this title had open.
        if std::mem::take(&mut self.bar_press) {
            return;
        }
        let Some((_, mut items)) = crate::menubar::menus(view).into_iter().nth(index) else { return };
        crate::keymap::annotate_menu(&mut items);
        self.close_all_menus(p);
        if let Some(m) = menuhost::open(p, &mut self.gfx, owner, bar, None, items, anchor, platform::Gravity::Below, 0.0) {
            self.menus.insert(m.rt.id, m);
        }
    }

    fn close_all_menus(&mut self, p: &mut Platform) {
        let roots: Vec<WindowId> = self.menus.iter().filter(|(_, m)| m.parent.is_none()).map(|(id, _)| *id).collect();
        for r in roots {
            self.destroy_menu(p, r);
        }
    }

    fn handle_host_event(&mut self, p: &mut Platform, ev: HostEvent) {
        match ev {
            HostEvent::None => {}
            HostEvent::Chosen { owner, cmd } => {
                self.pending_cmd.push((owner, cmd));
                // Children close at once; the root plays the blink + fade.
                let ids: Vec<WindowId> = self.menus.keys().copied().collect();
                for id in ids {
                    if let Some(m) = self.menus.get_mut(&id)
                        && m.parent.is_none()
                        && m.st.flash.is_none()
                    {
                        m.st.closing = Some(self.gfx.now());
                        p.request_redraw(id);
                    }
                }
            }
            HostEvent::OpenSubmenu { parent, items, anchor } => {
                let Some(pm) = self.menus.get(&parent) else { return };
                let owner = pm.owner;
                if let Some(c) = pm.child {
                    self.destroy_menu(p, c);
                }
                if let Some(m) = menuhost::open(p, &mut self.gfx, owner, parent, Some(parent), items, anchor, platform::Gravity::Right, 0.0) {
                    let cid = m.rt.id;
                    self.menus.insert(cid, m);
                    if let Some(pm) = self.menus.get_mut(&parent) {
                        pm.child = Some(cid);
                    }
                }
            }
            HostEvent::CloseChild(c) => self.destroy_menu(p, c),
            HostEvent::Dismiss(id) => {
                let is_root = self.menus.get(&id).is_some_and(|m| m.parent.is_none());
                if is_root {
                    if let Some(m) = self.menus.get_mut(&id) {
                        m.st.closing = Some(self.gfx.now());
                        p.request_redraw(id);
                    }
                } else {
                    self.destroy_menu(p, id);
                }
            }
            HostEvent::Finished(id) => {
                let root = self.menu_root(id);
                self.destroy_menu(p, root);
                for (owner, cmd) in std::mem::take(&mut self.pending_cmd) {
                    self.run_cmd(p, owner, cmd);
                }
            }
        }
    }

    fn run_cmd(&mut self, p: &mut Platform, owner: WindowId, cmd: Cmd) {
        if cmd == Cmd::Quit {
            if self.jobs.jobs.is_empty() {
                self.save_session(p);
                self.exit = true;
                p.quit();
            } else if let Some((_, w)) = self.windows.get_mut(&owner) {
                w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "File operations are in progress.", "Wait for them to finish or cancel them before quitting."));
                p.request_redraw(owner);
            }
            return;
        }
        if cmd == Cmd::ShowViewOptions {
            self.toggle_view_options(p);
            return;
        }
        if matches!(cmd, Cmd::UsageReveal | Cmd::UsageTrash) {
            self.usage_cmd(p, owner, cmd);
            return;
        }
        if cmd == Cmd::ShowSettings {
            self.show_settings(p);
            return;
        }
        if cmd == Cmd::CheckForUpdates {
            self.update.manual_check(&self.settings);
            self.show_update_window(p);
            return;
        }
        if let Cmd::InfoOwner(_) | Cmd::InfoGroup(_) = cmd {
            if let Some((_, gi)) = self.infos.get_mut(&owner) {
                match cmd {
                    Cmd::InfoOwner(u) => gi.choose_account(Some(u), None),
                    Cmd::InfoGroup(g) => gi.choose_account(None, Some(g)),
                    _ => {}
                }
                self.start_info_requests(p, owner);
                p.request_redraw(owner);
            }
            return;
        }
        if cmd == Cmd::MergeAllWindows {
            // Every other browser window becomes tabs of this one (open/save panels stay).
            let others: Vec<WindowId> = self.windows.iter().filter(|(id, (_, w))| **id != owner && w.panel.is_none()).map(|(id, _)| *id).collect();
            if self.windows.get(&owner).is_none_or(|(_, w)| w.panel.is_some()) {
                return;
            }
            let mut tabs = Vec::new();
            for id in &others {
                if let Some((_, w)) = self.windows.get(id) {
                    tabs.extend(w.tab_places());
                }
            }
            for id in others {
                self.close_window(p, id);
            }
            if let Some((_, w)) = self.windows.get_mut(&owner) {
                w.adopt_tabs(tabs);
                p.request_redraw(owner);
            }
            return;
        }
        if let Cmd::SetPref(key, value) = &cmd {
            if crate::settings_ui::apply_pref(&mut self.settings, key, value) {
                self.settings.save();
                self.settings_changed(p);
                if let Some((rt, _)) = &self.settings_win {
                    p.request_redraw(rt.id);
                }
            }
            return;
        }
        let Some((_, w)) = self.windows.get_mut(&owner) else { return };
        let actions = w.exec(cmd);
        p.request_redraw(owner);
        if let Some(rt) = &self.viewopts {
            p.request_redraw(rt.id);
        }
        self.run_actions(p, owner, actions);
    }

    /// The open utility window (for scripted input): Settings, else View Options.
    fn utility_window(&self) -> Option<WindowId> {
        self.update_win.as_ref().map(|(rt, _)| rt.id).or_else(|| self.settings_win.as_ref().map(|(rt, _)| rt.id)).or_else(|| self.viewopts.as_ref().map(|rt| rt.id)).or_else(|| self.usage.keys().next().copied()).or_else(|| self.infos.keys().next().copied())
    }

    /// ⌘,: show the Settings window (one at a time).
    /// Make this the default file manager (`make`) or restore the previous one, on a worker
    /// thread (it writes the user's mimeapps.list). `win`: the browser window that asked.
    fn change_default_fm(&mut self, p: &mut Platform, win: Option<WindowId>, make: bool) {
        let waker = p.waker();
        std::thread::Builder::new()
            .name("default-fm".into())
            .spawn(move || {
                let result = if make { crate::defaultfm::make_default() } else { crate::defaultfm::restore() };
                waker.send(AppMsg::DefaultFmDone { win, make, result });
            })
            .ok();
    }

    fn default_fm_done(&mut self, p: &mut Platform, win: Option<WindowId>, make: bool, result: Result<(), String>) {
        let alert = match &result {
            Ok(()) => {
                self.settings.integration.default_file_manager = make;
                self.settings.save();
                // Scripted test runs never claim the name on the user's session bus.
                if self.script.is_none() {
                    crate::set_file_manager_service(&self.inbox, make);
                }
                if make {
                    crate::alert::Alert::new((), "Finder is now your default file manager.", "To switch back, use Settings ▸ General.")
                } else {
                    crate::alert::Alert::new((), "The previous file manager is the default again.", "You can make Finder the default again in Settings ▸ General.")
                }
            }
            Err(e) => {
                self.sounds.play(sound::Sound::Error);
                crate::alert::Alert::new((), if make { "Finder couldn’t be made the default file manager." } else { "The default file manager couldn’t be restored." }, e.clone()).caution()
            }
        };
        let waker = p.waker();
        crate::defaultfm::refresh(move |s| waker.send(AppMsg::DefaultStatus(s)));
        // The result shows where the question was asked.
        match (win, self.settings_win.as_mut()) {
            (None, Some((rt, sw))) => {
                let a = alert;
                let mut b = crate::alert::Alert::new(crate::settings_ui::DefaultAsk::Info, a.title.clone(), a.message.clone());
                if result.is_err() {
                    b = b.caution();
                }
                sw.alert = Some(b);
                p.request_redraw(rt.id);
            }
            _ => {
                let mut b = crate::alert::Alert::new(crate::browser::AlertKind::Info, alert.title.clone(), alert.message.clone());
                if result.is_err() {
                    b = b.caution();
                }
                self.jobs.prompts.push_back((win, b));
                self.show_prompts(p);
            }
        }
    }

    /// Status known: redraw Settings, keep the FileManager1 flag true to what mimeapps.list says,
    /// and make the startup offer once.
    fn default_status(&mut self, p: &mut Platform, st: crate::defaultfm::Status) {
        if let Some((rt, _)) = &self.settings_win {
            p.request_redraw(rt.id);
        }
        if st.installed && self.settings.integration.default_file_manager != st.is_default {
            // Changed outside the app (another file manager took over, or the user edited it).
            self.settings.integration.default_file_manager = st.is_default;
            self.settings.save();
            if self.script.is_none() {
                crate::set_file_manager_service(&self.inbox, st.is_default);
            }
        }
        // Scripted runs show the offer only when a test asks for it.
        let scripted_ok = self.script.is_none() || std::env::var_os("MACSUITE_SCRIPT_OFFER").is_some();
        let offer = st.installed && !st.is_default && self.settings.integration.ask_default_file_manager && !self.offered_default && scripted_ok && !self.windows.is_empty();
        if offer {
            self.offered_default = true;
            let (title, msg) = crate::settings_ui::make_default_text(st.current.as_deref());
            let a = crate::alert::Alert::new(crate::browser::AlertKind::OfferDefault, title, msg).buttons(&["Not Now", "Make Default"], Some(1), Some(0)).checkbox("Don’t ask again");
            self.jobs.prompts.push_back((self.last_window, a));
            self.show_prompts(p);
        }
    }

    fn show_settings(&mut self, p: &mut Platform) {
        crate::settings_ui::probe_capabilities(p.waker());
        if let Some((rt, _)) = &self.settings_win {
            p.activate(rt.id);
            return;
        }
        let sw = crate::settings_ui::SettingsWin::new();
        let h = crate::settings_ui::height(sw.tab);
        let waker = p.waker();
        crate::defaultfm::refresh(move |s| waker.send(AppMsg::DefaultStatus(s)));
        let opts = WindowOptions { title: "Settings".into(), app_id: APP_ID.into(), width: crate::settings_ui::WIDTH, height: h, min_size: (crate::settings_ui::WIDTH, h), parent: None, modal: false, position: None };
        let id = p.create_window(&opts);
        self.settings_win = Some((WindowRuntime::new(id), sw));
    }

    fn settings_event(&mut self, p: &mut Platform, ev: Event) {
        let Some((rt, sw)) = self.settings_win.as_mut() else { return };
        match ev {
            Event::CloseRequested { .. } => {
                if let Some((mut rt, _)) = self.settings_win.take() {
                    rt.destroy(p);
                }
            }
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let mut out = crate::settings_ui::SettingsOut::default();
                let settings = &mut self.settings;
                let upd = crate::settings_ui::UpdateView {
                    last_checked: self.update.last_checked,
                    busy: self.update.busy || matches!(self.update.model, crate::updates::Model::Working { .. }),
                    revert: self.update.revert.as_deref(),
                    self_updating: self.update.channel.as_ref().is_some_and(|c| c.can_self_update()),
                };
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| out = sw.ui(ui, focused, settings, &upd));
                let rest = rt.apply_requests(p, reqs);
                let sid = rt.id;
                if rest.iter().any(|r| matches!(r, ui::Request::Close)) {
                    if let Some((mut rt, _)) = self.settings_win.take() {
                        rt.destroy(p);
                    }
                    return;
                }
                if let Some(h) = out.resize {
                    p.request_size(sid, crate::settings_ui::WIDTH, h);
                    // Settings ▸ Actions lists what discovery finds (lazy, cached by mtime).
                    if sw.tab == crate::settings_ui::TAB_ACTIONS {
                        crate::quick::refresh(&p.waker());
                    }
                }
                if out.changed {
                    self.settings.save();
                    self.settings_changed(p);
                    p.request_redraw(sid);
                }
                if let Some(make) = out.default_fm {
                    self.change_default_fm(p, None, make);
                }
                if let Some((items, anchor)) = out.menu {
                    self.close_all_menus(p);
                    if let Some(m) = menuhost::open(p, &mut self.gfx, sid, sid, None, items, anchor, platform::Gravity::Below, anchor.w) {
                        self.menus.insert(m.rt.id, m);
                    }
                }
                if out.check_now {
                    self.update.manual_check(&self.settings);
                    self.show_update_window(p);
                }
                if out.revert {
                    self.update.revert();
                    self.show_update_window(p);
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("settings surface: {e}");
                }
            }
        }
    }

    // ---- Software Update ----------------------------------------------------------------

    /// Show (or raise) the Software Update window for what the controller holds.
    fn show_update_window(&mut self, p: &mut Platform) {
        if let Some((rt, _)) = &self.update_win {
            p.request_redraw(rt.id);
            p.activate(rt.id);
            self.sync_update_size(p);
            return;
        }
        let h = crate::update_ui::height(&self.update.model);
        let opts = WindowOptions { title: "Software Update".into(), app_id: APP_ID.into(), width: crate::update_ui::WIDTH, height: h, min_size: (crate::update_ui::WIDTH, 150), parent: None, modal: false, position: None };
        let id = p.create_window(&opts);
        self.update_win = Some((WindowRuntime::new(id), crate::update_ui::UpdateWin::new()));
    }

    fn sync_update_size(&mut self, p: &mut Platform) {
        if let Some((rt, _)) = &self.update_win {
            let h = crate::update_ui::height(&self.update.model);
            if p.window_size(rt.id).is_some_and(|(_, ch, _)| ch != h) {
                p.request_size(rt.id, crate::update_ui::WIDTH, h);
            }
        }
    }

    fn close_update_window(&mut self, p: &mut Platform) {
        if let Some((mut rt, _)) = self.update_win.take() {
            rt.destroy(p);
        }
        self.update.dismiss();
    }

    /// A worker finished something (check, progress, install, revert).
    fn update_msg(&mut self, p: &mut Platform, msg: crate::updates::Msg) {
        let handled = self.update.handle(msg);
        if let Some((title, text)) = handled.notice {
            let a = crate::alert::Alert::new(crate::browser::AlertKind::Info, title, text);
            self.jobs.prompts.push_back((self.last_window, a));
            self.show_prompts(p);
        }
        if handled.show {
            self.show_update_window(p);
        }
        self.sync_update_size(p);
        if let Some((rt, _)) = &self.update_win {
            p.request_redraw(rt.id);
        }
        if let Some((rt, _)) = &self.settings_win {
            p.request_redraw(rt.id);
        }
    }

    fn update_action(&mut self, p: &mut Platform, a: crate::update_ui::UpdateAction) {
        use crate::update_ui::UpdateAction as A;
        match a {
            A::Install => self.update.install(),
            A::RemindLater => {
                self.update.remind_later();
                self.close_update_window(p);
            }
            A::Skip => {
                self.update.skip_version();
                self.close_update_window(p);
            }
            A::Cancel => {
                if matches!(self.update.model, crate::updates::Model::Working { .. }) {
                    self.update.cancel();
                } else {
                    self.close_update_window(p);
                }
            }
            A::Retry => self.update.retry(&self.settings),
            A::Close => self.close_update_window(p),
            A::CheckAgain => self.update.manual_check(&self.settings),
            A::CopyCommand(c) => p.set_clipboard(vec![("text/plain;charset=utf-8".into(), c.clone().into_bytes()), ("UTF8_STRING".into(), c.into_bytes())]),
            A::OpenPage(u) => crate::launch::open_url(&u),
            A::Restart => self.restart_finder(p),
        }
        if let Some((rt, _)) = &self.update_win {
            p.request_redraw(rt.id);
        }
        self.sync_update_size(p);
    }

    /// Restart Finder after an update or revert: save the session, start the installed program
    /// (it waits for this process to exit, then restores the session) and quit.
    fn restart_finder(&mut self, p: &mut Platform) {
        let exe = match &self.update.model {
            crate::updates::Model::Installed { restart, .. } | crate::updates::Model::Reverted { restart } => restart.clone(),
            _ => return,
        };
        let problem = if !self.jobs.jobs.is_empty() {
            Some(("File operations are in progress.".to_string(), "Wait for them to finish or cancel them before restarting Finder.".to_string()))
        } else {
            self.save_session(p);
            crate::prefs::drain();
            match crate::updates::spawn_restart(&exe) {
                Ok(()) => {
                    self.exit = true;
                    p.quit();
                    None
                }
                Err(e) => Some(("Finder couldn’t restart.".to_string(), format!("Open Finder again yourself. {e}"))),
            }
        };
        if let Some((title, text)) = problem {
            let a = crate::alert::Alert::new(crate::browser::AlertKind::Info, title, text).caution();
            self.jobs.prompts.push_back((self.last_window, a));
            self.show_prompts(p);
        }
    }

    fn update_event(&mut self, p: &mut Platform, ev: Event) {
        let Some((rt, uw)) = self.update_win.as_mut() else { return };
        match ev {
            Event::CloseRequested { .. } => self.close_update_window(p),
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let mut out = crate::update_ui::UpdateOut::default();
                let (model, last) = (&self.update.model, self.update.last_checked);
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| out = uw.ui(ui, focused, model, last));
                let rest = rt.apply_requests(p, reqs);
                if rest.iter().any(|r| matches!(r, ui::Request::Close)) {
                    self.close_update_window(p);
                    return;
                }
                for a in out.actions {
                    self.update_action(p, a);
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("software update surface: {e}");
                }
            }
        }
    }

    /// ⌘J: show View Options, or close it when it is already open.
    fn toggle_view_options(&mut self, p: &mut Platform) {
        if let Some(mut rt) = self.viewopts.take() {
            rt.destroy(p);
            return;
        }
        let opts = WindowOptions { title: "View Options".into(), app_id: APP_ID.into(), width: crate::viewopts::WIDTH, height: crate::viewopts::HEIGHT, min_size: (crate::viewopts::WIDTH, 300), parent: None, modal: false, position: None };
        let id = p.create_window(&opts);
        self.viewopts = Some(WindowRuntime::new(id));
    }

    fn viewopts_event(&mut self, p: &mut Platform, ev: Event) {
        let Some(rt) = self.viewopts.as_mut() else { return };
        match ev {
            Event::CloseRequested { .. } => {
                if let Some(mut rt) = self.viewopts.take() {
                    rt.destroy(p);
                }
            }
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let target_id = self.last_window.filter(|w| self.windows.contains_key(w)).or_else(|| self.windows.keys().next().copied());
                let target = target_id.and_then(|id| self.windows.get_mut(&id)).map(|(_, w)| w);
                let mut out = crate::viewopts::ViewOptsOut::default();
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| out = crate::viewopts::ui(ui, focused, target));
                let rest = rt.apply_requests(p, reqs);
                let vo_id = rt.id;
                if rest.iter().any(|r| matches!(r, ui::Request::Close)) {
                    if let Some(mut rt) = self.viewopts.take() {
                        rt.destroy(p);
                    }
                    return;
                }
                if let Some(tid) = target_id {
                    if out.changed {
                        p.request_redraw(tid);
                    }
                    if out.use_as_defaults
                        && let Some((_, w)) = self.windows.get(&tid)
                    {
                        let v = &mut self.settings.view;
                        v.default_view = w.pane.view;
                        v.sort = w.pane.sort;
                        v.ascending = Some(w.pane.ascending);
                        v.group = w.pane.group;
                        v.show_git = w.pane.show_git;
                        v.calculate_all_sizes = w.pane.calc_sizes;
                        v.list_columns = w.pane.list.column_settings();
                        v.show_icon_preview = w.pane.icon.show_preview;
                        v.icon_size = w.pane.icon.icon_size;
                        v.text_size = w.pane.icon.label_font.size;
                        for (_, browser) in self.windows.values_mut() {
                            browser.defaults = v.clone();
                        }
                        self.settings.save();
                    }
                    if let Some((items, anchor)) = out.menu {
                        self.close_all_menus(p);
                        // Commands from the pop-up go to the browser window it configures.
                        if let Some(m) = menuhost::open(p, &mut self.gfx, tid, vo_id, None, items, anchor, platform::Gravity::Below, anchor.w) {
                            self.menus.insert(m.rt.id, m);
                        }
                    }
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("view options surface: {e}");
                }
            }
        }
    }

    fn run_actions(&mut self, p: &mut Platform, owner: WindowId, actions: Vec<AppAction>) {
        for a in actions {
            match a {
                AppAction::NewWindow(path) => self.open_window(p, path),
                AppAction::Job(spec) => {
                    self.jobs.submit(Some(owner), spec);
                    p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(550));
                }
                AppAction::Paste { dest, mv } => {
                    let mimes = p.clipboard_mimes();
                    let mime = ["x-special/gnome-copied-files", "text/uri-list"].into_iter().find(|m| mimes.iter().any(|x| x == m));
                    if let Some(mime) = mime {
                        self.paste_seq += 1;
                        let req = PASTE_REQ_BASE + self.paste_seq;
                        self.jobs.pastes.insert(req, (owner, dest, mv));
                        p.request_clipboard(mime, req);
                    }
                }
                AppAction::Connect(request) => {
                    if let Some(monitor) = &self.volumes {
                        let sink = p.waker();
                        let crate::servers::Request { uri, id, credentials, remember } = request;
                        monitor.connect_server(uri.clone(), credentials, remember, move |result| {
                            if matches!(result, Ok(desktop::volumes::gio::ConnectOutcome::Connected { .. })) {
                                crate::servers::update(sink.clone(), owner, crate::servers::Edit::Recent(uri));
                            }
                            sink.send(AppMsg::Connected { win: owner, id, result: Box::new(result) });
                        });
                    } else {
                        // No volume monitor (no GVfs/D-Bus): fail the sheet instead of leaving it on "Connecting…".
                        let err = desktop::Error::new(desktop::ErrorKind::Other, "Connecting to servers isn’t available because the volume service isn’t running.");
                        p.waker().send(AppMsg::Connected { win: owner, id: request.id, result: Box::new(Err(err)) });
                    }
                }
                AppAction::Mount(id) => {
                    if let Some(m) = &self.volumes {
                        let w = p.waker();
                        m.mount(&id, move |r| w.send(AppMsg::VolumeOp { win: owner, op: VolumeOp::Mount, result: r.map(Some).map_err(Box::new) }));
                    }
                }
                AppAction::Eject { id, path } => {
                    let w = p.waker();
                    let done = move |r: desktop::Result<()>| w.send(AppMsg::VolumeOp { win: owner, op: VolumeOp::Eject, result: r.map(|()| None).map_err(Box::new) });
                    match (&self.volumes, id) {
                        (Some(m), Some(id)) => m.eject(&id, done),
                        _ => {
                            // No monitor entry: unmount by mount point.
                            std::thread::spawn(move || {
                                let ok = std::process::Command::new("umount").arg(&path).status().is_ok_and(|s| s.success());
                                done(if ok { Ok(()) } else { Err(desktop::Error::new(desktop::ErrorKind::Other, format!("The disk “{}” wasn’t ejected.", crate::model::display_name(&path)))) });
                            });
                        }
                    }
                }
                AppAction::Search(req) => self.run_search(p, owner, req),
                AppAction::LoadPlace { place, generation } => self.load_place(p, owner, place, generation),
                AppAction::PaletteQuery(text) => self.palette_query(p, owner, text),
                AppAction::SaveSearch(saved) => {
                    let result = self.search.as_ref().map(|s| search::SavedSearches::from_config(s.config()).save(&saved, false));
                    match result {
                        Some(Err(e)) => {
                            if let Some((_, w)) = self.windows.get_mut(&owner) {
                                w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "The search couldn’t be saved.", e.to_string()).caution());
                                p.request_redraw(owner);
                            }
                        }
                        Some(Ok(_)) => {
                            for (id, (_, w)) in self.windows.iter_mut() {
                                w.saved_searches_changed();
                                p.request_redraw(*id);
                            }
                        }
                        None => {}
                    }
                }
                AppAction::OpenAtLine(path, line, col) => {
                    if let Some(s) = &self.search {
                        s.record_open(&path);
                    }
                    if let Err(e) = crate::search_ui::open_at_line(&path, line, col)
                        && let Some((_, w)) = self.windows.get_mut(&owner)
                    {
                        w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "The file couldn’t be opened.", e).caution());
                        p.request_redraw(owner);
                    }
                }
                AppAction::AnswerConflict { key, is_dir, button, all } => self.jobs.answer_conflict(key, is_dir, button, all),
                AppAction::Authenticate { key, request } => {
                    if let Some(request) = request {
                        self.jobs.authenticate(owner, key, request, p.waker());
                        p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(550));
                    } else {
                        self.jobs.stop_for_auth(key);
                    }
                }
                AppAction::AnswerError { key, choice, all } => self.jobs.answer_error(key, choice, all),
                AppAction::StartDrag(paths) => self.start_file_drag(p, owner, paths),
                AppAction::ArchiveDrag { archive, entries } => match crate::archives::DragStage::start(archive, entries) {
                    // The drag starts now; the items are extracted for other apps meanwhile.
                    Ok(stage) => {
                        let paths = stage.staged.clone();
                        // A previous drag's copies stay if another app took them; an
                        // undropped one was already discarded when it ended.
                        self.archive_drag = Some(stage);
                        self.start_file_drag(p, owner, paths);
                    }
                    Err(e) => log::warn!("Cannot drag archive items: {e}"),
                },
                AppAction::QuickLook(items, idx) => self.toggle_quicklook(p, owner, items, idx),
                AppAction::DiskUsage(path) => self.open_usage(p, owner, path),
                AppAction::GetInfo(items) => {
                    // Finder opens one Info window per item (up to 10 at once).
                    for e in items.into_iter().take(10) {
                        self.open_info(p, e);
                    }
                }
                AppAction::Undo | AppAction::Redo => {
                    let r = if matches!(a, AppAction::Undo) { self.jobs.undo.undo() } else { self.jobs.undo.redo() };
                    match r {
                        Some(Ok(req)) => {
                            self.jobs.submit_as(Some(owner), req.spec, req.origin);
                            p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(550));
                        }
                        Some(Err(e)) => {
                            if let Some((_, w)) = self.windows.get_mut(&owner) {
                                w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "The operation can’t be undone.", e.message).caution());
                                p.request_redraw(owner);
                            }
                        }
                        None => {}
                    }
                }
                AppAction::TerminalFollow(follow) => {
                    // The drawer's link toggle changes its own window (the per-window state that
                    // session restore keeps) and becomes the default for new windows.
                    self.settings.general.follow_folder = follow;
                    self.settings.save();
                    // Every window's copy of the pref is updated, so a later Settings change
                    // isn't mistaken for a Follow Folder change in the other windows.
                    for (id, (_, w)) in &mut self.windows {
                        w.general.follow_folder = follow;
                        if *id == owner {
                            w.terminal.follow = follow;
                        }
                    }
                    p.request_redraw(owner);
                    if let Some((rt, _)) = &self.settings_win { p.request_redraw(rt.id); }
                }
                AppAction::TerminalPaste => {
                    let offered = p.clipboard_mimes();
                    if let Some(mime) = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"].into_iter().find(|m| offered.iter().any(|x| x == m))
                        && let Some((_, w)) = self.windows.get_mut(&owner)
                    {
                        self.paste_seq += 1;
                        let req = PASTE_REQ_BASE + self.paste_seq;
                        w.terminal.paste_request = Some(req);
                        p.request_clipboard(mime, req);
                    }
                }
                AppAction::Clipboard(data) => p.set_clipboard(data),
                AppAction::Command(cmd) => self.run_cmd(p, owner, cmd),
                AppAction::CountTrashThenEmpty => crate::trashstate::refresh(Some(owner)),
                AppAction::OfferDefaultAnswer { make, dont_ask } => {
                    if dont_ask {
                        self.settings.integration.ask_default_file_manager = false;
                        self.settings.save();
                    }
                    if make {
                        self.change_default_fm(p, Some(owner), true);
                    }
                }
                AppAction::SidebarOrder(keys) => {
                    self.settings.sidebar.favorites_order = keys;
                    self.settings.save();
                    self.settings_changed(p);
                }
                AppAction::RemoveFromSidebar(place) => {
                    if crate::sidebar::remove_from_prefs(&mut self.settings.sidebar, &place) {
                        self.settings.save();
                        self.settings_changed(p);
                    }
                }
                AppAction::AddFavorite(path) => {
                    if !self.settings.sidebar.favorites.contains(&path) {
                        self.settings.sidebar.favorites.push(path);
                        self.settings.save();
                        self.settings_changed(p);
                    }
                }
            }
        }
    }

    /// Show the menu a browser window asked for.
    fn show_requested_menu(&mut self, p: &mut Platform, owner: WindowId) {
        let Some((_, w)) = self.windows.get_mut(&owner) else { return };
        let Some(mut req) = w.menu_request.take() else { return };
        crate::keymap::annotate_menu(&mut req.items);
        // A context menu with Quick Actions: remember it so it can grow when tests finish.
        let tag = w.quick_menu.as_mut().filter(|q| q.fresh).map(|q| {
            q.fresh = false;
            q.placement = Some((req.anchor, req.gravity, req.min_width));
            q.token
        });
        self.close_all_menus(p);
        if let Some(mut m) = menuhost::open(p, &mut self.gfx, owner, owner, None, req.items, req.anchor, req.gravity, req.min_width) {
            m.tag = tag;
            self.menus.insert(m.rt.id, m);
        }
    }

    fn quick_msg(&mut self, p: &mut Platform, m: crate::quick::Msg) {
        use crate::quick::Msg;
        match m {
            Msg::Refreshed(r) => {
                if crate::quick::refreshed(r, &p.waker()) {
                    self.update_quick_menus(p, None);
                    if let Some((rt, _)) = &self.settings_win {
                        p.request_redraw(rt.id);
                    }
                }
            }
            Msg::Tested { win, hash } => self.update_quick_menus(p, Some((win, hash))),
            Msg::Done { win, outcome } => {
                if let Some(a) = crate::quick::failure_alert(crate::browser::AlertKind::Info, &outcome) {
                    self.sounds.play(sound::Sound::Error);
                    let owner = self.windows.contains_key(&win).then_some(win).or(self.last_window.filter(|w| self.windows.contains_key(w)));
                    self.jobs.prompts.push_back((owner, a));
                    self.show_prompts(p);
                }
            }
        }
    }

    /// Discovery or `test` commands finished: an open Quick Actions menu gets the new rows. An
    /// untouched menu is reopened in place with them; one the user is already pointing into is
    /// only updated when its rows stay the same (the Quick Actions submenu's contents changed);
    /// otherwise the actions appear the next time (results are cached).
    fn update_quick_menus(&mut self, p: &mut Platform, only: Option<(WindowId, u64)>) {
        let roots: Vec<(WindowId, WindowId, u64)> = self.menus.iter().filter(|(_, m)| m.parent.is_none() && m.st.closing.is_none() && m.st.flash.is_none()).filter_map(|(id, m)| Some((*id, m.owner, m.tag?))).collect();
        for (mid, owner, tag) in roots {
            let Some((_, w)) = self.windows.get_mut(&owner) else { continue };
            let Some(q) = w.quick_menu.as_mut().filter(|q| q.token == tag) else { continue };
            if only.is_some_and(|(win, hash)| win != owner || hash != q.ctx.selection_hash()) {
                continue;
            }
            if only.is_none() {
                // New actions may have tests of their own.
                crate::quick::run_tests(&q.ctx, owner, &p.waker());
            }
            if !q.changed() {
                continue;
            }
            let old_shown = q.shown.clone();
            let mut items = q.rebuild(Some(&self.gfx.res));
            crate::keymap::annotate_menu(&mut items);
            let placement = q.placement;
            let Some(m) = self.menus.get_mut(&mid) else { continue };
            let untouched = m.st.hover.is_none() && m.child.is_none();
            let same_rows = m.menu.items.len() == items.len() && m.menu.items.iter().zip(&items).all(|(a, b)| row_title(a) == row_title(b));
            if same_rows {
                let min_width = m.menu.min_width;
                m.menu = ui::menu::Menu::new(items);
                m.menu.min_width = min_width;
                p.request_redraw(mid);
            } else if untouched && let Some((anchor, gravity, min_width)) = placement {
                self.destroy_menu(p, mid);
                if let Some(mut m) = menuhost::open(p, &mut self.gfx, owner, owner, None, items, anchor, gravity, min_width) {
                    m.tag = Some(tag);
                    self.menus.insert(m.rt.id, m);
                }
            } else if let Some((_, w)) = self.windows.get_mut(&owner)
                && let Some(q) = w.quick_menu.as_mut()
            {
                // Shown next time; keep comparing against what is on screen.
                q.shown = old_shown;
            }
        }
    }

    fn open_info(&mut self, p: &mut Platform, e: fsx::Entry) {
        if let Some((id, _)) = self.infos.iter().find(|(_, (_, gi))| gi.entry.path == e.path) {
            p.activate(*id);
            return;
        }
        let (w, h) = crate::getinfo::window_size();
        let opts = WindowOptions { title: format!("{} Info", e.name), app_id: APP_ID.into(), width: w, height: h, min_size: (260, 200), parent: None, modal: false, position: None };
        let id = p.create_window(&opts);
        let mut gi = crate::getinfo::GetInfo::new(e);
        crate::admin::probe(p.waker());
        let waker = p.waker();
        gi.start_size(move |size| waker.send(AppMsg::FolderSize { win: id, size }));
        self.infos.insert(id, (WindowRuntime::new(id), gi));
    }

    fn info_event(&mut self, p: &mut Platform, ev: Event, win: WindowId) {
        let Some((rt, gi)) = self.infos.get_mut(&win) else { return };
        match ev {
            Event::CloseRequested { .. } => {
                if let Some((mut rt, _)) = self.infos.remove(&win) {
                    rt.destroy(p);
                }
            }
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| gi.ui(ui, focused));
                let rest = rt.apply_requests(p, reqs);
                if let Some((path, new)) = gi.rename.take() {
                    let dir = path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                    let old = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let _ = old;
                    // Validated and undoable through the engine; the Info window follows the item
                    // when the job reports the new path.
                    self.jobs.submit(None, fsx::JobSpec::Rename { path, new_name: new.clone() });
                    gi.pending_path = Some(dir.join(&new));
                    p.request_redraw(win);
                }
                if let Some((items, anchor)) = gi.menu.take() {
                    self.close_all_menus(p);
                    if let Some(m) = menuhost::open(p, &mut self.gfx, win, win, None, items, anchor, platform::Gravity::Below, anchor.w) {
                        self.menus.insert(m.rt.id, m);
                    }
                }
                self.start_info_requests(p, win);
                let Some((_, gi)) = self.infos.get_mut(&win) else { return };
                if (gi.close || rest.iter().any(|r| matches!(r, ui::Request::Close)))
                    && let Some((mut rt, _)) = self.infos.remove(&win) {
                        rt.destroy(p);
                    }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("info surface: {e}");
                }
            }
        }
    }

    /// Get Info asked for an authenticated change (padlock open): run it through `elevate`,
    /// which shows the polkit dialog; the result comes back as `AppMsg::InfoElevated`.
    fn start_info_requests(&mut self, p: &mut Platform, win: WindowId) {
        let Some((_, gi)) = self.infos.get_mut(&win) else { return };
        let Some(req) = gi.elevate.take() else { return };
        let waker = p.waker();
        let _ = elevate::run(req, |_| {}, move |result| waker.send(AppMsg::InfoElevated { win, result }));
    }

    /// File ▸ Show Disk Usage: one window per folder; the scan starts at once (idle priority).
    fn open_usage(&mut self, p: &mut Platform, owner: WindowId, path: PathBuf) {
        if let Some((id, _)) = self.usage.iter().find(|(_, (_, du))| du.root == path) {
            p.activate(*id);
            return;
        }
        let (w, h) = crate::usage::window_size();
        let mut du = crate::usage::DiskUsage::new(WindowId::default(), self.windows.contains_key(&owner).then_some(owner), path, p.waker());
        let opts = WindowOptions { title: du.title.clone(), app_id: APP_ID.into(), width: w, height: h, min_size: (640, 420), parent: None, modal: false, position: None };
        let id = p.create_window(&opts);
        du.win = id;
        du.start();
        self.usage.insert(id, (WindowRuntime::new(id), du));
    }

    fn close_usage(&mut self, p: &mut Platform, win: WindowId) {
        if let Some((mut rt, mut du)) = self.usage.remove(&win) {
            // Closing the window stops the walk.
            du.cancel();
            rt.destroy(p);
        }
    }

    /// Disk Usage ▸ Show in Enclosing Folder / Move to Trash.
    fn usage_cmd(&mut self, p: &mut Platform, win: WindowId, cmd: Cmd) {
        let Some((_, du)) = self.usage.get_mut(&win) else { return };
        let Some(path) = du.menu_target.take() else { return };
        let owner = du.owner.filter(|o| self.windows.contains_key(o)).or(self.last_window.filter(|o| self.windows.contains_key(o))).or_else(|| self.windows.keys().next().copied());
        match cmd {
            Cmd::UsageReveal => {
                let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else { return };
                let name: std::sync::Arc<str> = std::sync::Arc::from(name.to_string_lossy().as_ref());
                // A browser window always exists: closing the last one quits.
                let Some(target) = owner else { return };
                if let Some((_, w)) = self.windows.get_mut(&target) {
                    if w.pane.folder.path == parent {
                        w.select_paths(vec![path.clone()], false);
                    } else {
                        w.go_path(parent.to_path_buf(), Some(name));
                    }
                    p.request_redraw(target);
                    p.activate(target);
                }
            }
            Cmd::UsageTrash => {
                let job = self.jobs.submit(owner, fsx::JobSpec::Trash { items: vec![path.clone()] });
                p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(550));
                if let Some((_, du)) = self.usage.get_mut(&win) {
                    du.trashing(job, &path);
                }
            }
            _ => {}
        }
    }

    fn usage_event(&mut self, p: &mut Platform, ev: Event, win: WindowId) {
        let Some((rt, du)) = self.usage.get_mut(&win) else { return };
        match ev {
            Event::CloseRequested { .. } => self.close_usage(p, win),
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let mut cmd = None;
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| cmd = du.ui(ui, focused));
                let rest = rt.apply_requests(p, reqs);
                let close = du.close || rest.iter().any(|r| matches!(r, ui::Request::Close));
                let menus = std::mem::take(&mut du.out);
                if close {
                    self.close_usage(p, win);
                    return;
                }
                for crate::usage::UsageOut::Menu(items, anchor) in menus {
                    self.close_all_menus(p);
                    let mut items = items;
                    crate::keymap::annotate_menu(&mut items);
                    if let Some(m) = menuhost::open(p, &mut self.gfx, win, win, None, items, anchor, platform::Gravity::BottomRight, 0.0) {
                        self.menus.insert(m.rt.id, m);
                    }
                }
                if let Some(cmd) = cmd {
                    self.usage_cmd(p, win, cmd);
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("disk usage surface: {e}");
                }
            }
        }
    }

    fn toggle_quicklook(&mut self, p: &mut Platform, owner: WindowId, items: Vec<fsx::Entry>, idx: usize) {
        if let Some((mut rt, _)) = self.ql.take() {
            rt.destroy(p);
            return;
        }
        let (w, h) = crate::quicklook::initial_size(&items[idx]);
        let opts = WindowOptions { title: items[idx].name.to_string(), app_id: APP_ID.into(), width: w, height: h, min_size: (320, 240), parent: Some(owner), modal: false, position: None };
        let id = p.create_window(&opts);
        let mut ql = crate::quicklook::QuickLook::new(id, owner, items, idx);
        let waker = p.waker();
        ql.start_load(move |l| waker.send(AppMsg::QuickLook(l)));
        self.ql = Some((WindowRuntime::new(id), ql));
    }

    /// Quick Look follows the selection of its owner window.
    fn sync_quicklook(&mut self, p: &mut Platform, owner: WindowId) {
        let Some((_, ql)) = self.ql.as_mut() else { return };
        if ql.owner != owner {
            return;
        }
        let Some((_, w)) = self.windows.get(&owner) else { return };
        // Virtual archive paths are opened from the private preview cache.
        if w.pane.archive.is_some() { return; }
        let names = w.selected_names();
        if names.is_empty() {
            return;
        }
        let same = names.len() == ql.items.len() && names.iter().zip(&ql.items).all(|(a, b)| *a == b.name);
        if same {
            return;
        }
        let cur = w.pane.sel.cursor.clone();
        ql.items = w.selected_owned();
        ql.index = cur.and_then(|c| ql.items.iter().position(|e| e.name == c)).unwrap_or(0);
        let waker = p.waker();
        ql.start_load(move |l| waker.send(AppMsg::QuickLook(l)));
        p.request_redraw(ql.win);
    }

    fn quicklook_event(&mut self, p: &mut Platform, ev: Event) {
        let Some((rt, ql)) = self.ql.as_mut() else { return };
        match ev {
            Event::CloseRequested { .. } => {
                let (mut rt, _) = self.ql.take().expect("checked");
                rt.destroy(p);
            }
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let fs = rt.state.fullscreen;
                let mut step = None;
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| step = ql.ui(ui, focused, fs));
                let rest = rt.apply_requests(p, reqs);
                let close = ql.close || rest.iter().any(|r| matches!(r, ui::Request::Close));
                if let Some(d) = step
                    && ql.items.len() > 1
                {
                    let n = ql.items.len() as i32;
                    ql.index = ((ql.index as i32 + d).rem_euclid(n)) as usize;
                    let waker = p.waker();
                    ql.start_load(move |l| waker.send(AppMsg::QuickLook(l)));
                    // Keep the owner's cursor on the previewed item.
                    let owner = ql.owner;
                    let name = ql.items[ql.index].name.clone();
                    if let Some((_, w)) = self.windows.get_mut(&owner) {
                        w.pane.sel.cursor = Some(name);
                        p.request_redraw(owner);
                    }
                }
                if close {
                    let (mut rt, _) = self.ql.take().expect("checked");
                    rt.destroy(p);
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("quick look surface: {e}");
                }
            }
        }
    }

    /// Execute the next batch of scripted input (test driver).
    fn run_script(&mut self, p: &mut Platform) {
        let Some(script) = self.script.as_mut() else { return };
        let (batch, delay, quit) = script.next_batch();
        for (to, evs) in batch {
            let target = match to {
                crate::script::Target::Menu => self.menus.iter().filter(|(_, m)| m.child.is_none()).map(|(id, _)| *id).next(),
                crate::script::Target::Utility => self.utility_window(),
                crate::script::Target::Window => self.windows.keys().next().copied(),
            };
            let Some(win) = target else { continue };
            for f in evs {
                self.event(p, f(win));
            }
        }
        if quit {
            self.save_session(p);
            self.exit = true;
            p.quit();
        } else if let Some(d) = delay {
            p.set_timer(crate::script::TIMER_ID, d);
        }
    }

    fn palette_query(&mut self, p: &mut Platform, win: WindowId, text: String) {
        let Some((_, w)) = self.windows.get_mut(&win) else { return };
        let mut items = crate::palette::action_items();
        w.add_pane_actions(&mut items);
        crate::keymap::annotate_palette(&mut items);
        items.retain(|item| match item.id.as_str() {
            "go-airdrop" => crate::airdrop::installed(),
            "share-airdrop" => crate::airdrop::installed() && w.can_share(),
            _ => true,
        });
        // A leading ">" (Vim's `:`, or typed) lists commands only.
        let commands_only = text.trim_start().starts_with('>');
        if !commands_only {
            items.extend(w.palette_locations());
        }
        let Some(svc) = &self.search else {
            // No index (e.g. disabled): rank actions and places only.
            let needle = text.trim_start().trim_start_matches('>').trim().to_lowercase();
            let hits = items.iter().filter(|i| i.title.to_lowercase().contains(&needle)).map(|i| search::PaletteHit { id: i.id.clone(), title: i.title.clone(), detail: i.detail.clone(), kind: i.kind, path: i.path.clone(), score: 0, title_ranges: Vec::new() }).take(10).collect();
            w.palette_hits(&text, hits, false);
            p.request_redraw(win);
            return;
        };
        for r in svc.recent_opens(if commands_only { 0 } else { 20 }) {
            let title = r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            items.push(search::PaletteItem { id: format!("recent:{}", r.display()), title, keywords: Vec::new(), detail: r.parent().map(|d| d.display().to_string()), kind: search::PaletteKind::Recent, boost: 10, path: Some(r) });
        }
        let hits = svc.palette(&text, &items, 10);
        w.palette_hits(&text, hits, false);
        p.request_redraw(win);
        // Files from the index, ranked fuzzily, arrive asynchronously.
        let q = text.trim().to_string();
        if q.chars().count() >= 2 && !q.starts_with('>') {
            let waker = p.waker();
            let opts = search::QueryOptions { mode: search::MatchMode::Fuzzy, limit: 8, ..Default::default() };
            let t2 = text.clone();
            let h = svc.query_text(&q, opts, search::Scope::Everywhere, move |b: search::ResultBatch| {
                if !b.done && b.provisional {
                    return;
                }
                let hits = b.hits.iter().take(8).map(|h| search::PaletteHit { id: format!("file:{}", h.path.display()), title: h.name.clone(), detail: h.path.parent().map(|d| d.display().to_string()), kind: if h.is_dir { search::PaletteKind::Folder } else { search::PaletteKind::File }, path: Some(h.path.clone()), score: 0, title_ranges: h.name_ranges.clone() }).collect();
                waker.send(AppMsg::PaletteHits { win, text: t2.clone(), hits, files: true });
            });
            self.palette_handles.insert(win, h);
        } else {
            self.palette_handles.remove(&win);
        }
    }

    /// Collect a virtual place's items off the UI thread (tags through the search service).
    fn load_place(&mut self, p: &mut Platform, win: WindowId, place: crate::sidebar::Place, generation: u64) {
        use crate::sidebar::Place;
        let waker = p.waker();
        if let Place::Tag(i) = place {
            let Some(svc) = &self.search else {
                waker.send(AppMsg::PlaceHits { win, generation, entries: Vec::new(), replace: true, done: true });
                return;
            };
            let text = format!("tag:{}", crate::sidebar::TAG_NAMES[i]);
            let opts = search::QueryOptions { limit: 5000, ..Default::default() };
            let handle = svc.query_text(&text, opts, search::Scope::Everywhere, move |b: search::ResultBatch| {
                let entries: Vec<fsx::Entry> = b.hits.iter().filter_map(|h| fsx::Entry::from_path(&h.path).ok()).collect();
                waker.send(AppMsg::PlaceHits { win, generation, entries, replace: b.replace, done: b.done });
            });
            self.attach_query(win, generation, handle);
            return;
        }
        std::thread::Builder::new()
            .name("place".into())
            .spawn(move || {
                let entries = match place {
                    Place::Recents => crate::places::recents(200),
                    Place::Applications => crate::places::applications(),
                    Place::Network => crate::places::network(),
                    _ => Vec::new(),
                };
                waker.send(AppMsg::PlaceHits { win, generation, entries, replace: true, done: true });
            })
            .ok();
    }

    fn attach_query(&mut self, win: WindowId, generation: u64, handle: search::QueryHandle) {
        if let Some((_, w)) = self.windows.get_mut(&win)
            && let Some((pane, _)) = w.pane_by_generation(generation)
        {
            pane.query = Some(handle);
        }
    }

    fn run_search(&mut self, p: &mut Platform, win: WindowId, req: crate::search_ui::SearchRequest) {
        let Some(svc) = &self.search else { return };
        let waker = p.waker();
        let generation = req.generation;
        let handle = if req.contents {
            svc.grep(req.grep_query(), req.scope(), move |b: search::GrepBatch| {
                waker.send(AppMsg::GrepHits { win, generation, files: b.files, done: b.done, note: b.error });
            })
        } else {
            svc.query_text(&req.text, req.options.clone(), req.scope(), move |b: search::ResultBatch| {
                // Metadata for the views comes from a stat on this worker thread, never the UI.
                let entries: Vec<fsx::Entry> = b.hits.iter().filter_map(|h| fsx::Entry::from_path(&h.path).ok()).collect();
                waker.send(AppMsg::SearchHits { win, generation, entries, replace: b.replace, done: b.done, total: b.total, warnings: b.warnings });
            })
        };
        // Dropping the previous handle cancels that search.
        self.attach_query(win, generation, handle);
    }

    /// Drops onto a browser window: files are moved within a volume and copied across volumes
    /// (Finder's rule); holding Alt (⌥) copies.
    /// Start dragging files (copy-only when they are archive copies in the private cache).
    fn start_file_drag(&mut self, p: &mut Platform, owner: WindowId, paths: Vec<PathBuf>) {
        let cached = paths.iter().any(|path| path.starts_with(fsx::archive::archive_cache_dir()));
        self.drag_sources = paths.clone();
        let uris: String = paths.iter().filter_map(|p| portal::path_to_file_uri(p).ok()).map(|u| u + "\r\n").collect();
        let gnome = format!("copy\n{}", uris.replace("\r\n", "\n").trim_end());
        if let Some(mut old) = self.drag_icon.take() {
            old.rt.destroy(p);
        }
        let entries: Vec<fsx::Entry> = paths.iter().take(3).filter_map(|path| fsx::Entry::from_path(path).ok()).collect();
        let icon = (!entries.is_empty()).then(|| {
            let label = match paths.as_slice() {
                [one] => crate::model::display_name(one).to_string(),
                many => format!("{} items", many.len()),
            };
            let id = p.create_drag_icon(DRAG_ICON_W, DRAG_ICON_H, (DRAG_ICON_W as i32 / 2, 8 + DRAG_ICON_SIZE as i32 / 2));
            self.drag_icon = Some(DragIcon { rt: WindowRuntime::new(id), entries, label });
            id
        });
        p.start_drag(owner, vec![("text/uri-list".into(), uris.into_bytes()), ("x-special/gnome-copied-files".into(), gnome.into_bytes()), (platform::INTERNAL_MIME.into(), Vec::new())], platform::DndActions { copy: true, move_: !cached, ask: false }, icon);
    }

    /// Draw the drag picture: the first items' icons stacked, with the name (or count) under them.
    fn drag_icon_event(&mut self, p: &mut Platform, ev: Event) {
        let Some(d) = self.drag_icon.as_mut() else { return };
        match ev {
            Event::Draw { .. } => {
                let (entries, label) = (&d.entries, &d.label);
                d.rt.frame(p, &mut self.gfx, &self.theme, |ui| {
                    let size = DRAG_ICON_SIZE as f32;
                    let x0 = (DRAG_ICON_W as f32 - size) / 2.0 - 3.0;
                    for (i, e) in entries.iter().enumerate().rev() {
                        let off = i as f32 * 6.0;
                        crate::icons::draw_entry_icon(ui, e, gfx::rect(x0 + off, 8.0 + off, size, size), 0.9);
                    }
                    let opts = gfx::TextOpts { max_width: Some(DRAG_ICON_W as f32 - 16.0), max_lines: 1, truncate: gfx::Truncate::Middle, align: gfx::Align::Center };
                    let layout = ui.text_layout(label, gfx::FontSpec::regular(12.0).with_line_height(16.0), opts);
                    let (lw, ly) = (layout.width, 8.0 + size + 12.0);
                    let lx = (DRAG_ICON_W as f32 - lw) / 2.0;
                    ui.fill(gfx::rect(lx - 6.0, ly - 1.0, lw + 12.0, layout.height + 2.0), 8.0, gfx::Color::rgb8(0x0A, 0x60, 0xFF));
                    ui.text(&layout, gfx::pt(lx, ly), gfx::Color::WHITE);
                });
            }
            ev => {
                if let Err(e) = d.rt.handle(p, &mut self.gfx, &ev) {
                    log::error!("drag icon surface: {e}");
                }
            }
        }
    }

    fn dnd_event(&mut self, p: &mut Platform, ev: &Event, win: WindowId) -> Option<bool> {
        use crate::views::DropDest;
        let (_, w) = self.windows.get_mut(&win)?;
        if w.panel.is_some() {
            return Some(false);
        }
        // Where the items would land: the folder or place under the pointer, else this folder.
        let dest: Option<DropDest> = match ev {
            Event::DndEnter { x, y, .. } | Event::DndMotion { x, y, .. } => {
                w.dnd_pos = Some(gfx::pt(*x, *y));
                p.request_redraw(win);
                w.drop_dest_at(gfx::pt(*x, *y))
            }
            Event::DndLeave { .. } => {
                w.dnd_pos = None;
                p.request_redraw(win);
                None
            }
            Event::DndDrop { x, y, .. } => {
                w.dnd_pos = None;
                w.pending_drop = w.drop_dest_at(gfx::pt(*x, *y));
                p.request_redraw(win);
                None
            }
            Event::DropData { .. } => w.pending_drop.take(),
            _ => None,
        };
        // Neither the terminal nor sharing should tell the source to delete files.
        if matches!(dest, Some(DropDest::AirDrop(_) | DropDest::Terminal)) {
            match ev {
                Event::DropData { mime, data, .. } if matches!(dest, Some(DropDest::AirDrop(_))) => {
                    if let Some(DropDest::AirDrop(id)) = dest
                        && mime == "text/uri-list"
                        && let Some(paths) = crate::airdrop::dropped_paths(data)
                    {
                        w.airdrop(crate::airdrop::Request::Share(paths, id));
                    } else {
                        w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "These items can’t be shared.", "Drop local files or folders onto AirDrop."));
                        p.request_redraw(win);
                    }
                }
                Event::DropData { mime, data, .. } => {
                    let (paths, _) = crate::jobs::parse_clipboard_files(mime, data);
                    if paths.iter().any(|path| path.as_os_str().as_encoded_bytes().iter().any(u8::is_ascii_control)) {
                        w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "The paths can’t be inserted.", "One or more names contain control characters."));
                    } else {
                        w.terminal.insert_paths(&paths);
                    }
                    p.request_redraw(win);
                }
                Event::DndEnter { mime_types, .. } if !mime_types.iter().any(|m| m == "text/uri-list") => p.dnd_accept(None),
                _ => p.dnd_accept(Some(("text/uri-list", platform::DndActions::COPY, platform::DndActions::COPY))),
            }
            return Some(true);
        }
        // Folders dropped on the Favorites section are added to it (nothing is moved or copied).
        if matches!(dest, Some(DropDest::Favorites)) {
            let mut add: Vec<PathBuf> = Vec::new();
            match ev {
                Event::DropData { mime, data, .. } => {
                    let (paths, _) = crate::jobs::parse_clipboard_files(mime, data);
                    add = paths.into_iter().filter(|path| path.is_dir()).collect();
                    if add.is_empty() {
                        w.alert = Some(crate::alert::Alert::new(crate::browser::AlertKind::Info, "Only folders can be added to Favorites.", "Drop a folder between the Favorites rows."));
                    }
                    p.request_redraw(win);
                }
                Event::DndEnter { mime_types, .. } if !mime_types.iter().any(|m| m == "text/uri-list") => p.dnd_accept(None),
                _ => p.dnd_accept(Some(("text/uri-list", platform::DndActions::COPY, platform::DndActions::COPY))),
            }
            if !add.is_empty() {
                for path in add {
                    if !self.settings.sidebar.favorites.contains(&path) {
                        self.settings.sidebar.favorites.push(path);
                    }
                }
                self.settings.save();
                self.settings_changed(p);
            }
            return Some(true);
        }
        // Nothing can be dropped here (e.g. a virtual place such as Recents).
        if dest.is_none() {
            match ev {
                Event::DndEnter { .. } | Event::DndMotion { .. } => {
                    p.dnd_accept(None);
                    return Some(true);
                }
                Event::DropData { .. } => return Some(true),
                _ => {}
            }
        }
        let dest_dir: PathBuf = match &dest {
            Some(DropDest::Folder(d)) => d.clone(),
            _ => w.pane.folder.path.clone(),
        };
        let to_trash = dest == Some(DropDest::Trash);
        let dest = dest_dir;
        let copy_pref = || {
            let mods = p.modifiers();
            let copy_key = mods.alt || mods.ctrl;
            let same_dev = |a: &std::path::Path| {
                use std::os::unix::fs::MetadataExt;
                match (std::fs::metadata(a), std::fs::metadata(&dest)) {
                    (Ok(x), Ok(y)) => x.dev() == y.dev(),
                    _ => false,
                }
            };
            copy_key || self.drag_sources.iter().any(|p|p.starts_with(fsx::archive::archive_cache_dir())) || self.drag_sources.is_empty() || !self.drag_sources.iter().all(|s| same_dev(s))
        };
        // For our own drags Finder's rule decides; the compositor's answer is only trusted for
        // drags from other apps (some answer "copy" whatever we prefer, leaving duplicates).
        let own_copy = matches!(ev, Event::DropData { .. }) && copy_pref();
        match ev {
            Event::DndEnter { mime_types, .. } => {
                if mime_types.iter().any(|m| m == "text/uri-list") && (to_trash || dest_ok(&dest)) {
                    let copy = copy_pref();
                    let pref = if copy { platform::DndActions::COPY } else { platform::DndActions::MOVE };
                    p.dnd_accept(Some(("text/uri-list", platform::DndActions { copy: true, move_: true, ask: false }, pref)));
                } else {
                    p.dnd_accept(None);
                }
                Some(true)
            }
            Event::DndMotion { .. } if !to_trash && !dest_ok(&dest) => {
                p.dnd_accept(None);
                Some(true)
            }
            Event::DndMotion { .. } if to_trash => {
                p.dnd_accept(Some(("text/uri-list", platform::DndActions { copy: false, move_: true, ask: false }, platform::DndActions::MOVE)));
                Some(true)
            }
            Event::DndMotion { .. } => {
                let copy = copy_pref();
                let pref = if copy { platform::DndActions::COPY } else { platform::DndActions::MOVE };
                p.dnd_accept(Some(("text/uri-list", platform::DndActions { copy: true, move_: true, ask: false }, pref)));
                Some(true)
            }
            Event::DndLeave { .. } | Event::DndDrop { .. } => Some(true),
            Event::DropData { mime, data, action, .. } => {
                let (sources, _) = crate::jobs::parse_clipboard_files(mime, data);
                // Items dragged out of an archive and dropped here are extracted by a job
                // (progress, conflicts, password, undo), not copied from the staged copies.
                if let Some(entries) = self.archive_drag.as_ref().and_then(|s| s.entries_for(&sources)) {
                    if to_trash {
                        return Some(true);
                    }
                    let stage = self.archive_drag.take().expect("checked above");
                    let archive = stage.archive.clone();
                    log::info!("Extracting {} dragged archive item(s) into {}", entries.len(), dest.display());
                    stage.discard();
                    self.run_actions(p, win, vec![AppAction::Job(fsx::JobSpec::ExtractEntries { archive, entries, dest_dir: dest, password: None })]);
                    p.activate(win);
                    return Some(true);
                }
                let cached = sources.iter().any(|p|p.starts_with(fsx::archive::archive_cache_dir()));
                if to_trash && cached { return Some(true); }
                if to_trash {
                    let items: Vec<PathBuf> = sources.into_iter().filter(|s| s.exists()).collect();
                    if !items.is_empty() {
                        self.run_actions(p, win, vec![AppAction::Job(fsx::JobSpec::Trash { items })]);
                    }
                    return Some(true);
                }
                let moving = drop_moves(&self.drag_sources, &sources, own_copy, *action);
                // Dropping items onto their own folder (or a folder onto itself or into its own
                // contents) does nothing.
                let sources: Vec<PathBuf> = sources.into_iter().filter(|s| s.parent() != Some(dest.as_path()) && !dest.starts_with(s)).collect();
                if !sources.is_empty() {
                    let spec = if !cached && moving { fsx::JobSpec::Move { sources, dest_dir: dest } } else { fsx::JobSpec::Copy { sources, dest_dir: dest } };
                    self.run_actions(p, win, vec![AppAction::Job(spec)]);
                    p.activate(win);
                }
                Some(true)
            }
            _ => Some(false),
        }
    }

    fn ops_msg(&mut self, p: &mut Platform, m: crate::jobs::OpsMsg) {
        use crate::jobs::OpsMsg;
        match m {
            OpsMsg::Progress(pr) => {
                if let Some(j) = self.jobs.jobs.get_mut(&pr.job_id) {
                    j.progress = Some(pr);
                }
                if let Some(rt) = &self.progress {
                    p.request_redraw(rt.id);
                }
            }
            OpsMsg::Conflict(c) => {
                self.jobs.conflict(c);
                self.show_prompts(p);
            }
            OpsMsg::Error(e) => {
                self.jobs.check_error(e, p.waker());
                self.show_prompts(p);
            }
            OpsMsg::Checked(e, auth) => {
                self.jobs.error(e, auth);
                self.show_prompts(p);
            }
            OpsMsg::Authenticated(id, status) => {
                let Some(job) = self.jobs.jobs.remove(&id) else { return };
                match status {
                    Ok(result) => {
                        if let Some(owner) = job.owner
                            && let Some((_, w)) = self.windows.get_mut(&owner)
                            && !result.created.is_empty()
                        {
                            w.select_paths(result.created, job.after == crate::jobs::After::Rename);
                        }
                        if matches!(job.kind, fsx::JobKind::Copy | fsx::JobKind::Move) && job.started.elapsed().as_secs() >= 2 {
                            self.sounds.play(sound::Sound::CopyComplete);
                        }
                    }
                    Err(e) if e.code == elevate::ErrorCode::Cancelled => {}
                    Err(e) => {
                        self.sounds.play(sound::Sound::Error);
                        let alert = crate::alert::Alert::new(crate::browser::AlertKind::Info, "The operation couldn’t be completed.", e.message).caution();
                        self.jobs.prompts.push_back((job.owner, alert));
                        self.show_prompts(p);
                    }
                }
                // The directory watchers also pick up partial changes after cancellation.
                for id in self.windows.keys() { p.request_redraw(*id); }
                self.sync_progress(p);
            }
            OpsMsg::Finished(r) => {
                let info = self.jobs.jobs.remove(&r.job_id);
                self.jobs.undo.job_finished(&r);
                let long = info.as_ref().is_some_and(|j| j.started.elapsed().as_secs_f32() > 2.0);
                let ok = r.status == fsx::JobStatus::Completed;
                match r.kind {
                    fsx::JobKind::Trash if ok && !r.results.is_empty() || ok && matches!(r.origin, fsx::Origin::User) => self.sounds.play(sound::Sound::Trash),
                    fsx::JobKind::EmptyTrash if ok => self.sounds.play(sound::Sound::EmptyTrash),
                    fsx::JobKind::Copy | fsx::JobKind::Move | fsx::JobKind::Duplicate if ok && long => self.sounds.play(sound::Sound::CopyComplete),
                    _ => {}
                }
                if !ok && !matches!(r.status, fsx::JobStatus::Cancelled | fsx::JobStatus::Stopped) {
                    self.sounds.play(sound::Sound::Error);
                }
                if r.kind == fsx::JobKind::SetTags {
                    // Tag places show the new set of tagged items.
                    for (id, (_, w)) in self.windows.iter_mut() {
                        if matches!(w.pane.place, crate::sidebar::Place::Tag(_)) {
                            w.reload_virtual();
                            p.request_redraw(*id);
                        }
                    }
                }
                // Disk Usage drops what its trash jobs removed, and shows put-back items again.
                for (id, (_, du)) in self.usage.iter_mut() {
                    let mine = du.job_finished(r.job_id);
                    if mine || r.kind == fsx::JobKind::PutBack && du.recheck_removed() {
                        p.request_redraw(*id);
                    }
                }
                if matches!(r.kind, fsx::JobKind::Trash | fsx::JobKind::EmptyTrash | fsx::JobKind::PutBack | fsx::JobKind::DeleteImmediately) {
                    // The Trash icon shows whether it has items: recount (on the worker; the
                    // watch may miss a volume trash folder the job just created).
                    crate::trashstate::refresh(None);
                }
                let owner = info.as_ref().and_then(|j| j.owner);
                if let fsx::JobStatus::Failed(e) = &r.status
                    && crate::archives::password_error(e)
                    && let Some(extraction) = info.as_ref().and_then(|j|j.extraction.clone())
                    && let Some(win) = owner
                    && let Some((_,w)) = self.windows.get_mut(&win)
                {
                    w.archive_prompts.push_back(crate::archives::Password::new(crate::archives::Retry::Extract(extraction), e));
                    p.request_redraw(win);
                } else if let Some(a) = crate::jobs::finished_alert(&r, info.as_ref().and_then(|j| j.dest.as_deref())) {
                    self.jobs.prompts.push_back((owner, a));
                    self.show_prompts(p);
                }
                // Info windows follow renamed items.
                for (id, (_, gi)) in self.infos.iter_mut() {
                    if let Some(np) = gi.pending_path.take() {
                        if ok && r.results.contains(&np) {
                            if let Ok(e) = fsx::Entry::from_path(&np) {
                                gi.entry = e;
                            }
                        } else if !ok {
                            gi.name_reset();
                        } else {
                            gi.pending_path = Some(np);
                        }
                        p.request_redraw(*id);
                    }
                }
                if let (Some(j), Some(win)) = (info, owner)
                    && let Some((_, w)) = self.windows.get_mut(&win)
                    && !r.results.is_empty()
                {
                    match j.after {
                        crate::jobs::After::Select => w.select_paths(r.results.clone(), false),
                        crate::jobs::After::Rename => w.select_paths(r.results.clone(), true),
                        crate::jobs::After::Nothing => {}
                    }
                    p.request_redraw(win);
                }
                self.sync_progress(p);
            }
        }
    }

    /// Show queued job sheets in windows that have none open.
    fn show_prompts(&mut self, p: &mut Platform) {
        let mut rest = std::collections::VecDeque::new();
        while let Some((win, a)) = self.jobs.prompts.pop_front() {
            let target = win.filter(|w| self.windows.contains_key(w)).or(self.last_window.filter(|w| self.windows.contains_key(w))).or_else(|| self.windows.keys().next().copied());
            match target {
                Some(t) => {
                    let (_, w) = self.windows.get_mut(&t).expect("checked");
                    if w.alert.is_none() {
                        w.alert = Some(a);
                        p.activate(t);
                        p.request_redraw(t);
                    } else {
                        rest.push_back((Some(t), a));
                    }
                }
                None => self.jobs.drop_prompt(a),
            }
        }
        self.jobs.prompts = rest;
    }

    /// Open, resize or close the progress window to match the running jobs.
    fn sync_progress(&mut self, p: &mut Platform) {
        let n = self.jobs.visible().len();
        if n == 0 {
            if let Some(mut rt) = self.progress.take() {
                rt.destroy(p);
            }
            if !self.jobs.jobs.is_empty() {
                p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(200));
            }
            return;
        }
        let h = crate::jobs::progress_height(n);
        match &self.progress {
            Some(rt) => {
                if let Some((_, ch, _)) = p.window_size(rt.id)
                    && ch != h
                {
                    p.set_geometry(rt.id, 0, 0, 440, h);
                }
                p.request_redraw(rt.id);
            }
            None => {
                let opts = WindowOptions { title: "Copy".into(), app_id: APP_ID.into(), width: 440, height: h, min_size: (360, h), parent: None, modal: false, position: None };
                let id = p.create_window(&opts);
                self.progress = Some(WindowRuntime::new(id));
            }
        }
        p.set_timer(PROGRESS_TIMER, std::time::Duration::from_millis(500));
    }

    fn progress_event(&mut self, p: &mut Platform, ev: Event) {
        let Some(rt) = self.progress.as_mut() else { return };
        match ev {
            Event::CloseRequested { .. } => {
                // Closing the window doesn't stop the jobs (as in Finder); it comes back while they run.
                if let Some(mut rt) = self.progress.take() {
                    rt.destroy(p);
                }
            }
            Event::Draw { .. } => {
                let focused = rt.state.activated;
                let jobs = &mut self.jobs;
                let mut cancel = Vec::new();
                let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| cancel = jobs.progress_ui(ui, focused));
                rt.apply_requests(p, reqs);
                for id in cancel {
                    if let Some(handle) = self.jobs.jobs.get(&id).and_then(|j|j.authenticated.clone()) {
                        std::thread::spawn(move || handle.cancel());
                    } else {
                        self.jobs.engine.cancel(id);
                    }
                }
            }
            other => {
                if let Err(e) = rt.handle(p, &mut self.gfx, &other) {
                    log::error!("progress surface: {e}");
                }
            }
        }
    }

    /// Settings ▸ Advanced ▸ "Remove items from the Trash after 30 days" (off by default): find
    /// expired items off the UI thread, then delete them through the job engine.
    fn purge_old_trash(&mut self, p: &mut Platform) {
        if !self.settings.general.remove_trash_after_30_days {
            return;
        }
        let waker = p.waker();
        std::thread::Builder::new()
            .name("trash-purge".into())
            .spawn(move || {
                let cutoff = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) - 30 * 86400;
                let items: Vec<PathBuf> = fsx::trash::Trash::system().list().into_iter().filter(|it| it.deletion_date.is_some_and(|d| d < cutoff)).map(|it| it.files_path).collect();
                if !items.is_empty() {
                    waker.send(AppMsg::PurgeTrash(items));
                }
            })
            .ok();
    }

    /// Settings changed (Settings window, Add to Sidebar): apply them to every window.
    pub fn settings_changed(&mut self, p: &mut Platform) {
        crate::actions::preload_icons(&self.settings.actions);
        crate::quick::configure(&self.settings);
        // Settings ▸ Actions open: pick up scripts installed meanwhile (cached by mtime).
        if self.settings_win.as_ref().is_some_and(|(_, sw)| sw.tab == crate::settings_ui::TAB_ACTIONS) {
            crate::quick::refresh(&p.waker());
        }
        for (id, (_, w)) in self.windows.iter_mut() {
            w.sidebar.set_prefs(&self.settings.sidebar);
            w.live_settings(&self.settings);
            p.request_redraw(*id);
        }
        self.sounds = sound::Sounds::new(self.settings.sound_prefs());
        self.bar_failed.clear();
        self.sync_menubars(p);
    }

    fn close_window(&mut self, p: &mut Platform, id: WindowId) {
        let bars: Vec<WindowId> = self.menubars.iter().filter(|(_, b)| b.owner == id).map(|(b, _)| *b).collect();
        for b in bars {
            if let Some(mut bar) = self.menubars.remove(&b) {
                bar.rt.destroy(p);
            }
        }
        // Closing the last browser window quits: it is what the next launch reopens.
        let browser = self.windows.get(&id).is_some_and(|(_, w)| w.panel.is_none());
        if browser {
            if self.windows.values().filter(|(_, w)| w.panel.is_none()).count() == 1 {
                self.save_session(p);
            } else {
                self.session_touch(p);
            }
        }
        if let Some((mut rt, mut w)) = self.windows.remove(&id) {
            if let Some(prompt) = w.alert.take() { self.jobs.drop_prompt(prompt); }
            self.jobs.window_closed(id);
            // A panel closed without an answer counts as Cancel.
            if let Some(pn) = w.panel.as_mut() {
                pn.cancel();
            }
            rt.destroy(p);
        }
        if self.windows.is_empty() && self.chooser.is_none() {
            // Closing the last browser window also closes its panels.
            if let Some((mut rt, _)) = self.ql.take() {
                rt.destroy(p);
            }
            for (_, (mut rt, _)) in self.infos.drain() {
                rt.destroy(p);
            }
            for (_, (mut rt, mut du)) in self.usage.drain() {
                du.cancel();
                rt.destroy(p);
            }
            self.exit = true;
            p.quit();
        }
    }
}

impl App for FinderApp {
    fn event(&mut self, p: &mut Platform, ev: Event) {
        // Menus close when the user clicks or moves focus away from them. The compositor's popup
        // grab normally reports that (`PopupDone`); these cover the cases where it doesn't.
        match &ev {
            Event::KeyboardFocus { win, focused: true } => {
                self.kb_focus = Some(*win);
                p.cancel_timer(MENU_FOCUS_TIMER);
            }
            Event::KeyboardFocus { win, focused: false } => {
                if self.kb_focus == Some(*win) {
                    self.kb_focus = None;
                }
                // Any of our surfaces lost focus while a menu is open (the menu itself, or the window
                // that owns it when the popup grab failed): close unless focus lands on another of ours.
                if !self.menus.is_empty() {
                    p.set_timer(MENU_FOCUS_TIMER, std::time::Duration::from_millis(200));
                }
            }
            // A press that reaches a browser window while a menu is open is outside the menu.
            Event::PointerButton { win, pressed: true, .. } if !self.menus.is_empty() && (self.windows.contains_key(win) || self.menubars.contains_key(win)) => {
                self.bar_press = self.menubars.contains_key(win);
                self.close_all_menus(p);
            }
            Event::PointerButton { pressed: true, .. } => self.bar_press = false,
            Event::Timer { id } if *id == MENU_FOCUS_TIMER => {
                if self.kb_focus.is_none() && !self.menus.is_empty() {
                    self.close_all_menus(p);
                }
                return;
            }
            _ => {}
        }
        match ev {
            Event::User(msg) => {
                if let Ok(m) = msg.downcast::<AppMsg>() {
                    match *m {
                        AppMsg::Session(s) => self.restore_session(p, s),
                        AppMsg::Terminal(win, msg) => {
                            if let Some((_, w)) = self.windows.get_mut(&win) && w.terminal_message(msg) {
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::SettingsTools => { if let Some((rt, _)) = &self.settings_win { p.request_redraw(rt.id); } }
                        AppMsg::Update(msg) => self.update_msg(p, msg),
                        AppMsg::Archive {win,generation,event} => {
                            if let Some((_,w)) = self.windows.get_mut(&win) {
                                w.archive_event(generation,event);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::ArchiveCached(request,result) => {
                            let win=request.win;
                            if let Some((_,w))=self.windows.get_mut(&win) {
                                if let Some(action)=w.archive_cached(request,result) {
                                    self.run_actions(p,win,vec![action]);
                                }
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Git(msg) => match msg {
                            crate::git::Message::Ready(service) => {
                                self.git = Some(service);
                                for (&win, (_, w)) in &mut self.windows {
                                    w.git_available = true;
                                    p.request_redraw(win);
                                }
                                if let Some(vo) = &self.viewopts { p.request_redraw(vo.id); }
                            }
                            crate::git::Message::Attached(id, mut sub) => {
                                for (_, w) in self.windows.values_mut() {
                                    if w.attach_git(id, &mut sub) { break; }
                                }
                            }
                            crate::git::Message::Update(update) => {
                                let outcome = std::sync::Arc::new(update.outcome);
                                for (&win, (_, w)) in &mut self.windows {
                                    if w.update_git(&update.folder, &outcome) { p.request_redraw(win); }
                                }
                            }
                        },
                        AppMsg::Dir { win, ev } => {
                            if let Some((_, w)) = self.windows.get_mut(&win)
                                && w.on_dir_event(ev)
                            {
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Launch => self.handle_launches(p),
                        AppMsg::Chooser => self.handle_chooser(p),
                        AppMsg::Ops(m) => self.ops_msg(p, m),
                        AppMsg::AirDrop(win) => {
                            if self.windows.get(&win).is_some_and(|(_, w)| w.discovery.is_some()) {
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::AppsReady => {
                            crate::keymap::refresh_airdrop(&self.settings.general.command_key);
                            if crate::airdrop::installed() {
                                for (&win, (_, w)) in &mut self.windows {
                                    if w.panel.is_none() {
                                        w.sidebar.refresh_volumes_keep();
                                        p.request_redraw(win);
                                    }
                                }
                                if let Some((rt, _)) = &self.settings_win {
                                    p.request_redraw(rt.id);
                                }
                            }
                            crate::actions::preload_icons(&self.settings.actions);
                            let waker = p.waker();
                            crate::defaultfm::refresh(move |s| waker.send(AppMsg::DefaultStatus(s)));
                        }
                        AppMsg::DefaultStatus(st) => self.default_status(p, st),
                        AppMsg::DefaultFmDone { win, make, result } => self.default_fm_done(p, win, make, result),
                        AppMsg::Redraw => {
                            // Background results for a sheet (Go to Folder completions).
                            for (id, (_, w)) in self.windows.iter() {
                                if w.go_sheet.is_some() {
                                    p.request_redraw(*id);
                                }
                            }
                        }
                        AppMsg::GoTo { win, path, is_dir } => {
                            if let Some((_, w)) = self.windows.get_mut(&win) {
                                match is_dir {
                                    Some(true) => w.go(crate::sidebar::Place::Path(path)),
                                    Some(false) => {
                                        // A file: show it selected in its folder.
                                        if let Some(parent) = path.parent() {
                                            w.go_path(parent.to_path_buf(), path.file_name().map(|n| std::sync::Arc::from(n.to_string_lossy().as_ref())));
                                        }
                                    }
                                    None => {
                                        self.sounds.play(sound::Sound::Error);
                                        let a = crate::alert::Alert::new(crate::browser::AlertKind::Info, "The folder can’t be found.", format!("“{}” doesn’t exist.", path.display())).caution();
                                        self.jobs.prompts.push_back((Some(win), a));
                                        self.show_prompts(p);
                                    }
                                }
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Servers(list) => {
                            for (id, (_, w)) in &mut self.windows {
                                if w.sidebar.servers != list {
                                    w.sidebar.servers = list.clone();
                                    w.sidebar.refresh_volumes_keep();
                                    p.request_redraw(*id);
                                }
                            }
                        }
                        AppMsg::Connected { win, id, result } => {
                            use desktop::volumes::gio::ConnectOutcome;
                            if let Some((_, w)) = self.windows.get_mut(&win)
                                && let Some(crate::gosheet::GoSheet::Server(sheet)) = &mut w.go_sheet
                                && sheet.pending == Some(id)
                            {
                                let message = match *result {
                                    Ok(ConnectOutcome::NeedsCredentials(prompt)) => { sheet.prompt(prompt); None }
                                    Ok(ConnectOutcome::Connected { path, keychain_error }) => {
                                        self.sounds.play(sound::Sound::Mount);
                                        w.go_sheet = None;
                                        if let Some(path) = path { w.show_mounted(path); }
                                        else { w.go(crate::sidebar::Place::Network); }
                                        keychain_error.map(|e| ("The password couldn’t be saved.", e.message))
                                    }
                                    Err(e) => {
                                        self.sounds.play(sound::Sound::Error);
                                        w.go_sheet = None;
                                        Some(("The connection couldn’t be completed.", e.message))
                                    }
                                };
                                if let Some((title, message)) = message {
                                    let a = crate::alert::Alert::new(crate::browser::AlertKind::Info, title, message).caution();
                                    self.jobs.prompts.push_back((Some(win), a));
                                    self.show_prompts(p);
                                }
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::PlaceHits { win, generation, entries, replace, done } => {
                            if let Some((_, w)) = self.windows.get_mut(&win) {
                                w.place_hits(generation, entries, replace, done);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::PurgeTrash(items) => {
                            self.jobs.submit(None, fsx::JobSpec::DeleteImmediately { items });
                        }
                        AppMsg::TrashState { changed, then } => {
                            if changed {
                                // Sidebar symbols and Trash/volume icons (browser windows,
                                // panels, Get Info) come from the new state.
                                for (id, (_, w)) in self.windows.iter_mut() {
                                    w.sidebar.refresh_volumes_keep();
                                    p.request_redraw(*id);
                                }
                                for id in self.infos.keys() {
                                    p.request_redraw(*id);
                                }
                            }
                            for win in then {
                                let count = crate::trashstate::counted().unwrap_or(0);
                                if let Some((_, w)) = self.windows.get_mut(&win) {
                                    let actions = w.empty_trash(count);
                                    p.request_redraw(win);
                                    self.run_actions(p, win, actions);
                                }
                            }
                        }
                        AppMsg::Quick(m) => self.quick_msg(p, m),
                        AppMsg::AdminProbed => {
                            for id in self.infos.keys() {
                                p.request_redraw(*id);
                            }
                        }
                        AppMsg::InfoElevated { win, result } => {
                            if let Some((_, gi)) = self.infos.get_mut(&win) {
                                gi.elevated_done(result);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Alert { win, title, message } => {
                            self.sounds.play(sound::Sound::Error);
                            self.jobs.prompts.push_back((Some(win), crate::alert::Alert::new(crate::browser::AlertKind::Info, title, message).caution()));
                            self.show_prompts(p);
                        }
                        AppMsg::SearchHits { win, generation, entries, replace, done, total, warnings } => {
                            if let Some((_, w)) = self.windows.get_mut(&win) {
                                w.search_hits(generation, entries, replace, done, total, warnings);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::PaletteHits { win, text, hits, files } => {
                            if let Some((_, w)) = self.windows.get_mut(&win) {
                                w.palette_hits(&text, hits, files);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::GrepHits { win, generation, files, done, note } => {
                            if let Some((_, w)) = self.windows.get_mut(&win) {
                                w.grep_hits(generation, files, done, note);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Volumes(v) => {
                            // Mounts changed: new trash folders and mount icons.
                            crate::trashstate::refresh(None);
                            self.volume_list = v;
                            for (id, (_, w)) in self.windows.iter_mut() {
                                w.volumes_changed(&self.volume_list);
                                p.request_redraw(*id);
                            }
                        }
                        AppMsg::VolumeOp { win, op, result } => match result {
                            Ok(mp) => {
                                match op {
                                    VolumeOp::Mount => self.sounds.play(sound::Sound::Mount),
                                    VolumeOp::Eject => self.sounds.play(sound::Sound::Unmount),
                                }
                                if let (Some(mp), Some((_, w))) = (mp, self.windows.get_mut(&win)) {
                                    w.show_mounted(mp);
                                    p.request_redraw(win);
                                }
                            }
                            Err(e) => {
                                self.sounds.play(sound::Sound::Error);
                                let mut msg = e.detail.clone().unwrap_or_default();
                                if !e.busy_processes.is_empty() {
                                    let names: Vec<String> = e.busy_processes.iter().map(|b| b.name.clone()).collect();
                                    msg = format!("Quit these apps and try again: {}.", names.join(", "));
                                }
                                self.jobs.prompts.push_back((Some(win), crate::alert::Alert::new(crate::browser::AlertKind::Info, e.message.clone(), msg).caution()));
                                self.show_prompts(p);
                            }
                        },
                        AppMsg::DirSize { win, result } => {
                            if let Some((_, w)) = self.windows.get_mut(&win)
                                && w.on_dir_size(result)
                            {
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::Usage { win, snap } => {
                            if let Some((_, du)) = self.usage.get_mut(&win) {
                                du.deliver(snap);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::UsageDetail { win, rel, node, seq } => {
                            if let Some((_, du)) = self.usage.get_mut(&win) {
                                du.deliver_detail(rel, node, seq);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::FolderSize { win, size } => {
                            if let Some((_, gi)) = self.infos.get_mut(&win) {
                                gi.deliver_size(size);
                                p.request_redraw(win);
                            }
                        }
                        AppMsg::QuickLook(l) => {
                            if let Some((_, ql)) = self.ql.as_mut() {
                                let id = ql.win;
                                ql.deliver(&mut self.gfx.res, l);
                                p.request_redraw(id);
                            }
                        }
                        AppMsg::Thumb(t) => {
                            crate::thumbs::deliver(&mut self.gfx.res, t);
                            // Thumbnails are cheap to show; redraw all windows (coalesced per frame).
                            let ids: Vec<WindowId> = self.windows.keys().copied().collect();
                            for id in ids {
                                p.request_redraw(id);
                            }
                            // Settings ▸ Actions shows application icons too.
                            if let Some((rt, _)) = &self.settings_win {
                                p.request_redraw(rt.id);
                            }
                        }
                        AppMsg::FreeSpace { win, generation, bytes } => {
                            if let Some((_, w)) = self.windows.get_mut(&win)
                                && w.on_free_space(generation, bytes)
                            {
                                p.request_redraw(win);
                            }
                        }
                    }
                }
                return;
            }
            Event::Timer { id } if id == PROGRESS_TIMER => {
                self.sync_progress(p);
                return;
            }
            Event::Timer { id } if id == crate::updates::TIMER => {
                self.update.auto_check(&self.settings);
                return;
            }
            Event::ClipboardData { mime, data, request } => {
                if let Some((win, (_, w))) = self.windows.iter_mut().find(|(_, (_, w))| w.terminal.paste_request == Some(request)) {
                    w.terminal.paste_request = None;
                    w.paste_terminal(&data);
                    p.request_redraw(*win);
                    return;
                }
                if let Some((win, dest, mv)) = self.jobs.pastes.remove(&request) {
                    let (sources, cut) = crate::jobs::parse_clipboard_files(&mime, &data);
                    let sources: Vec<PathBuf> = sources.into_iter().filter(|s| s.exists()).collect();
                    if !sources.is_empty() {
                        let spec = if mv || cut { fsx::JobSpec::Move { sources, dest_dir: dest } } else { fsx::JobSpec::Copy { sources, dest_dir: dest } };
                        self.run_actions(p, win, vec![AppAction::Job(spec)]);
                    }
                }
                return;
            }
            Event::ClipboardMimes { ref mimes } => {
                let files = mimes.iter().any(|m| m == "x-special/gnome-copied-files" || m == "text/uri-list");
                for (_, w) in self.windows.values_mut() {
                    w.paste_count = if files { 1 } else { 0 };
                }
                return;
            }
            Event::Timer { id } if id == crate::script::TIMER_ID => {
                self.run_script(p);
                return;
            }
            Event::Timer { id } if id == crate::session::SAVE_TIMER => {
                self.save_session(p);
                return;
            }
            Event::Timer { id } if id == crate::session::RESTORE_TIMER => {
                // The session file is slow to read: show a window meanwhile.
                if self.session.restoring && self.windows.is_empty() {
                    let t = self.new_window_target();
                    self.open_window(p, t);
                    self.session.placeholder = self.last_window.map(|id| (id, false));
                    log::info!("session not read within {:?}; opened a default window", crate::session::RESTORE_DEADLINE);
                }
                return;
            }
            Event::Timer { id } => {
                if let Some(win) = timer_window(id) {
                    p.request_redraw(win);
                }
                return;
            }
            Event::ModifiersChanged(_) => {
                for (id, (rt, _)) in self.windows.iter_mut() {
                    rt.input.handle(*id, &ev);
                }
                return;
            }
            _ => {}
        }
        if let Event::DragSourceEnded { dropped, .. } = ev {
            self.drag_sources.clear();
            if let Some(mut d) = self.drag_icon.take() {
                d.rt.destroy(p);
            }
            // Dropped nowhere: the staged archive copies aren't needed.
            if !dropped && let Some(stage) = self.archive_drag.take() {
                stage.discard();
            }
            return;
        }
        let Some(win) = event_window(&ev) else { return };
        if let Some(handled) = self.dnd_event(p, &ev, win)
            && handled
        {
            return;
        }
        if self.infos.contains_key(&win) {
            self.info_event(p, ev, win);
            return;
        }
        if self.usage.contains_key(&win) {
            self.usage_event(p, ev, win);
            return;
        }
        if self.viewopts.as_ref().is_some_and(|rt| rt.id == win) {
            self.viewopts_event(p, ev);
            return;
        }
        if self.update_win.as_ref().is_some_and(|(rt, _)| rt.id == win) {
            self.update_event(p, ev);
            return;
        }
        if self.settings_win.as_ref().is_some_and(|(rt, _)| rt.id == win) {
            self.settings_event(p, ev);
            return;
        }
        if self.progress.as_ref().is_some_and(|rt| rt.id == win) {
            self.progress_event(p, ev);
            return;
        }
        if self.ql.as_ref().is_some_and(|(rt, _)| rt.id == win) {
            self.quicklook_event(p, ev);
            return;
        }
        if self.drag_icon.as_ref().is_some_and(|d| d.rt.id == win) {
            self.drag_icon_event(p, ev);
            return;
        }
        if self.menubars.contains_key(&win) {
            self.menubar_event(p, win, ev);
            return;
        }
        if self.menus.contains_key(&win) {
            match ev {
                Event::PopupDone { win } => {
                    let root = self.menu_root(win);
                    self.destroy_menu(p, root);
                }
                Event::Draw { win } => {
                    let theme = self.theme.clone();
                    let he = match self.menus.get_mut(&win) {
                        Some(m) => m.frame(p, &mut self.gfx, &theme),
                        None => HostEvent::None,
                    };
                    self.handle_host_event(p, he);
                }
                ref other => {
                    if let Some(m) = self.menus.get_mut(&win)
                        && let Err(e) = m.rt.handle(p, &mut self.gfx, other)
                    {
                        log::error!("menu surface: {e}");
                    }
                }
            }
            return;
        }
        if let Event::CloseRequested { win } = ev {
            self.close_window(p, win);
            return;
        }
        if self.windows.contains_key(&win) && matches!(ev, Event::Key { .. } | Event::PointerButton { .. } | Event::Scroll { .. } | Event::Configure { .. }) {
            if matches!(ev, Event::Key { .. } | Event::PointerButton { .. })
                && let Some((id, used)) = self.session.placeholder.as_mut()
                && *id == win
            {
                *used = true;
            }
            self.session_touch(p);
        }
        let Some((rt, w)) = self.windows.get_mut(&win) else { return };
        if let Some(service) = &self.git
            && matches!(ev, Event::Draw { .. } | Event::KeyboardFocus { focused: true, .. }) {
            w.git_available = true;
            w.sync_git(service, p.waker(), matches!(ev, Event::KeyboardFocus { .. }));
        }
        if matches!(ev, Event::PointerButton { .. } | Event::Key { .. }) && self.last_window != Some(win) {
            // View Options follows the window the user works in.
            self.last_window = Some(win);
            if let Some(vo) = &self.viewopts {
                p.request_redraw(vo.id);
            }
        }
        if let Event::Draw { .. } = ev {
            w.state = rt.state;
            let reqs = rt.frame(p, &mut self.gfx, &self.theme, |ui| w.ui(ui));
            let rest = rt.apply_requests(p, reqs);
            let close = w.close || rest.iter().any(|r| matches!(r, ui::Request::Close));
            let actions = std::mem::take(&mut w.actions);
            let wants_menu = w.menu_request.is_some();
            if close {
                self.close_window(p, win);
                return;
            }
            self.run_actions(p, win, actions);
            if !self.jobs.prompts.is_empty() {
                self.show_prompts(p);
            }
            self.sync_quicklook(p, win);
            if wants_menu {
                self.show_requested_menu(p, win);
            }
            // After the window has presented a few frames: a popup needs a mapped parent.
            *self.frames.entry(win).or_insert(0) += 1;
            self.sync_menubars(p);
            return;
        }
        if let Event::Configure { width, height, state, .. } = ev && w.panel.is_none() {
            w.normal_size.observe((width, height), state, p.backend_name() == "x11", std::time::Instant::now());
        }
        if let Err(e) = rt.handle(p, &mut self.gfx, &ev) {
            log::error!("graphics initialisation failed: {e}");
            self.exit = true;
            p.quit();
        }
    }

    fn should_exit(&self) -> bool {
        self.exit
    }
}

/// Whether dropped items can be written into `dir`.
fn dest_ok(dir: &std::path::Path) -> bool {
    dir.is_dir() && !std::fs::metadata(dir).map(|m| m.permissions().readonly()).unwrap_or(true)
}

/// A menu row's kind and title, to tell whether two menus have the same rows.
fn row_title(m: &ui::menu::MenuItem<Cmd>) -> Option<&str> {
    use ui::menu::MenuItem;
    match m {
        MenuItem::Action { title, .. } | MenuItem::Submenu { title, .. } => Some(title),
        MenuItem::Header(t) => Some(t),
        MenuItem::SelectionPreview { title, .. } => Some(title),
        MenuItem::Separator | MenuItem::Tags { .. } => None,
    }
}

/// Whether dropped files are moved rather than copied. `dragged` is what this process is
/// dragging (empty for another app's drag).
fn drop_moves(dragged: &[PathBuf], dropped: &[PathBuf], own_copy: bool, action: platform::DndActions) -> bool {
    if !dragged.is_empty() && dropped.iter().all(|p| dragged.contains(p)) {
        !own_copy
    } else {
        action.move_ && !action.copy
    }
}

#[cfg(test)]
mod drop_tests {
    use super::drop_moves;
    use platform::DndActions;
    use std::path::PathBuf;

    #[test]
    fn own_drags_move_even_when_the_compositor_says_copy() {
        let files = [PathBuf::from("/a/x")];
        assert!(drop_moves(&files, &files, false, DndActions::COPY));
        assert!(drop_moves(&files, &files, false, DndActions::NONE));
        assert!(!drop_moves(&files, &files, true, DndActions::MOVE));
    }

    #[test]
    fn other_apps_drags_follow_the_negotiated_action() {
        let dropped = [PathBuf::from("/a/x")];
        assert!(!drop_moves(&[], &dropped, false, DndActions::COPY));
        assert!(drop_moves(&[], &dropped, false, DndActions::MOVE));
    }
}
