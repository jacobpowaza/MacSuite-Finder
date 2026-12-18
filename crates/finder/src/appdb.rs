//! The application index (desktop entries + MIME associations), loaded once on a worker thread
//! at startup and shared by every window. Until it is ready, "Open With" lists nothing and
//! opening falls back to `xdg-open`.

use std::path::PathBuf;
use std::sync::OnceLock;

use desktop::apps::{AppDatabase, AppInfo, LaunchOptions};

static DB: OnceLock<AppDatabase> = OnceLock::new();

/// Start loading the index in the background (idempotent). `ready` runs on the worker thread.
pub fn start(ready: impl FnOnce() + Send + 'static) {
    if DB.get().is_some() {
        return;
    }
    let spawned = std::thread::Builder::new().name("app-index".into()).spawn(move || {
        crate::airdrop::detect();
        crate::launch::detect_mail();
        let _ = DB.set(AppDatabase::load_default());
        ready();
    });
    if let Err(e) = spawned {
        log::warn!("cannot start the application index: {e}");
    }
}

pub fn get() -> Option<&'static AppDatabase> {
    DB.get()
}

/// Applications that can open every one of `mimes` (the first one's default first), as
/// (desktop id, display name). Empty while the index is loading.
pub fn open_with_candidates(mimes: &[&str]) -> Vec<(String, String)> {
    let Some(db) = get() else { return Vec::new() };
    let Some(first) = mimes.first() else { return Vec::new() };
    let mut apps: Vec<AppInfo> = db.apps_for_mime(first);
    for m in mimes.iter().skip(1) {
        let ok: Vec<String> = db.apps_for_mime(m).into_iter().map(|a| a.id).collect();
        apps.retain(|a| ok.contains(&a.id));
    }
    apps.into_iter().take(24).map(|a| (a.id, a.name)).collect()
}

/// Launch the application of a desktop file (Applications place). Returns false when the
/// index doesn't know it (the caller falls back to `xdg-open`).
pub fn launch_desktop_file(path: &std::path::Path, failed: impl FnOnce(String) + Send + 'static) -> bool {
    let Some(db) = get() else { return false };
    let Some(app) = db.all_apps().iter().find(|a| a.path == path).cloned() else { return false };
    let name = app.name.clone();
    db.launch_async(app, Vec::new(), LaunchOptions::default(), move |r| {
        if let Err(e) = r {
            failed(format!("“{name}” couldn’t be opened. {}", e.detail.clone().unwrap_or_else(|| e.message.clone())));
        }
    });
    true
}

/// Open `paths` with the application `id` off the UI thread; `failed` gets a user-facing
/// message when it can't be started.
pub fn open_with(id: &str, paths: Vec<PathBuf>, failed: impl FnOnce(String) + Send + 'static) {
    let Some(db) = get() else {
        failed("The list of applications is still loading. Try again in a moment.".into());
        return;
    };
    let Some(app) = db.app(id).cloned() else {
        failed(format!("The application “{id}” can’t be found."));
        return;
    };
    let name = app.name.clone();
    db.launch_async(app, paths, LaunchOptions::default(), move |r| {
        if let Err(e) = r {
            failed(format!("“{name}” couldn’t be opened. {}", e.detail.clone().unwrap_or_else(|| e.message.clone())));
        }
    });
}
