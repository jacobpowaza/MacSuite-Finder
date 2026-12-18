//! Applications and default handlers: the desktop entry index, `mimeapps.list` associations,
//! "Open With", default applications, launching, and the Applications folder.
//!
//! [`AppDatabase::load`] scans every applications directory (blocking filesystem I/O, typically
//! 10–50 ms; run it on a worker thread or use [`AppDatabase::load_async`]). Queries on a loaded
//! database ([`AppDatabase::apps_for_mime`], [`AppDatabase::default_app`], ...) are in-memory and
//! cheap. Methods that write files or start programs are marked as blocking; the `*_async`
//! variants run them on a short-lived thread and report through a callback.

pub mod entry;
pub mod exec;
pub mod launch;
pub mod mimeapps;

use std::collections::{HashMap, HashSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use entry::{AppAction, AppInfo, EntryType};
pub use launch::{LaunchOptions, Terminal, detect_terminal, spawn_detached};

use crate::error::{Error, ErrorKind, Result};
use crate::keyfile::Locale;
use crate::xdg::XdgDirs;
use fsx::mime::{self, MimeDb};

/// The `applications` directories searched for desktop entries, highest priority first.
pub fn application_dirs(xdg: &XdgDirs) -> Vec<PathBuf> {
    xdg.all_data_dirs().into_iter().map(|d| d.join("applications")).collect()
}

/// What opening a file should do, decided by [`AppDatabase::plan_open`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenPlan {
    /// Open these files with this application.
    Launch { app: AppInfo, paths: Vec<PathBuf> },
    /// The file is an executable program or script. Finder never runs it implicitly: ask the
    /// user, then call [`AppDatabase::run_executable`] (Run / Run in Terminal) or open it with
    /// `display_app` (Display), if there is one.
    ConfirmExecutable { path: PathBuf, mime: String, is_script: bool, display_app: Option<AppInfo> },
    /// The file is an application launcher (`.desktop`). Ask before calling
    /// [`AppDatabase::launch_desktop_file`].
    ConfirmDesktopEntry { path: PathBuf, app: AppInfo },
    /// No application is set to open this kind of file ("Choose Application…").
    NoApplication { path: PathBuf, mime: String },
    /// The file could not be examined or the application failed to start.
    Failed { path: PathBuf, error: Error },
}

#[derive(Debug, Clone, Default)]
struct Inner {
    xdg: XdgDirs,
    locale: Locale,
    /// Available, non-hidden entries in priority order.
    apps: Vec<AppInfo>,
    by_id: HashMap<String, usize>,
    /// Unaliased MIME type -> indices of entries listing it in `MimeType`.
    by_mime: HashMap<String, Vec<usize>>,
    assoc: mimeapps::Associations,
}

/// The loaded application index plus MIME associations. Cloning is cheap (shared data).
#[derive(Debug, Clone, Default)]
pub struct AppDatabase {
    inner: Arc<Inner>,
}

/// Executable MIME types that must not be run without asking.
const EXECUTABLE_TYPES: &[&str] = &[
    "application/x-executable",
    "application/x-pie-executable",
    "application/x-sharedlib",
    "application/x-elf",
    "application/x-appimage",
    "application/vnd.appimage",
    "application/x-shellscript",
    "application/x-csh",
    "application/x-perl",
    "application/x-ruby",
    "text/x-python",
    "text/x-python3",
    "application/x-python-bytecode",
];

fn scan_dir(base: &Path, dir: &Path, depth: u32, out: &mut Vec<(String, PathBuf)>) {
    if depth > 8 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let is_dir = std::fs::metadata(&p).map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            scan_dir(base, &p, depth + 1, out);
        } else if let Some(id) = entry::desktop_file_id(base, &p) {
            out.push((id, p));
        }
    }
}

