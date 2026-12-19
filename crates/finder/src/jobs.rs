//! File operations from the app's point of view: submitting jobs to the `fsx` engine, the
//! conflict and error sheets they raise, the progress window, undo/redo and file paste.
//!
//! Engine callbacks run on worker threads; they only forward an [`OpsMsg`] to the event loop.
//! Conflict and error requests are parked here under a key and shown as a sheet in the window
//! that started the job (queued if that window already shows one). Nothing is overwritten
//! without an answer: a request that can't be shown is answered with Stop.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::time::Instant;

use ahash::AHashMap;
use fsx::{ConflictRequest, ErrorChoice, ErrorRequest, JobId, JobKind, JobReport, JobSpec, JobStatus, Phase, Progress, Resolution};
use gfx::{Color, FontSpec, TextOpts, Truncate, pt, rect};
use platform::{WindowId, Waker};
use ui::{Id, Sense, Ui};

use crate::alert::Alert;
use crate::browser::{AlertKind, AppMsg};
use crate::model::display_name;

pub enum OpsMsg {
    Progress(Progress),
    Conflict(ConflictRequest),
    Error(ErrorRequest),
    Checked(ErrorRequest, Option<elevate::Request>),
    Authenticated(JobId, Result<elevate::Completed,elevate::Error>),
    Finished(JobReport),
}

/// What to do in the owner window when a job finishes.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum After {
    Select,
    /// Select and start renaming (New Folder).
    Rename,
    Nothing,
}

pub struct JobInfo {
    pub retry: Option<crate::admin::Retry>,
    /// The folder items go into (copies, moves, extraction), for error sentences.
    pub dest: Option<PathBuf>,
    pub authenticated: Option<elevate::RunHandle>,
    pub extraction: Option<crate::archives::Extraction>,
    pub owner: Option<WindowId>,
    pub title: String,
    pub progress: Option<Progress>,
    /// Multiple requested items even if the worker hasn't counted them yet.
    pub(crate) multiple_items: bool,
    pub started: Instant,
    pub after: After,
    pub kind: JobKind,
}

pub struct Jobs {
    pub engine: fsx::OpsEngine,
    pub jobs: BTreeMap<JobId, JobInfo>,
    pub undo: fsx::UndoStack,
    conflicts: AHashMap<u64, ConflictRequest>,
    errors: AHashMap<u64, ErrorRequest>,
    next_key: u64,
    /// Sheets waiting for their window to be free.
    pub prompts: VecDeque<(Option<WindowId>, Alert<AlertKind>)>,
    /// Pending clipboard reads for Paste: request id → (window, destination, move instead of copy).
    pub pastes: AHashMap<u64, (WindowId, PathBuf, bool)>,
}

impl Jobs {
    pub fn new(waker: Waker) -> Jobs {
        let (w1, w2, w3, w4) = (waker.clone(), waker.clone(), waker.clone(), waker);
        let cb = fsx::Callbacks::new()
            .on_progress(move |p| w1.send(AppMsg::Ops(OpsMsg::Progress(p))))
            .on_conflict(move |c| w2.send(AppMsg::Ops(OpsMsg::Conflict(c))))
            .on_error(move |e| w3.send(AppMsg::Ops(OpsMsg::Error(e))))
            .on_finished(move |r| w4.send(AppMsg::Ops(OpsMsg::Finished(r))));
        Jobs { engine: fsx::OpsEngine::new(cb), jobs: BTreeMap::new(), undo: fsx::UndoStack::default(), conflicts: AHashMap::new(), errors: AHashMap::new(), next_key: 1, prompts: VecDeque::new(), pastes: AHashMap::new() }
    }

    pub fn submit(&mut self, owner: Option<WindowId>, spec: JobSpec) -> JobId {
        self.submit_as(owner, spec, fsx::Origin::User)
    }

