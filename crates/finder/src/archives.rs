//! Read-only archive navigation. Archive contents never represent writable paths.
use fsx::JobSpec;
use std::path::PathBuf;

pub struct Archive {
    pub path: PathBuf,
    tree: fsx::ArchiveTree,
    listing: Option<fsx::ListHandle>,
    generation: u64,
}

#[derive(Clone)]
pub struct Extraction {
    archive: PathBuf,
    entries: Vec<PathBuf>,
    dest_dir: PathBuf,
    whole_archive: bool,
}

impl Extraction {
    // Never retain a submitted password on the job list.
    pub fn from_job(job: &JobSpec) -> Option<Self> {
        match job {
            JobSpec::ExtractEntries {
                archive,
                entries,
                dest_dir,
                ..
            } => Some(Self {
                archive: archive.clone(),
                entries: entries.clone(),
                dest_dir: dest_dir.clone(),
                whole_archive: false,
            }),
            JobSpec::ExtractAll { archive, dest_dir, .. } => Some(Self {
                archive: archive.clone(),
                entries: Vec::new(),
                dest_dir: dest_dir.clone(),
                whole_archive: true,
            }),
            JobSpec::Extract { archive, dest_dir } => Some(Self {
                archive: archive.clone(),
                entries: Vec::new(),
                dest_dir: dest_dir
                    .clone()
                    .or_else(|| archive.parent().map(PathBuf::from))?,
                whole_archive: true,
            }),
            _ => None,
        }
    }
}

use crate::browser::{AlertKind, AppAction, AppMsg, BrowserWindow};
use crate::commands::Cmd;
use crate::model::{Folder, display_name};
use crate::widgets;
use fsx::{ErrorCode, FsError, ListEvent};
use gfx::{FontSpec, Rect, TextOpts, Truncate, pt, rect};
use platform::{Waker, WindowId};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use ui::{Id, TextEdit, Ui, menu::MenuItem};

pub fn browsable(entry: &fsx::Entry) -> bool {
    entry.kind == fsx::FileKind::File
        && (fsx::is_browsable_mime(&entry.mime) || fsx::archive::browsable_name(&entry.path))
}

/// Block commands on synthetic paths both when building menus and on invocation.
pub fn blocked(cmd: &Cmd) -> bool {
    use Cmd::*;
    matches!(
        cmd,
        Rename
            | Compress
            | ExpandArchive
            | MoveToTrash
            | DeleteImmediately
            | Cut
            | Paste
            | PasteMove
            | MakeAlias
            | Duplicate
            | NewFolder
            | NewFolderWithSelection
            | ToggleTag(_)
            | EditTags
            | Share(_)
            | OpenWith(_)
            | GetInfo
            | AddToSidebar
            | OpenTerminalHere
            | QuickAction(_)
            | MoveToOtherPane
            | OpenInNewWindow
            | ShowDiskUsage
    )
}

pub fn menu(items: &mut Vec<MenuItem<Cmd>>, extract: bool, expand: bool) {
    let at = items
        .iter()
        .position(|i| matches!(i, MenuItem::Separator))
        .unwrap_or(items.len());
    if extract {
        items.retain(|i| !matches!(i, MenuItem::Tags { .. }));
        for item in items.iter_mut() {
            match item {
                MenuItem::Action { cmd, enabled, .. } if blocked(cmd) => *enabled = false,
                MenuItem::Submenu { title, enabled, .. } if title == "Open With" => {
                    *enabled = false
                }
                _ => {}
            }
        }
        items.insert(
            at.min(items.len()),
            MenuItem::action("Extract", Cmd::ExtractArchive).with_symbol("archivebox"),
        );
    } else if expand {
        items.insert(
            at,
            MenuItem::action("Expand", Cmd::ExpandArchive).with_symbol("archivebox"),
        );
    }
}

impl Archive {
    pub fn start(
        path: PathBuf,
        win: WindowId,
        generation: u64,
        waker: Waker,
        password: Option<String>,
    ) -> Self {
        let listing = fsx::archive::list_with_password(&path, password, move |event| {
            waker.send(AppMsg::Archive {
                win,
                generation,
                event,
            });
        });
        Self {
            path,
            tree: fsx::ArchiveTree::new(),
            listing: Some(listing),
            generation,
        }
    }

