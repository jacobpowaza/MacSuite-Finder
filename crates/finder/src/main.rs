//! MacSuite Finder.

mod airdrop;
mod alert;
mod archives;
mod batch;
mod app;
mod appdb;
mod bars;
mod browser;
mod chrome;
mod commands;
mod fileops;
mod fmt;
mod getinfo;
mod git;
mod icon_overrides;
mod icons;
mod jobs;
mod keymap;
mod launch;
mod menubar;
mod menuhost;
mod model;
mod motion;
mod pane;
mod palette;
mod actions;
mod defaultfm;
mod dirsizes;
mod gosheet;
mod servers;
mod admin;
mod panel;
mod places;
mod prefs;
mod quick;
mod quicklook;
mod script;
mod session;
mod search_ui;
mod settings_ui;
mod sidebar;
mod sym;
mod terminal;
mod thumbs;
mod trashstate;
mod update_ui;
mod updates;
mod usage;
mod tagsheet;
mod viewopts;
mod views;
mod vim;
mod widgets;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Set by a Finder that restarts itself: the new process waits for this pid to exit (see
/// `updates::spawn_restart`).
pub const RESTART_ENV: &str = "MACSUITE_RESTART_AFTER_PID";

/// Launches forwarded from other processes (single instance), delivered to the UI thread.
#[derive(Default)]
pub struct LaunchInbox {
    pub queue: Mutex<Vec<portal::LaunchRequest>>,
    /// `org.freedesktop.FileManager1` calls ("Show in Folder" from other apps).
    pub fm: Mutex<Vec<FmRequest>>,
    pub waker: Mutex<Option<platform::Waker>>,
}

/// A FileManager1 call, with the paths it names.
pub enum FmRequest {
    Folders(Vec<PathBuf>),
    Reveal(Vec<PathBuf>),
    Info(Vec<PathBuf>),
}

impl LaunchInbox {
    fn push_fm(&self, r: FmRequest) {
        if let Ok(mut q) = self.fm.lock() {
            q.push(r);
        }
        if let Ok(w) = self.waker.lock()
            && let Some(w) = w.as_ref()
        {
            w.send(browser::AppMsg::Launch);
        }
    }
}

struct FmForward(Arc<LaunchInbox>);

/// `file://` URIs or absolute paths (callers send either).
fn fm_paths(uris: Vec<String>) -> Vec<PathBuf> {
    uris.into_iter().filter_map(|u| if u.starts_with('/') { Some(PathBuf::from(u)) } else { portal::file_uri_to_path(&u).ok() }).collect()
}

impl portal::FileManagerHandler for FmForward {
    fn show_folders(&self, uris: Vec<String>, _startup_id: String) {
        self.0.push_fm(FmRequest::Folders(fm_paths(uris)));
    }
    fn show_items(&self, uris: Vec<String>, _startup_id: String) {
        self.0.push_fm(FmRequest::Reveal(fm_paths(uris)));
    }
    fn show_item_properties(&self, uris: Vec<String>, _startup_id: String) {
        self.0.push_fm(FmRequest::Info(fm_paths(uris)));
    }
}

static FILE_MANAGER: Mutex<Option<portal::FileManagerHandle>> = Mutex::new(None);

/// Serve (or stop serving) `org.freedesktop.FileManager1`. Connecting runs on a worker thread.
pub fn set_file_manager_service(inbox: &Arc<LaunchInbox>, on: bool) {
    if !on {
        // Dropping the handle releases the name.
        if let Ok(mut g) = FILE_MANAGER.lock() {
            *g = None;
        }
        return;
    }
    if FILE_MANAGER.lock().is_ok_and(|g| g.is_some()) {
        return;
    }
    let inbox = inbox.clone();
    std::thread::Builder::new()
        .name("file-manager1".into())
        .spawn(move || match portal::run_file_manager_service(FmForward(inbox), portal::FileManagerClaim::OptedIn, portal::Bus::Session) {
            Ok(h) => {
                log::info!("FileManager1: {:?}", h.status());
                if let Ok(mut g) = FILE_MANAGER.lock() {
                    *g = Some(h);
                }
            }
            Err(e) => log::warn!("FileManager1 service unavailable: {e}"),
        })
        .ok();
}

struct Forward(Arc<LaunchInbox>);

impl portal::ApplicationHandler for Forward {
    fn launch(&self, request: portal::LaunchRequest, _platform: portal::PlatformData) {
        if let Ok(mut q) = self.0.queue.lock() {
            q.push(request);
        }
        if let Ok(w) = self.0.waker.lock()
            && let Some(w) = w.as_ref()
        {
            w.send(browser::AppMsg::Launch);
        }
    }
}

fn usage() {
    println!(
        "Usage: macsuite-finder [OPTIONS] [FOLDER|FILE]...\n\n\
         Options:\n  \
         --new-window       open a new window even if Finder is already running\n  \
         --dbus-activated   started by D-Bus activation (no window until asked)\n  \
         --standalone       do not use or claim the single-instance D-Bus name\n  \
         --portal-backend   serve the XDG Desktop Portal file chooser (Open/Save panels)\n  \
         -h, --help         show this help\n  \
         -V, --version      print the version"
    );
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let mut paths: Vec<std::ffi::OsString> = Vec::new();
    let mut dbus_activated = false;
    let mut standalone = false;
    let mut new_window = false;
    let mut portal_backend = false;
    for a in std::env::args_os().skip(1) {
        match a.to_str() {
            Some("--dbus-activated") | Some("--gapplication-service") => dbus_activated = true,
            Some("--standalone") => standalone = true,
            Some("--new-window") => new_window = true,
            Some("--portal-backend") => portal_backend = true,
            Some("-h") | Some("--help") => {
                usage();
                return;
            }
            Some("-V") | Some("--version") => {
                println!("macsuite-finder {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            Some(s) if s.starts_with("--") => {
                eprintln!("macsuite-finder: unknown option {s}");
                usage();
                std::process::exit(2);
            }
            _ => paths.push(a),
        }
    }
    updates::wait_for_restart_parent();
    let settings = prefs::Settings::load();
    let inbox = Arc::new(LaunchInbox::default());
    if portal_backend {
        run_portal(settings, inbox);
        return;
    }
    // Single instance: hand our request to a running Finder and exit, like `open` on macOS.
    let _primary = if settings.integration.single_instance && !standalone && std::env::var_os("MACSUITE_SCRIPT").is_none() {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let req = if new_window {
            portal::LaunchRequest::Action { name: "new-window".into(), parameter: None }
        } else if paths.is_empty() {
            portal::LaunchRequest::Activate
        } else {
            portal::LaunchRequest::Open(portal::args_to_uris(&paths, &cwd))
        };
        match portal::SingleInstance::new().app_id(app::APP_ID).acquire(Forward(inbox.clone()), req, portal::PlatformData::from_env()) {
            portal::Instance::Forwarded => return,
            portal::Instance::Primary(h) => Some(h),
            portal::Instance::Standalone(e) => {
                log::info!("single instance unavailable: {e}");
                None
            }
        }
    } else {
        None
    };
    if settings.integration.default_file_manager && std::env::var_os("MACSUITE_SCRIPT").is_none() && (_primary.is_some() || standalone) {
        set_file_manager_service(&inbox, true);
    }
    // `trash:///` (what file-manager launchers pass for the Trash) opens the Trash.
    let start: Vec<PathBuf> = paths
        .iter()
        .filter_map(|p| if p.to_str().is_some_and(app::is_trash_uri) { browser::place_path(&sidebar::Place::Trash) } else { std::fs::canonicalize(p).ok() })
        .collect();
    let open_initial = !dbus_activated || !start.is_empty();
    let r = platform::Platform::run(|p| {
        if let Ok(mut w) = inbox.waker.lock() {
            *w = Some(p.waker());
        }
        app::FinderApp::new(p, settings, inbox.clone(), if open_initial { Some(start) } else { None }, None)
    });
    prefs::drain();
    archives::shutdown();
    if let Err(e) = r {
        eprintln!("macsuite-finder: {e}");
        std::process::exit(1);
    }
}

/// `--portal-backend`: a separate, windowless process that shows Open/Save panels for other
/// applications through xdg-desktop-portal. It stays resident while the portal service needs it
/// and owns no browser windows of its own.
fn run_portal(settings: prefs::Settings, inbox: Arc<LaunchInbox>) {
    let wake_inbox = inbox.clone();
    let (chooser, rx) = portal::ChannelUi::new(move || {
        if let Ok(w) = wake_inbox.waker.lock()
            && let Some(w) = w.as_ref()
        {
            w.send(browser::AppMsg::Chooser);
        }
    });
    // Testing hook: MACSUITE_PORTAL_TEST_NAME serves under a *different* bus name that accepts
    // any caller, so the panels can be driven with gdbus. The real portal name always requires
    // the xdg-desktop-portal frontend as caller.
    let opts = match std::env::var("MACSUITE_PORTAL_TEST_NAME") {
        Ok(name) if !name.is_empty() && name != portal::PORTAL_BUS_NAME => portal::BackendOptions { bus_name: name, require_frontend_caller: false, ..Default::default() },
        _ => portal::BackendOptions::default(),
    };
    let handle = match portal::run_portal_backend_with(chooser, opts) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("macsuite-finder: cannot serve the file chooser portal: {e}");
            std::process::exit(1);
        }
    };
    log::info!("serving the file chooser portal as {}", handle.bus_name());
    let r = platform::Platform::run(|p| {
        if let Ok(mut w) = inbox.waker.lock() {
            *w = Some(p.waker());
        }
        // Events queued before the waker existed.
        p.waker().send(browser::AppMsg::Chooser);
        app::FinderApp::new(p, settings, inbox.clone(), None, Some(rx))
    });
    drop(handle);
    prefs::drain();
    if let Err(e) = r {
        eprintln!("macsuite-finder: {e}");
        std::process::exit(1);
    }
}