    pub fn submit_as(&mut self, owner: Option<WindowId>, spec: JobSpec, origin: fsx::Origin) -> JobId {
        let title = describe(&spec);
        let after = match &spec {
            JobSpec::NewFolder { .. } | JobSpec::NewFolderWithSelection { .. } if origin == fsx::Origin::User => After::Rename,
            JobSpec::Trash { .. } | JobSpec::DeleteImmediately { .. } | JobSpec::EmptyTrash | JobSpec::SetTags { .. } | JobSpec::SetPermissions { .. } => After::Nothing,
            _ => After::Select,
        };
        let extraction = crate::archives::Extraction::from_job(&spec);
        let kind = spec.kind();
        let retry = if owner.is_some() && origin == fsx::Origin::User { crate::admin::Retry::from_job(&spec) } else { None };
        let dest = match &spec {
            JobSpec::Copy { dest_dir, .. } | JobSpec::Move { dest_dir, .. } | JobSpec::ExtractAll { dest_dir, .. } | JobSpec::ExtractEntries { dest_dir, .. } => Some(dest_dir.clone()),
            JobSpec::Extract { dest_dir, .. } | JobSpec::MakeSymlink { dest_dir, .. } => dest_dir.clone(),
            _ => None,
        };
        let multiple_items = match &spec {
            JobSpec::Copy { sources, .. } | JobSpec::Move { sources, .. } | JobSpec::Duplicate { sources } => sources.len() > 1,
            JobSpec::MovePaths { pairs } => pairs.len() > 1,
            JobSpec::Trash { items } | JobSpec::DeleteImmediately { items } | JobSpec::PutBack { items }
            | JobSpec::NewFolderWithSelection { items, .. } | JobSpec::BatchRename { items, .. }
            | JobSpec::RenameItems { items, .. } | JobSpec::MakeSymlink { items, .. } | JobSpec::Compress { items } => items.len() > 1,
            JobSpec::ExtractEntries { entries, .. } => entries.len() > 1,
            JobSpec::SetPermissions { items, .. } => items.len() > 1,
            JobSpec::SetTags { items } => items.len() > 1,
            JobSpec::Sequence(jobs) => jobs.len() > 1,
            _ => false,
        };
        let id = self.engine.submit_as(spec, origin);
        self.jobs.insert(id, JobInfo { retry, dest, authenticated: None, extraction, owner, title, progress: None, multiple_items, started: Instant::now(), after, kind });
        id
    }

    pub fn conflict(&mut self, c: ConflictRequest) {
        let owner = self.jobs.get(&c.job_id).and_then(|j| j.owner);
        let many = self.jobs.get(&c.job_id).and_then(|j| j.progress.as_ref()).is_some_and(|p| p.total_items > 1);
        let name = c.conflict.dst.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let verb = match c.conflict.kind {
            JobKind::Move | JobKind::PutBack => "moving",
            _ => "copying",
        };
        let newer = c.conflict.src_meta.modified >= c.conflict.dst_meta.modified;
        let title = format!("An item named “{name}” already exists in this location. Do you want to replace it with the one you’re {verb}?");
        let message = if c.conflict.is_dir {
            "Replacing the folder replaces everything in it. Merge keeps the items of both folders.".to_string()
        } else if newer {
            "The item you’re replacing is older.".to_string()
        } else {
            "The item you’re replacing is newer.".to_string()
        };
        let key = self.key();
        let is_dir = c.conflict.is_dir && c.conflict.src_meta.is_dir() && c.conflict.dst_meta.is_dir();
        let buttons: &[&str] = if is_dir { &["Keep Both", "Stop", "Merge", "Replace"] } else { &["Keep Both", "Stop", "Replace"] };
        let mut a = Alert::new(AlertKind::Conflict { key, is_dir }, title, message).buttons(buttons, Some(buttons.len() - 1), Some(1)).caution();
        if many {
            a = a.checkbox("Apply to All");
        }
        self.conflicts.insert(key, c);
        self.prompts.push_back((owner, a));
    }

    pub fn check_error(&mut self, e: ErrorRequest, waker: Waker) {
        if e.error.code == fsx::ErrorCode::PermissionDenied
            && let Some(retry) = self.jobs.get(&e.job_id).and_then(|j| j.retry.clone())
        {
            std::thread::spawn(move || {
                let auth = retry.check(&e.error.path);
                waker.send(AppMsg::Ops(OpsMsg::Checked(e, auth)));
            });
        } else {
            self.error(e, None);
        }
    }