    /// Feed just the children touched by this batch. Deeper files can introduce
    /// intermediate directories even when the format has no directory records.
    pub fn fill(&self, folder: &mut Folder, changed: Option<&[PathBuf]>) {
        let Ok(dir) = folder.path.strip_prefix(&self.path) else {
            return;
        };
        let nodes = if let Some(changed) = changed {
            let mut seen = ahash::AHashSet::new();
            changed
                .iter()
                .filter_map(|p| {
                    let child = dir.join(p.strip_prefix(dir).ok()?.iter().next()?);
                    if !seen.insert(child.clone()) {
                        return None;
                    }
                    self.tree.node(&child)
                })
                .collect()
        } else {
            self.tree.children(dir).unwrap_or_default()
        };
        let entries = nodes
            .into_iter()
            .map(|node| {
                let e = node.to_entry(&self.path);
                if node.entry.encrypted {
                    folder.locked.insert(e.name.clone());
                } else {
                    folder.locked.remove(&e.name);
                }
                e
            })
            .collect();
        folder.apply(fsx::DirEvent::Batch {
            generation: folder.generation,
            entries,
        });
        folder.loading = self.listing.is_some();
    }
}

pub fn password_error(e: &FsError) -> bool {
    matches!(
        e.code,
        ErrorCode::PasswordRequired | ErrorCode::WrongPassword
    )
}

pub enum Retry {
    List(u64),
    Extract(Extraction),
    Cache(Request),
}

pub struct Password {
    retry: Retry,
    message: String,
    edit: TextEdit,
    opened: bool,
}

impl Password {
    pub fn new(retry: Retry, e: &FsError) -> Self {
        Self {
            retry,
            message: e.message.clone(),
            edit: TextEdit::password(),
            opened: false,
        }
    }

    fn draw(&mut self, ui: &mut Ui, win: Rect) -> Option<bool> {
        let id = Id::new("archive-pw");
        let t = ui.theme.clone();
        let p = crate::batch::sheet_frame(ui, win, id, 395.0, 176.0);
        let label = ui.layout(
            &self.message,
            FontSpec::medium(13.0),
            TextOpts {
                max_width: Some(p.w - 40.0),
                max_lines: 3,
                truncate: Truncate::Middle,
                align: gfx::Align::Left,
            },
        );
        ui.text(&label, pt(p.x + 20.0, p.y + 18.0), t.label);
        let response = if self.opened {
            self.edit.handle_keys(ui)
        } else {
            Default::default()
        };
        self.opened = true;
        widgets::text_field(
            ui,
            id.with("password"),
            rect(p.x + 20.0, p.y + 74.0, p.w - 40.0, 26.0),
            &mut self.edit,
            true,
            "Password",
        );
        let cancel = widgets::button(
            ui,
            id.with("cancel"),
            rect(p.right() - 209.0, p.bottom() - 47.0, 90.0, 28.0),
            "Cancel",
            false,
            true,
        );
        let enabled = !self.edit.text.is_empty();
        let submit = widgets::button(
            ui,
            id.with("submit"),
            rect(p.right() - 111.0, p.bottom() - 47.0, 91.0, 28.0),
            "Continue",
            true,
            enabled,
        );
        ui.pop_opacity();
        if cancel || response.cancelled {
            Some(false)
        } else if enabled && (submit || response.submitted) {
            Some(true)
        } else {
            None
        }
    }
}

impl BrowserWindow {
    pub fn archive_event(&mut self, generation: u64, event: ListEvent) {
        let Some((pane, _)) = self.all_panes_mut().into_iter().find(|(p, _)| {
            p.archive
                .as_ref()
                .is_some_and(|a| a.generation == generation)
        }) else {
            return;
        };
        let Some(a) = pane.archive.as_mut() else {
            return;
        };
        match event {
            ListEvent::Entries(entries) => {
                let changed: Vec<_> = entries.iter().map(|e| e.path.clone()).collect();
                a.tree.extend(entries);
                a.fill(&mut pane.folder, Some(&changed));
                for c in &mut pane.columns.cols {
                    a.fill(&mut c.folder, Some(&changed));
                }
            }
            ListEvent::Finished(result) => {
                a.listing = None;
                pane.folder.loading = false;
                for c in &mut pane.columns.cols {
                    c.folder.loading = false;
                }
                match result {
                    Err(e) => {
                        let prompt =
                            password_error(&e).then(|| Password::new(Retry::List(generation), &e));
                        pane.folder.error = Some(e);
                        if let Some(p) = prompt {
                            self.archive_prompts.push_back(p);
                        }
                    }
                    Ok(summary) if summary.rejected > 0 && self.alert.is_none() => {
                        self.alert = Some(
                            crate::alert::Alert::new(
                                AlertKind::Info,
                                "Some items couldn’t be displayed.",
                                format!(
                                    "The archive contains {} unsafe or unreadable paths.",
                                    summary.rejected
                                ),
                            )
                            .caution(),
                        );
                    }
                    _ => {}
                }
            }
        }
    }