impl AppDatabase {
    /// Scan all applications directories and `mimeapps.list` files. Blocking I/O.
    pub fn load(xdg: &XdgDirs, locale: &Locale) -> AppDatabase {
        let mut apps: Vec<AppInfo> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for base in application_dirs(xdg) {
            let mut files = Vec::new();
            scan_dir(&base, &base, 0, &mut files);
            files.sort();
            for (id, path) in files {
                if seen.contains(&id) {
                    continue;
                }
                let Ok(app) = AppInfo::load(&id, &path, locale) else { continue };
                // The highest-priority valid entry decides, even when it hides the application.
                seen.insert(id);
                if !app.hidden && app.is_available() {
                    apps.push(app);
                }
            }
        }
        Self::from_parts(xdg.clone(), locale.clone(), apps, mimeapps::Associations::load(xdg))
    }

    /// Load from the process environment (`$XDG_*`, `$LANG`). Blocking I/O.
    pub fn load_default() -> AppDatabase {
        Self::load(&XdgDirs::from_env(), &Locale::from_env())
    }

    /// [`AppDatabase::load`] on a worker thread; `done` runs on that thread.
    pub fn load_async(xdg: XdgDirs, locale: Locale, done: impl FnOnce(AppDatabase) + Send + 'static) {
        std::thread::Builder::new().name("app-index".into()).spawn(move || done(AppDatabase::load(&xdg, &locale))).expect("spawn app-index thread");
    }