    pub fn stop_for_auth(&mut self, key: u64) -> Option<&JobInfo> {
        let e = self.errors.remove(&key)?;
        let job = self.jobs.get(&e.job_id);
        e.reply(ErrorChoice::Stop, false);
        job.filter(|j| j.owner.is_some())
    }

    pub fn error(&mut self, e: ErrorRequest, auth: Option<elevate::Request>) {
        let owner = self.jobs.get(&e.job_id).and_then(|j| j.owner);
        let many = self.jobs.get(&e.job_id).is_some_and(|j| j.multiple_items || j.progress.as_ref().is_some_and(|p| p.total_items > 1));
        let key = self.key();
        let dest = self.jobs.get(&e.job_id).and_then(|j| j.dest.as_deref());
        // A duplicate is written to a temporary sibling. Name the actual source in the
        // permission sentence, keeping the underlying failure path for error handling.
        let duplicate_temp = e.kind == JobKind::Duplicate && e.error.code == fsx::ErrorCode::PermissionDenied
            && e.error.path.file_name().is_some_and(fsx::names::is_partial_name)
            && e.current.parent().is_some() && e.current.parent() == e.error.path.parent();
        let text = if duplicate_temp {
            crate::admin::permission_message(e.kind, &e.current, dest).unwrap_or_else(|| crate::admin::error_text(e.kind, &e.error, dest))
        } else {
            crate::admin::error_text(e.kind, &e.error, dest)
        };
        if let Some(request) = auth {
            if owner.is_none() {
                e.reply(ErrorChoice::Stop, false);
                return;
            }
            self.errors.insert(key, e);
            self.prompts.push_back((owner, crate::admin::offer(key, request, text)));
            return;
        }
        let a = if e.can_delete_immediately {
            let name = display_name(&e.error.path);
            Alert::new(AlertKind::JobError { key, choices: vec![ErrorChoice::Skip, ErrorChoice::DeleteImmediately] }, format!("“{name}” can’t be moved to the Trash. Do you want to delete it immediately?"), "This item will be deleted immediately. You can’t undo this action.")
                .buttons(&["Cancel", "Delete"], Some(0), Some(0))
                .destructive(1)
                .caution()
        } else if many && e.can_retry {
            Alert::new(AlertKind::JobError { key, choices: vec![ErrorChoice::Stop, ErrorChoice::Skip, ErrorChoice::Retry] }, text, "").buttons(&["Stop", "Skip", "Try Again"], Some(2), Some(0)).caution()
        } else if many {
            Alert::new(AlertKind::JobError { key, choices: vec![ErrorChoice::Stop, ErrorChoice::Skip] }, text, "").buttons(&["Stop", "Skip"], Some(1), Some(0)).caution()
        } else if e.can_retry {
            Alert::new(AlertKind::JobError { key, choices: vec![ErrorChoice::Retry, ErrorChoice::Stop] }, text, "").buttons(&["Try Again", "OK"], Some(1), Some(1)).caution()
        } else {
            Alert::new(AlertKind::JobError { key, choices: vec![ErrorChoice::Stop] }, text, "").caution()
        };
        let a = if many { a.checkbox("Apply to All") } else { a };
        self.errors.insert(key, e);
        self.prompts.push_back((owner, a));
    }

    /// The user answered a conflict sheet (button indexes as in [`Jobs::conflict`]).
    pub fn answer_conflict(&mut self, key: u64, is_dir: bool, button: usize, all: bool) {
        let Some(c) = self.conflicts.remove(&key) else { return };
        let r = match (is_dir, button) {
            (_, 0) => Resolution::KeepBoth,
            (_, 1) => Resolution::Stop,
            (true, 2) => Resolution::Merge,
            _ => Resolution::Replace,
        };
        c.reply(r, all);
    }

    pub fn answer_error(&mut self, key: u64, choice: ErrorChoice, all: bool) {
        let Some(e) = self.errors.remove(&key) else { return };
        e.reply(choice, all);
    }