    pub fn archive_password(&mut self, ui: &mut Ui, win: Rect) {
        let Some(submit) = self
            .archive_prompts
            .front_mut()
            .and_then(|p| p.draw(ui, win))
        else {
            return;
        };
        ui.redraw_in(0.0);
        let Some(mut p) = self.archive_prompts.pop_front() else {
            return;
        };
        if !submit {
            return;
        }
        let password = Some(std::mem::take(&mut p.edit.text));
        match p.retry {
            Retry::List(generation) => {
                let win = self.id;
                let waker = self.waker.clone();
                if let Some((pane, _)) = self.all_panes_mut().into_iter().find(|(p, _)| {
                    p.archive
                        .as_ref()
                        .is_some_and(|a| a.generation == generation)
                }) && let Some(a) = pane.archive.as_mut()
                {
                    pane.folder.loading = true;
                    pane.folder.error = None;
                    *a = Archive::start(a.path.clone(), win, generation, waker, password);
                }
            }
            Retry::Extract(x) => self.actions.push(AppAction::Job(if x.whole_archive {
                JobSpec::ExtractAll { archive: x.archive, dest_dir: x.dest_dir, password }
            } else {
                JobSpec::ExtractEntries {
                    archive: x.archive,
                    entries: x.entries,
                    dest_dir: x.dest_dir,
                    password,
                }
            })),
            Retry::Cache(r) => r.start(self.waker.clone(), password),
        }
    }

    pub fn archive_extract(&self, dest: Option<PathBuf>) -> Option<AppAction> {
        let archive = self.pane.archive.as_ref()?.path.clone();
        let dest_dir = dest.or_else(|| archive.parent().map(PathBuf::from))?;
        let entries = self
            .selected_owned()
            .iter()
            .map(|e| e.path.strip_prefix(&archive).ok().map(PathBuf::from))
            .collect::<Option<Vec<_>>>()?;
        let job = if entries.is_empty() {
            JobSpec::ExtractAll { archive, dest_dir, password: None }
        } else {
            JobSpec::ExtractEntries {
                archive,
                entries,
                dest_dir,
                password: None,
            }
        };
        Some(AppAction::Job(job))
    }

    /// Dragging items out of an archive: the drag starts at once (DESIGN-POWER-FEATURES §3).
    pub fn archive_drag(&self, paths: &[PathBuf]) -> Option<AppAction> {
        let a = self.pane.archive.as_ref()?;
        let entries = paths
            .iter()
            .map(|p| p.strip_prefix(&a.path).ok().map(PathBuf::from))
            .collect::<Option<Vec<_>>>()?;
        (!entries.is_empty()).then(|| AppAction::ArchiveDrag {
            archive: a.path.clone(),
            entries,
        })
    }

    pub fn archive_cache(&self, purpose: Purpose, paths: Vec<PathBuf>) {
        let Some(a) = self.pane.archive.as_ref() else {
            return;
        };
        if paths.is_empty() {
            return;
        }
        let Some(entries) = paths
            .iter()
            .map(|p| p.strip_prefix(&a.path).ok().map(PathBuf::from))
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        let r = Request {
            win: self.id,
            generation: self.pane.folder.generation,
            archive: a.path.clone(),
            entries,
            purpose,
        };
        r.start(self.waker.clone(), None);
    }

    pub fn archive_cached(
        &mut self,
        r: Request,
        result: Result<Vec<fsx::Entry>, FsError>,
    ) -> Option<AppAction> {
        if self.pane.folder.generation != r.generation {
            return None;
        }
        match result {
            Err(e) if password_error(&e) => self
                .archive_prompts
                .push_back(Password::new(Retry::Cache(r), &e)),
            Err(e) => {
                self.alert = Some(
                    crate::alert::Alert::new(
                        AlertKind::Info,
                        "The item couldn’t be extracted.",
                        e.message,
                    )
                    .caution(),
                )
            }
            Ok(files) => match r.purpose {
                Purpose::Preview => return Some(AppAction::QuickLook(files, 0)),
                Purpose::Open => {
                    for e in files {
                        // Avoid auto-launching desktop files and executable content from an archive.
                        if e.is_symlink
                            || e.mode & 0o111 != 0
                            || e.name.to_lowercase().ends_with(".desktop")
                        {
                            self.alert = Some(
                                crate::alert::Alert::new(
                                    AlertKind::Info,
                                    format!(
                                        "Extract “{}” before opening it.",
                                        display_name(&e.path)
                                    ),
                                    "You can use Quick Look to preview this item.",
                                )
                                .caution(),
                            );
                        } else {
                            crate::launch::open_path(&e.path);
                        }
                    }
                }
                Purpose::Copy => {
                    return Some(AppAction::Clipboard(crate::browser::clipboard_files(
                        &files.iter().collect::<Vec<_>>(),
                        false,
                    )));
                }
            },
        }
        None
    }
}