    /// Build a database from already loaded parts (no I/O). Useful for tests and for callers
    /// that maintain their own index.
    pub fn from_parts(xdg: XdgDirs, locale: Locale, apps: Vec<AppInfo>, assoc: mimeapps::Associations) -> AppDatabase {
        let db = MimeDb::get();
        let mut by_id = HashMap::new();
        let mut by_mime: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, a) in apps.iter().enumerate() {
            by_id.insert(a.id.clone(), i);
            let mut done = HashSet::new();
            for m in &a.mime_types {
                let u = db.unalias(m).to_string();
                if done.insert(u.clone()) {
                    by_mime.entry(u).or_default().push(i);
                }
            }
        }
        AppDatabase { inner: Arc::new(Inner { xdg, locale, apps, by_id, by_mime, assoc }) }
    }

    /// Re-read everything (blocking I/O). Call after the applications directories or
    /// `mimeapps.list` change.
    pub fn reload(&mut self) {
        *self = Self::load(&self.inner.xdg, &self.inner.locale);
    }

    /// Re-read only the `mimeapps.list` files (blocking I/O).
    pub fn reload_associations(&mut self) {
        let i = &self.inner;
        *self = Self::from_parts(i.xdg.clone(), i.locale.clone(), i.apps.clone(), mimeapps::Associations::load(&i.xdg));
    }

    pub fn xdg(&self) -> &XdgDirs {
        &self.inner.xdg
    }

    /// Every available entry (including `NoDisplay` ones), in priority order.
    pub fn all_apps(&self) -> &[AppInfo] {
        &self.inner.apps
    }

    /// The entry with desktop file ID `id`.
    pub fn app(&self, id: &str) -> Option<&AppInfo> {
        self.inner.by_id.get(id).map(|&i| &self.inner.apps[i])
    }

    fn desktops(&self) -> &[String] {
        &self.inner.xdg.current_desktops
    }

    fn usable(&self, a: &AppInfo) -> bool {
        a.entry_type == EntryType::Application && !a.hidden && a.shown_in(self.desktops())
    }

    fn usable_id(&self, id: &str) -> Option<&AppInfo> {
        self.app(id).filter(|a| self.usable(a))
    }

    /// The type itself followed by its ancestors (sub-class-of chain, `text/plain` for text).
    /// `application/octet-stream` is only included for itself.
    fn type_chain(&self, mime: &str) -> Vec<String> {
        let db = MimeDb::get();
        let m = db.unalias(mime).to_string();
        let mut v = db.ancestors(&m);
        v.retain(|t| t != &m && (t != mime::OCTET || m == mime::OCTET));
        v.insert(0, m);
        v
    }

    /// Applications associated with exactly `t` (added associations, then `MimeType`).
    fn associated_exact(&self, t: &str, out: &mut Vec<usize>) {
        let removed = self.inner.assoc.removed(t);
        for id in self.inner.assoc.added(t) {
            if let Some(&i) = self.inner.by_id.get(&id)
                && self.usable(&self.inner.apps[i])
                && !out.contains(&i)
            {
                out.push(i);
            }
        }
        for &i in self.inner.by_mime.get(t).into_iter().flatten() {
            let a = &self.inner.apps[i];
            if self.usable(a) && !removed.contains(&a.id) && !out.contains(&i) {
                out.push(i);
            }
        }
    }

    /// The default application for `mime`, following `mimeapps.list` precedence and falling
    /// back to the most preferred associated application, then to the parent types.
    pub fn default_app(&self, mime: &str) -> Option<AppInfo> {
        for t in self.type_chain(mime) {
            for id in self.inner.assoc.default_candidates(&t) {
                if let Some(a) = self.usable_id(&id) {
                    return Some(a.clone());
                }
            }
            let mut v = Vec::new();
            self.associated_exact(&t, &mut v);
            if let Some(&i) = v.first() {
                return Some(self.inner.apps[i].clone());
            }
        }
        None
    }

    /// Applications that can open `mime`, for "Open With": the default first, then for the type
    /// and each parent type: its defaults, added associations and `MimeType` entries.
    pub fn apps_for_mime(&self, mime: &str) -> Vec<AppInfo> {
        let mut out: Vec<usize> = Vec::new();
        if let Some(d) = self.default_app(mime)
            && let Some(&i) = self.inner.by_id.get(&d.id)
        {
            out.push(i);
        }
        for t in self.type_chain(mime) {
            for id in self.inner.assoc.default_candidates(&t) {
                if let Some(&i) = self.inner.by_id.get(&id)
                    && self.usable(&self.inner.apps[i])
                    && !out.contains(&i)
                {
                    out.push(i);
                }
            }
            self.associated_exact(&t, &mut out);
        }
        out.into_iter().map(|i| self.inner.apps[i].clone()).collect()
    }

    /// Visible applications not associated with `mime` (for "Other…"), sorted by name.
    pub fn other_apps(&self, mime: &str) -> Vec<AppInfo> {
        let assoc: HashSet<String> = self.apps_for_mime(mime).into_iter().map(|a| a.id).collect();
        let mut v: Vec<AppInfo> = self.applications_folder().into_iter().filter(|a| !assoc.contains(&a.id)).collect();
        v.sort_by_key(|a| a.name.to_lowercase());
        v
    }

    /// The "Applications" virtual folder: entries that belong in menus (not `NoDisplay`,
    /// shown in this desktop), sorted by name. Each item's `path` is its desktop file.
    pub fn applications_folder(&self) -> Vec<AppInfo> {
        let mut v: Vec<AppInfo> = self.inner.apps.iter().filter(|a| a.should_show(self.desktops())).cloned().collect();
        v.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id)));
        v
    }

    fn require_app(&self, app_id: &str) -> Result<&AppInfo> {
        self.app(app_id).ok_or_else(|| Error::new(ErrorKind::NotFound, format!("The application “{app_id}” can’t be found.")))
    }

    fn config_write_error(&self, e: std::io::Error) -> Error {
        let p = self.inner.xdg.config_home.join("mimeapps.list");
        Error::new(ErrorKind::Io, "The default application couldn’t be changed.").with_detail(format!("{}: {e}", p.display()))
    }

    /// Make `app_id` the default for `mime` ("Change All…"). Writes
    /// `$XDG_CONFIG_HOME/mimeapps.list` atomically, keeping its other content; a desktop-specific
    /// `$XDG_CONFIG_HOME/$desktop-mimeapps.list` that overrides the default for `mime` is updated
    /// too so the change takes effect. Blocking I/O; the in-memory associations are reloaded.
    pub fn set_default_app(&mut self, mime: &str, app_id: &str) -> Result<()> {
        self.require_app(app_id)?;
        let xdg = self.inner.xdg.clone();
        mimeapps::edit_file(&xdg.config_home.join("mimeapps.list"), |e| e.set_default(mime, app_id)).map_err(|e| self.config_write_error(e))?;
        for d in &xdg.current_desktops {
            let p = xdg.config_home.join(format!("{}-mimeapps.list", d.to_lowercase()));
            if let Some(l) = mimeapps::MimeAppsList::load(&p)
                && l.defaults.contains_key(mime)
            {
                mimeapps::edit_file(&p, |e| e.set_default(mime, app_id)).map_err(|e| self.config_write_error(e))?;
            }
        }
        self.reload_associations();
        Ok(())
    }

    /// Associate `app_id` with `mime` without making it the default. Blocking I/O.
    pub fn add_association(&mut self, mime: &str, app_id: &str) -> Result<()> {
        self.require_app(app_id)?;
        let p = self.inner.xdg.config_home.join("mimeapps.list");
        mimeapps::edit_file(&p, |e| e.add_association(mime, app_id)).map_err(|e| self.config_write_error(e))?;
        self.reload_associations();
        Ok(())
    }

    /// Stop offering `app_id` for `mime` (`[Removed Associations]`). Blocking I/O.
    pub fn remove_association(&mut self, mime: &str, app_id: &str) -> Result<()> {
        let p = self.inner.xdg.config_home.join("mimeapps.list");
        mimeapps::edit_file(&p, |e| e.remove_association(mime, app_id)).map_err(|e| self.config_write_error(e))?;
        self.reload_associations();
        Ok(())
    }

    /// Decide how to open each path (blocking: stats files and may sniff their content).
    /// Consecutive or repeated files for the same application are grouped into one
    /// [`OpenPlan::Launch`].
    pub fn plan_open(&self, paths: &[PathBuf]) -> Vec<OpenPlan> {
        let db = MimeDb::get();
        let mut plans: Vec<OpenPlan> = Vec::new();
        for path in paths {
            let meta = match std::fs::metadata(path) {
                Ok(m) => m,
                Err(e) => {
                    plans.push(OpenPlan::Failed { path: path.clone(), error: Error::io(&e, path) });
                    continue;
                }
            };
            let name = crate::uri::display_name(path);
            let mime = if meta.is_dir() { mime::DIRECTORY.to_string() } else { db.detect(path, &name, meta.len()) };
            if meta.is_file() && db.is_subclass(&mime, "application/x-desktop") {
                match AppInfo::load(&name, path, &self.inner.locale) {
                    Ok(app) if app.entry_type == EntryType::Application || app.entry_type == EntryType::Link => {
                        plans.push(OpenPlan::ConfirmDesktopEntry { path: path.clone(), app });
                        continue;
                    }
                    _ => {}
                }
            }
            if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
                let is_text = db.is_subclass(&mime, mime::TEXT);
                let listed = EXECUTABLE_TYPES.iter().any(|t| db.is_subclass(&mime, t));
                if listed || (is_text && has_shebang(path)) {
                    let display_app = if is_text { self.default_app(&mime) } else { None };
                    plans.push(OpenPlan::ConfirmExecutable { path: path.clone(), mime, is_script: is_text, display_app });
                    continue;
                }
            }
            match self.default_app(&mime) {
                Some(app) => {
                    if let Some(OpenPlan::Launch { paths, .. }) = plans.iter_mut().find(|p| matches!(p, OpenPlan::Launch { app: a, .. } if a.id == app.id)) {
                        paths.push(path.clone());
                    } else {
                        plans.push(OpenPlan::Launch { app, paths: vec![path.clone()] });
                    }
                }
                None => plans.push(OpenPlan::NoApplication { path: path.clone(), mime }),
            }
        }
        plans
    }

    /// Open files with their default applications. Executables and launchers are never run:
    /// they come back as `Confirm*` plans, together with `NoApplication` and `Failed` entries
    /// (including applications that failed to start) for the UI to handle. Blocking.
    pub fn open_with_default(&self, paths: &[PathBuf], opts: &LaunchOptions) -> Vec<OpenPlan> {
        let mut rest = Vec::new();
        for plan in self.plan_open(paths) {
            match plan {
                OpenPlan::Launch { app, paths } => {
                    if let Err(error) = self.launch(&app, &paths, opts) {
                        let path = paths.first().cloned().unwrap_or_default();
                        rest.push(OpenPlan::Failed { path, error });
                    }
                }
                other => rest.push(other),
            }
        }
        rest
    }

    /// [`AppDatabase::open_with_default`] on a worker thread.
    pub fn open_with_default_async(&self, paths: Vec<PathBuf>, opts: LaunchOptions, done: impl FnOnce(Vec<OpenPlan>) + Send + 'static) {
        let db = self.clone();
        std::thread::Builder::new().name("open".into()).spawn(move || done(db.open_with_default(&paths, &opts))).expect("spawn open thread");
    }

    /// Launch `app` with local files (see [`launch::launch`]). `Type=Link` entries open their
    /// URL with its default handler. Blocking.
    pub fn launch(&self, app: &AppInfo, paths: &[PathBuf], opts: &LaunchOptions) -> Result<()> {
        let uris: Vec<String> = paths.iter().map(|p| crate::uri::path_to_uri(p)).collect();
        self.launch_uris(app, &uris, opts)
    }

    /// Launch `app` with URIs (local `file://` or remote). Blocking.
    pub fn launch_uris(&self, app: &AppInfo, uris: &[String], opts: &LaunchOptions) -> Result<()> {
        if app.entry_type == EntryType::Link {
            let url = app.url.as_deref().ok_or_else(|| Error::new(ErrorKind::Launch, format!("The link “{}” has no destination.", app.name)))?;
            return self.open_uri(url, opts);
        }
        launch::launch(app, uris, opts, self.desktops())
    }

    /// [`AppDatabase::launch`] on a worker thread.
    pub fn launch_async(&self, app: AppInfo, paths: Vec<PathBuf>, opts: LaunchOptions, done: impl FnOnce(Result<()>) + Send + 'static) {
        let db = self.clone();
        std::thread::Builder::new().name("launch".into()).spawn(move || done(db.launch(&app, &paths, &opts))).expect("spawn launch thread");
    }

    /// Open a URI with its default handler: local files by MIME type, other schemes through
    /// `x-scheme-handler/<scheme>`. Blocking.
    pub fn open_uri(&self, uri: &str, opts: &LaunchOptions) -> Result<()> {
        if let Some(p) = crate::uri::uri_to_path(uri) {
            return match self.open_with_default(&[p], opts).into_iter().next() {
                None => Ok(()),
                Some(OpenPlan::Failed { error, .. }) => Err(error),
                Some(OpenPlan::NoApplication { path, .. }) => Err(no_app_error(&path)),
                Some(_) => Err(Error::new(ErrorKind::Launch, "The item is a program; opening it needs confirmation.")),
            };
        }
        let scheme = crate::uri::scheme(uri).ok_or_else(|| Error::new(ErrorKind::Launch, format!("“{uri}” isn’t a valid address.")))?;
        let app = self
            .default_app(&format!("x-scheme-handler/{scheme}"))
            .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("There is no application set to open “{scheme}:” addresses.")))?;
        launch::launch(&app, &[uri.to_string()], opts, self.desktops())
    }

    /// Run an executable file after the user confirmed it, optionally inside a terminal. Its
    /// working directory is the folder containing it. Blocking.
    pub fn run_executable(&self, path: &Path, in_terminal: bool, opts: &LaunchOptions) -> Result<()> {
        let name = crate::uri::display_name(path);
        let fail = |d: String| Error::new(ErrorKind::Launch, format!("The program “{name}” can’t be run.")).with_detail(d);
        let mut argv = vec![crate::xdg::absolute_normalized(path).to_string_lossy().into_owned()];
        if in_terminal {
            let t = detect_terminal(self.desktops()).ok_or_else(|| fail("no terminal application was found".into()))?;
            argv = t.wrap(&argv);
        }
        let cwd = path.parent().map(Path::to_path_buf).or_else(|| opts.working_dir.clone());
        let mut env = opts.env.clone();
        if let Some(t) = &opts.activation_token {
            env.push(("XDG_ACTIVATION_TOKEN".into(), t.clone()));
            env.push(("DESKTOP_STARTUP_ID".into(), t.clone()));
        }
        spawn_detached(&argv, cwd.as_deref(), &env).map_err(|e| fail(e.to_string()))
    }

    /// Launch the application described by a `.desktop` file after the user confirmed it.
    /// Blocking.
    pub fn launch_desktop_file(&self, path: &Path, opts: &LaunchOptions) -> Result<()> {
        let app = AppInfo::load(&crate::uri::display_name(path), path, &self.inner.locale)?;
        self.launch_uris(&app, &[], opts)
    }
}