    /// A window closed: its unanswered requests stop their jobs (never a silent overwrite).
    pub fn window_closed(&mut self, win: WindowId) {
        for j in self.jobs.values_mut() {
            if j.owner == Some(win) {
                j.owner = None;
            }
        }
        let mut keep = VecDeque::new();
        for (w, a) in self.prompts.drain(..) {
            if w == Some(win) { keep.push_back((None, a)) } else { keep.push_back((w, a)) }
        }
        self.prompts = keep;
    }

    /// Answer a queued prompt that can't be shown anywhere with its safe default.
    pub fn drop_prompt(&mut self, a: Alert<AlertKind>) {
        match a.kind {
            AlertKind::Conflict { key, .. } => {
                if let Some(c) = self.conflicts.remove(&key) {
                    c.reply(Resolution::Stop, false);
                }
            }
            AlertKind::Authenticate { key, .. } | AlertKind::ConfirmAdminDelete { key, .. } | AlertKind::JobError { key, .. } => {
                if let Some(e) = self.errors.remove(&key) {
                    e.reply(ErrorChoice::Stop, false);
                }
            }
            _ => {}
        }
    }

    fn key(&mut self) -> u64 {
        self.next_key += 1;
        self.next_key
    }

    /// Jobs that have been running long enough to show in the progress window (macOS waits
    /// about half a second so quick operations never flash a window).
    pub fn visible(&self) -> Vec<JobId> {
        self.jobs.iter().filter(|(_, j)| j.started.elapsed().as_secs_f32() > 0.5 && !matches!(j.kind, JobKind::Rename | JobKind::NewFolder | JobKind::SetTags | JobKind::SetPermissions | JobKind::MakeAlias | JobKind::CreateFile)).map(|(id, _)| *id).collect()
    }

    /// Draw the progress window ("Copy"); returns jobs to cancel.
    pub fn progress_ui(&mut self, ui: &mut Ui, focused: bool) -> Vec<JobId> {
        let t = ui.theme.clone();
        let w = ui.size.w;
        let h = ui.size.h;
        let radius = ui::theme::metrics::WINDOW_RADIUS;
        ui.scene.clear = Color::TRANSPARENT;
        crate::chrome::window_frame(ui, rect(0.0, 0.0, w, h), radius);
        crate::chrome::traffic_lights(ui, focused, false);
        let tl = ui.layout(&progress_window_title(self), FontSpec::semibold(13.0), TextOpts::unbounded());
        ui.text(&tl, pt(w * 0.5 - tl.width * 0.5, 26.0 - tl.height * 0.5), t.label);
        let drag = ui.interact(Id::new("pw-drag"), rect(80.0, 0.0, w - 80.0, 48.0), Sense::DRAG);
        if drag.drag_started {
            ui.request(ui::Request::BeginMove);
        }
        let mut cancel = Vec::new();
        let mut y = 52.0;
        let ids = self.visible();
        for (i, id) in ids.iter().enumerate() {
            let Some(j) = self.jobs.get(id) else { continue };
            if i > 0 {
                ui.fill(rect(20.0, y - 6.0, w - 40.0, 0.5), 0.0, t.separator);
            }
            let tl = ui.layout(&j.title, FontSpec::regular(13.0), TextOpts::single_line(w - 80.0, Truncate::Middle));
            ui.text(&tl, pt(20.0, y), t.label);
            let bar = rect(20.0, y + 24.0, w - 72.0, 6.0);
            ui.fill(bar, 3.0, t.control_fill);
            let (frac, detail) = progress_detail(j);
            match frac {
                Some(f) => {
                    let shown = ui.anim(Id::new(("pw-frac", *id)), f, ui::anim::Spring::QUICK);
                    ui.fill(rect(bar.x, bar.y, (bar.w * shown).max(6.0), bar.h), 3.0, t.accent);
                }
                None => {
                    // Indeterminate: a moving segment.
                    let ph = (ui.time() * 0.8).fract() as f32;
                    let seg = bar.w * 0.25;
                    let x = bar.x + (bar.w + seg) * ph - seg;
                    ui.push_clip(bar, 3.0);
                    ui.fill(rect(x, bar.y, seg, bar.h), 3.0, t.accent);
                    ui.pop_clip();
                    ui.redraw_in(1.0 / 60.0);
                }
            }
            let dl = ui.layout(&detail, FontSpec::regular(11.0), TextOpts::single_line(w - 80.0, Truncate::End));
            ui.text(&dl, pt(20.0, y + 36.0), t.secondary);
            let xr = rect(w - 42.0, y + 17.0, 20.0, 20.0);
            let r = ui.interact(Id::new(("pw-stop", *id)), xr, Sense::CLICK);
            crate::chrome::symbol(ui, "xmark.circle.fill", xr.center(), 15.0, if r.hovered { t.label } else { t.secondary });
            if r.clicked {
                cancel.push(*id);
            }
            y += 64.0;
        }
        cancel
    }
}