pub enum Purpose {
    Open,
    Preview,
    Copy,
}
pub struct Request {
    pub win: WindowId,
    generation: u64,
    archive: PathBuf,
    entries: Vec<PathBuf>,
    purpose: Purpose,
}

static CACHE: Mutex<Option<fsx::archive::PreviewCache>> = Mutex::new(None);
static WORKERS: Mutex<Vec<std::thread::JoinHandle<()>>> = Mutex::new(Vec::new());
static STOP: std::sync::OnceLock<Arc<AtomicBool>> = std::sync::OnceLock::new();

impl Request {
    fn start(self, waker: Waker, password: Option<String>) {
        let win = self.win;
        let on_fail = waker.clone();
        let cancelled = STOP.get_or_init(Default::default).clone();
        let result = std::thread::Builder::new()
            .name("archive-preview".into())
            .spawn(move || {
                let result = (|| {
                    let mut cache = CACHE.lock().unwrap_or_else(|p| p.into_inner());
                    if cache.is_none() {
                        *cache = Some(
                            fsx::archive::PreviewCache::new()
                                .map_err(|e| FsError::from_io(&e, &self.archive))?,
                        );
                    }
                    let cache = cache.as_ref().expect("set above");
                    self.entries
                        .iter()
                        .map(|inner| {
                            let path = cache.extract(
                                &self.archive,
                                inner,
                                password.as_deref(),
                                Some(cancelled.clone()),
                            )?;
                            fsx::Entry::from_path(&path).map_err(|e| FsError::from_io(&e, &path))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })();
                waker.send(AppMsg::ArchiveCached(self, result));
            });
        match result {
            Ok(worker) => {
                let mut workers = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
                workers.retain(|w| !w.is_finished());
                workers.push(worker);
            }
            Err(e) => on_fail.send(AppMsg::Alert {
                win,
                title: "The item couldn’t be extracted.".into(),
                message: e.to_string(),
            }),
        }
    }
}

/// Items dragged out of an archive.
///
/// The drag can't wait for an extraction, and the platform needs the dragged data (file URIs)
/// when the drag starts. So the drag carries paths in a private staging folder of this
/// instance (`archive/.drag-<pid>-<n>/`, mode 0700) and a worker extracts the items there in
/// the background; each item is extracted elsewhere and renamed into place, so another app
/// sees a complete item or none. A drop inside this app never uses the staged copies: it runs
/// an `ExtractEntries` job (progress, conflicts, password prompt, undo) and the staging stops.
pub struct DragStage {
    pub archive: PathBuf,
    /// Paths inside the archive, and where each is staged (same order).
    pub entries: Vec<PathBuf>,
    pub staged: Vec<PathBuf>,
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
    worker: std::thread::ThreadId,
}

/// Cancel flags of running drag stagers (set on exit).
static STAGES: Mutex<Vec<std::sync::Weak<AtomicBool>>> = Mutex::new(Vec::new());
static DRAG_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn drag_prefix() -> String {
    format!(".drag-{}-", std::process::id())
}

impl DragStage {
    /// Create the staging folder and start extracting (a few cheap syscalls on this thread).
    pub fn start(archive: PathBuf, entries: Vec<PathBuf>) -> std::io::Result<DragStage> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let root = fsx::archive::archive_cache_dir();
        std::fs::DirBuilder::new().mode(0o700).recursive(true).create(&root)?;
        let m = std::fs::symlink_metadata(&root)?;
        // SAFETY: geteuid takes no arguments and has no preconditions.
        if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "The archive cache is not private."));
        }
        let n = DRAG_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = root.join(format!("{}{n}", drag_prefix()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        // Items keep their own names (other apps show and copy them by name); two items with
        // the same name (from different folders) get a numbered subfolder each.
        let mut seen = ahash::AHashSet::new();
        let staged: Vec<PathBuf> = entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let name = e.file_name().unwrap_or(e.as_os_str()).to_os_string();
                if seen.insert(name.clone()) { dir.join(&name) } else { dir.join(i.to_string()).join(&name) }
            })
            .collect();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = STOP.get_or_init(Default::default).clone();
        let job = (archive.clone(), entries.clone(), staged.clone(), cancel.clone());
        let worker = std::thread::Builder::new().name("archive-drag".into()).spawn(move || {
            let (archive, entries, staged, cancel) = job;
            let cancelled = || cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed);
            let cache = match fsx::archive::PreviewCache::new() {
                Ok(c) => c,
                Err(e) => return log::warn!("Cannot stage dragged archive items: {e}"),
            };
            for (inner, to) in entries.iter().zip(&staged) {
                if cancelled() {
                    break;
                }
                match cache.extract(&archive, inner, None, Some(cancel.clone())) {
                    Ok(got) => {
                        if let Some(parent) = to.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if let Err(e) = std::fs::rename(&got, to) {
                            log::warn!("Cannot stage {}: {e}", to.display());
                        }
                    }
                    Err(e) => log::warn!("Cannot stage {}: {}", inner.display(), e.message),
                }
            }
            drop(cache);
        })?;
        let id = worker.thread().id();
        push_worker(worker);
        let mut stages = STAGES.lock().unwrap_or_else(|e| e.into_inner());
        stages.retain(|s| s.strong_count() > 0);
        stages.push(Arc::downgrade(&cancel));
        drop(stages);
        Ok(DragStage { archive, entries, staged, dir, cancel, worker: id })
    }

    /// The archive paths of `sources` if every one is a staged copy of this drag.
    pub fn entries_for(&self, sources: &[PathBuf]) -> Option<Vec<PathBuf>> {
        if sources.is_empty() {
            return None;
        }
        sources.iter().map(|s| self.staged.iter().position(|p| p == s).map(|i| self.entries[i].clone())).collect()
    }

    /// Stop staging and remove the staged copies (the drag was dropped inside the app, or
    /// nowhere). Copies another app was given stay until the app exits.
    pub fn discard(self) {
        self.cancel.store(true, Ordering::Relaxed);
        let (dir, id) = (self.dir, self.worker);
        if let Ok(w) = std::thread::Builder::new().name("archive-drag-clear".into()).spawn(move || {
            // Wait for the stager to stop, so nothing is renamed in after the removal.
            wait_for(|w| w.thread().id() == id);
            remove_tree(&dir);
        }) {
            push_worker(w);
        }
    }
}