fn no_app_error(path: &Path) -> Error {
    Error::new(ErrorKind::NotFound, format!("There is no application set to open the document “{}”.", crate::uri::display_name(path)))
}

fn has_shebang(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 2];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut b)).is_ok() && &b == b"#!"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    fn app(exec: &str, name: &str, mimes: &str, extra: &str) -> String {
        format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nMimeType={mimes}\n{extra}")
    }

    /// A self-contained environment: applications in data home and a system dir.
    fn env() -> (tempfile::TempDir, XdgDirs) {
        let t = tempfile::tempdir().unwrap();
        let x = XdgDirs::rooted_at(t.path());
        let sys = x.data_dirs[0].join("applications");
        let user = x.data_home.join("applications");
        write(&sys.join("sh-viewer.desktop"), &app("sh %f", "Viewer", "image/png;image/jpeg;", ""));
        write(&sys.join("editor.desktop"), &app("sh %F", "Editor", "text/plain;", ""));
        write(&sys.join("pyide.desktop"), &app("sh %F", "Py IDE", "text/x-python;", ""));
        write(&sys.join("hidden-in-user.desktop"), &app("sh", "Masked", "image/png;", ""));
        write(&sys.join("kde/painter.desktop"), &app("sh", "Painter", "image/png;", "OnlyShowIn=KDE;\n"));
        write(&sys.join("nodisplay.desktop"), &app("sh %u", "Helper", "image/png;", "NoDisplay=true\n"));
        write(&sys.join("missing.desktop"), &app("definitely-not-installed-xyz %f", "Missing", "image/png;", ""));
        write(&sys.join("tryexec.desktop"), &app("sh %f", "TryExec", "image/png;", "TryExec=definitely-not-installed-xyz\n"));
        write(&sys.join("broken.desktop"), "[Desktop Entry]\nName=Broken\n");
        write(&user.join("hidden-in-user.desktop"), "[Desktop Entry]\nHidden=true\n");
        write(&user.join("editor.desktop"), &app("sh %F", "My Editor", "text/plain;", ""));
        (t, x)
    }

    #[test]
    fn index_and_lookup() {
        let (_t, x) = env();
        let db = AppDatabase::load(&x, &Locale::default());
        let ids: Vec<&str> = db.all_apps().iter().map(|a| a.id.as_str()).collect();
        assert!(ids.contains(&"kde-painter.desktop"));
        assert!(!ids.contains(&"hidden-in-user.desktop"), "Hidden in a higher dir masks the app");
        assert!(!ids.contains(&"missing.desktop"), "Exec program not installed");
        assert!(!ids.contains(&"tryexec.desktop"));
        assert!(!ids.contains(&"broken.desktop"));
        assert_eq!(db.app("editor.desktop").unwrap().name, "My Editor", "data home wins");

        // Painter is OnlyShowIn=KDE and the test desktop is unset.
        let png: Vec<String> = db.apps_for_mime("image/png").into_iter().map(|a| a.id).collect();
        assert_eq!(png, vec!["nodisplay.desktop", "sh-viewer.desktop"]);
        let folder: Vec<String> = db.applications_folder().into_iter().map(|a| a.name).collect();
        assert_eq!(folder, vec!["My Editor", "Py IDE", "Viewer"]);
        assert!(db.other_apps("image/png").iter().all(|a| a.id != "sh-viewer.desktop"));
    }

    #[test]
    fn defaults_and_subclass_fallback() {
        let (_t, x) = env();
        let mut db = AppDatabase::load(&x, &Locale::default());
        // No mimeapps.list: the first associated app.
        assert_eq!(db.default_app("image/png").unwrap().id, "nodisplay.desktop");
        db.set_default_app("image/png", "sh-viewer.desktop").unwrap();
        assert_eq!(db.default_app("image/png").unwrap().id, "sh-viewer.desktop");
        assert_eq!(db.apps_for_mime("image/png")[0].id, "sh-viewer.desktop");
        let written = std::fs::read_to_string(x.config_home.join("mimeapps.list")).unwrap();
        assert!(written.contains("[Default Applications]\nimage/png=sh-viewer.desktop;"));
        assert!(db.set_default_app("image/png", "nope.desktop").is_err());

        // Python is a subclass of text/plain (when shared-mime-info is installed): the IDE
        // comes first, the text editor is offered as a fallback.
        if MimeDb::get().is_subclass("text/x-python", "text/plain") {
            let py: Vec<String> = db.apps_for_mime("text/x-python").into_iter().map(|a| a.id).collect();
            assert_eq!(py, vec!["pyide.desktop", "editor.desktop"]);
        }
        // Removing an association hides it.
        db.remove_association("image/png", "nodisplay.desktop").unwrap();
        assert!(db.apps_for_mime("image/png").iter().all(|a| a.id != "nodisplay.desktop"));
        db.add_association("image/png", "editor.desktop").unwrap();
        assert!(db.apps_for_mime("image/png").iter().any(|a| a.id == "editor.desktop"));
    }

    #[test]
    fn desktop_specific_override_updated() {
        let (_t, mut x) = env();
        x.current_desktops = vec!["Hyprland".into()];
        write(&x.config_home.join("hyprland-mimeapps.list"), "[Default Applications]\nimage/png=nodisplay.desktop;\n");
        let mut db = AppDatabase::load(&x, &Locale::default());
        assert_eq!(db.default_app("image/png").unwrap().id, "nodisplay.desktop");
        db.set_default_app("image/png", "sh-viewer.desktop").unwrap();
        assert_eq!(db.default_app("image/png").unwrap().id, "sh-viewer.desktop");
    }

    #[test]
    fn plans_never_run_executables() {
        let (t, x) = env();
        let db = AppDatabase::load(&x, &Locale::default());
        let dir = t.path().join("files");
        let script = dir.join("run-me");
        write(&script, "#!/bin/sh\necho hi\n");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let launcher = dir.join("thing.desktop");
        write(&launcher, &app("sh", "Thing", "", ""));
        let text = dir.join("notes.txt");
        write(&text, "hello");
        let text2 = dir.join("more.txt");
        write(&text2, "hello");
        let plans = db.plan_open(&[script.clone(), launcher.clone(), text.clone(), dir.join("gone.txt"), text2.clone()]);
        assert!(matches!(&plans[0], OpenPlan::ConfirmExecutable { is_script: true, .. }));
        assert!(matches!(&plans[1], OpenPlan::ConfirmDesktopEntry { app, .. } if app.name == "Thing"));
        match &plans[2] {
            OpenPlan::Launch { app, paths } => {
                assert_eq!(app.id, "editor.desktop");
                assert_eq!(paths, &vec![text, text2]);
            }
            p => panic!("unexpected {p:?}"),
        }
        assert!(matches!(&plans[3], OpenPlan::Failed { error, .. } if error.kind == ErrorKind::NotFound));
        assert_eq!(plans.len(), 4);
    }

    #[test]
    fn launches_detached() {
        let t = tempfile::tempdir().unwrap();
        let marker = t.path().join("launched");
        let a = AppInfo::parse(
            "t.desktop",
            &t.path().join("t.desktop"),
            &format!("[Desktop Entry]\nType=Application\nName=T\nExec=sh -c 'echo \"$1\" > {}' sh %f\n", marker.display()),
            &Locale::default(),
        )
        .unwrap();
        let db = AppDatabase::from_parts(XdgDirs::rooted_at(t.path()), Locale::default(), vec![a.clone()], Default::default());
        db.launch(&a, &[PathBuf::from("/tmp/some file")], &LaunchOptions::default()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline && std::fs::read_to_string(&marker).map(|s| s.is_empty()).unwrap_or(true) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "/tmp/some file\n");

        let bad = AppInfo { exec: Some("definitely-not-installed-xyz".into()), ..a };
        let e = db.launch(&bad, &[], &LaunchOptions::default()).unwrap_err();
        assert_eq!(e.kind, ErrorKind::Launch);
        assert!(e.message.contains("“T”"));
        assert!(spawn_detached(&["/nonexistent/binary".into()], None, &[]).is_err());
    }
}