fn progress_window_title(j: &Jobs) -> String {
    let kinds: Vec<JobKind> = j.visible().iter().filter_map(|id| j.jobs.get(id)).map(|j| j.kind).collect();
    match kinds.as_slice() {
        [k] => match k {
            JobKind::Copy | JobKind::Duplicate => "Copy",
            JobKind::Move | JobKind::PutBack => "Move",
            JobKind::Trash => "Move to Trash",
            JobKind::DeleteImmediately => "Delete",
            JobKind::EmptyTrash => "Empty Trash",
            JobKind::Compress => "Compress",
            JobKind::Extract => "Expand",
            _ => "Progress",
        }
        .into(),
        _ => "Progress".into(),
    }
}

/// Height of the progress window for `n` rows.
pub fn progress_height(n: usize) -> u32 {
    (52 + 64 * n.max(1) + 4) as u32
}

fn progress_detail(j: &JobInfo) -> (Option<f32>, String) {
    let Some(p) = &j.progress else { return (None, "Preparing…".into()) };
    match p.phase {
        Phase::Preparing => (None, format!("Preparing to {}…", verb_lower(j.kind))),
        Phase::Waiting => (frac(p), "Waiting…".into()),
        Phase::Paused => (frac(p), "Paused".into()),
        Phase::Cancelling => (frac(p), "Stopping…".into()),
        _ => {
            let mut s = if p.total_bytes > 0 { format!("{} of {}", crate::model::format_size(p.done_bytes), crate::model::format_size(p.total_bytes)) } else { format!("{} of {} items", p.done_items, p.total_items) };
            if let Some(eta) = p.eta {
                s.push_str(" — ");
                s.push_str(&about(eta.as_secs()));
            }
            (frac(p), s)
        }
    }
}

fn frac(p: &Progress) -> Option<f32> {
    if p.total_bytes > 0 {
        Some((p.done_bytes as f64 / p.total_bytes as f64).clamp(0.0, 1.0) as f32)
    } else if p.total_items > 0 {
        Some((p.done_items as f64 / p.total_items as f64).clamp(0.0, 1.0) as f32)
    } else {
        None
    }
}

pub(crate) fn about(secs: u64) -> String {
    match secs {
        0..=4 => "About 5 seconds".into(),
        5..=59 => format!("About {} seconds", secs.div_ceil(5) * 5),
        60..=119 => "About a minute".into(),
        120..=3599 => format!("About {} minutes", secs.div_ceil(60)),
        _ => format!("About {} hours", secs.div_ceil(3600)),
    }
}

fn verb_lower(k: JobKind) -> &'static str {
    match k {
        JobKind::Move | JobKind::PutBack => "move",
        JobKind::Trash => "move to the Trash",
        JobKind::DeleteImmediately | JobKind::EmptyTrash => "delete",
        JobKind::Compress => "compress",
        JobKind::Extract => "expand",
        _ => "copy",
    }
}

fn quoted(p: &Path) -> String {
    format!("“{}”", display_name(p))
}

fn items_phrase(v: &[PathBuf]) -> String {
    match v {
        [one] => quoted(one),
        _ => format!("{} items", v.len()),
    }
}