fn push_worker(worker: std::thread::JoinHandle<()>) {
    let mut workers = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    workers.retain(|w| !w.is_finished());
    workers.push(worker);
}

/// Block until no unfinished worker matches `f` (polls; only used off the UI thread).
fn wait_for(f: impl Fn(&std::thread::JoinHandle<()>) -> bool) {
    while WORKERS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|w| !w.is_finished() && f(w)) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Remove a staging folder (its files are read-only, the folders writable).
fn remove_tree(dir: &Path) {
    if let Err(e) = std::fs::remove_dir_all(dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn!("Cannot remove {}: {e}", dir.display());
    }
}

/// After the event loop exits, stop all pending reads and release only our own cache: the
/// preview root, this instance's drag staging folders, and the `archive` folder itself when
/// nothing else (another instance) is left in it.
pub fn shutdown() {
    if let Some(cancel) = STOP.get() {
        cancel.store(true, Ordering::Relaxed);
    }
    for stage in STAGES.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        if let Some(c) = stage.upgrade() {
            c.store(true, Ordering::Relaxed);
        }
    }
    loop {
        let drained: Vec<_> = WORKERS.lock().unwrap_or_else(|e| e.into_inner()).drain(..).collect();
        if drained.is_empty() {
            break;
        }
        for worker in drained {
            let _ = worker.join();
        }
    }
    CACHE.lock().unwrap_or_else(|e| e.into_inner()).take();
    let root = fsx::archive::archive_cache_dir();
    let prefix = drag_prefix();
    if let Ok(rd) = std::fs::read_dir(&root) {
        for e in rd.flatten() {
            if e.file_name().to_str().is_some_and(|n| n.starts_with(&prefix)) {
                remove_tree(&e.path());
            }
        }
    }
    // Fails (and is left alone) when not empty.
    let _ = std::fs::remove_dir(&root);
}

pub fn badge(ui: &mut Ui, folder: &Folder, e: &fsx::Entry, r: Rect) {
    if !folder.locked.contains(&e.name) {
        return;
    }
    let t = ui.theme.clone();
    let x = r.right() - 5.0;
    let y = r.bottom() - 5.0;
    ui.fill(rect(x - 7.0, y - 7.0, 14.0, 14.0), 7.0, t.window_bg);
    ui.stroke(rect(x - 2.5, y - 5.0, 5.0, 7.0), 2.5, t.label, 1.4);
    ui.fill(rect(x - 4.0, y - 1.0, 8.0, 6.0), 1.5, t.label);
}