/// Finder's progress titles: Copying “a” to “Desktop”, Moving 3 items to “Docs”, …
pub fn describe(spec: &JobSpec) -> String {
    match spec {
        JobSpec::Copy { sources, dest_dir } => format!("Copying {} to {}", items_phrase(sources), quoted(dest_dir)),
        JobSpec::Move { sources, dest_dir } => format!("Moving {} to {}", items_phrase(sources), quoted(dest_dir)),
        JobSpec::MovePaths { pairs } => format!("Moving {}", items_phrase(&pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>())),
        JobSpec::Duplicate { sources } => format!("Duplicating {}", items_phrase(sources)),
        JobSpec::Trash { items } => format!("Moving {} to the Trash", items_phrase(items)),
        JobSpec::DeleteImmediately { items } => format!("Deleting {}", items_phrase(items)),
        JobSpec::EmptyTrash => "Emptying the Trash".into(),
        JobSpec::PutBack { items } => format!("Putting back {}", items_phrase(items)),
        JobSpec::Compress { items } => format!("Compressing {}", items_phrase(items)),
        JobSpec::RenameItems { items, .. } => format!("Renaming {}", items_phrase(items)),
        JobSpec::ExtractAll { archive, .. } => format!("Extracting {}", quoted(archive)),
        JobSpec::ExtractEntries { archive, entries, .. } if entries.is_empty() => format!("Extracting {}", quoted(archive)),
        JobSpec::ExtractEntries { entries, dest_dir, .. } => format!("Extracting {} to {}", items_phrase(entries), quoted(dest_dir)),
        JobSpec::Extract { archive, .. } => format!("Expanding {}", quoted(archive)),
        JobSpec::Sequence(v) => v.first().map(describe).unwrap_or_default(),
        _ => String::new(),
    }
}

/// Parse file clipboard data: `x-special/gnome-copied-files` ("copy"/"cut" line + URIs) or
/// `text/uri-list`. Returns the paths and whether they were cut.
pub fn parse_clipboard_files(mime: &str, data: &[u8]) -> (Vec<PathBuf>, bool) {
    let s = String::from_utf8_lossy(data);
    let mut lines = s.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).peekable();
    let mut cut = false;
    if mime == "x-special/gnome-copied-files" {
        match lines.peek() {
            Some(&"cut") => {
                cut = true;
                lines.next();
            }
            Some(&"copy") => {
                lines.next();
            }
            _ => {}
        }
    }
    let paths = lines.filter_map(|l| portal::file_uri_to_path(l).ok()).collect();
    (paths, cut)
}

/// What a finished job means for the user: sound, alert.
/// `dest` is the job's destination folder (`JobInfo::dest`).
pub fn finished_alert(r: &JobReport, dest: Option<&std::path::Path>) -> Option<Alert<AlertKind>> {
    match &r.status {
        JobStatus::Failed(e) => Some(Alert::new(AlertKind::Info, "The operation can’t be completed.", crate::admin::error_text(r.kind, e, dest)).caution()),
        JobStatus::Completed if !r.skipped.is_empty() && r.kind != JobKind::Rename => {
            let n = r.skipped.len();
            Some(Alert::new(AlertKind::Info, format!("The operation couldn’t be completed for {n} item{}.", if n == 1 { "" } else { "s" }), r.skipped[0].message.clone()).caution())
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_formats() {
        let (p, cut) = parse_clipboard_files("x-special/gnome-copied-files", b"cut\nfile:///tmp/a%20b\nfile:///tmp/c");
        assert!(cut);
        assert_eq!(p, vec![PathBuf::from("/tmp/a b"), PathBuf::from("/tmp/c")]);
        let (p, cut) = parse_clipboard_files("text/uri-list", b"# comment\r\nfile:///x\r\nhttp://example.com/\r\n");
        assert!(!cut);
        assert_eq!(p, vec![PathBuf::from("/x")]);
    }

    #[test]
    fn titles() {
        assert_eq!(describe(&JobSpec::Copy { sources: vec!["/a/b.txt".into()], dest_dir: "/home/x/Desktop".into() }), "Copying “b.txt” to “Desktop”");
        assert_eq!(describe(&JobSpec::Trash { items: vec!["/a".into(), "/b".into()] }), "Moving 2 items to the Trash");
        assert_eq!(about(3), "About 5 seconds");
        assert_eq!(about(42), "About 45 seconds");
        assert_eq!(about(600), "About 10 minutes");
    }
}
