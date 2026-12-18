//! Git is an annotation on a real directory listing. Discovery and canonicalisation
//! can block on mounts, so the event loop only holds a subscription and a snapshot.
use crate::browser::{AppMsg, BrowserWindow};
use crate::model::{Folder, ViewMode};
use crate::pane::Pane;
use platform::Waker;
use std::sync::{Arc, atomic::{AtomicU64, Ordering}};
use vcs::{FolderStatus, GitStatus, StatusService, Subscription, Unavailable};

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub enum Message {
    Ready(StatusService),
    Attached(u64, Option<Subscription>),
    Update(Box<vcs::StatusUpdate>),
}

pub fn init(waker: Waker) {
    let _ = std::thread::Builder::new().name("git-init".into()).spawn(move || {
        let sink = waker.clone();
        let service = StatusService::new(Default::default(), move |update| {
            sink.send(AppMsg::Git(Message::Update(Box::new(update))));
        });
        if service.is_available() {
            waker.send(AppMsg::Git(Message::Ready(service)));
        }
    });
}

#[derive(Default)]
pub struct Annotations {
    request: Option<u64>,
    subscription: Option<Subscription>,
    snapshot: Option<Arc<Result<FolderStatus, Unavailable>>>,
}

impl Annotations {
    pub fn status(&self, e: &fsx::Entry) -> GitStatus {
        match (self.snapshot.as_deref(), e.path.file_name()) {
            (Some(Ok(s)), Some(name)) => s.status_of(name),
            _ => GitStatus::Clean,
        }
    }

    /// The folder is inside a Git work tree (as far as the status service has found out).
    pub fn in_repo(&self) -> bool {
        self.subscription.is_some() || matches!(self.snapshot.as_deref(), Some(Ok(_)))
    }

    pub fn gutter(&self) -> f32 {
        if matches!(self.snapshot.as_deref(), Some(Ok(_))) { 12.0 } else { 0.0 }
    }

    pub fn summary(&self) -> Option<String> {
        match self.snapshot.as_deref()? {
            Ok(status) => status.summary(),
            Err(_) => Some("Status unavailable".into()),
        }
    }

    pub fn invalidate(&self) {
        if let Some(sub) = self.subscription.as_ref() {
            sub.invalidate();
        }
    }
}

fn folders(p: &mut Pane) -> impl Iterator<Item = &mut Folder> {
    std::iter::once(&mut p.folder).chain(p.columns.cols.iter_mut().map(|c| &mut c.folder))
}

impl BrowserWindow {
    pub fn sync_git(&mut self, service: &StatusService, waker: Waker, refresh: bool) {
        if self.panel.is_some() { return; }
        for pane in std::iter::once(&mut self.pane).chain(self.split.iter_mut().map(|s| s.other.as_mut())) {
            let enabled = pane.show_git && pane.dest_folder().is_some();
            let columns = pane.view == ViewMode::Columns;
            for (i, folder) in folders(pane).enumerate() {
                let state = &mut folder.git;
                if !enabled || (i > 0 && !columns) || folder.handle.is_none() {
                    *state = Annotations::default();
                    continue;
                }
                if refresh {
                    state.invalidate();
                }
                if state.request.is_some() { continue; }
                let id = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
                state.request = Some(id);
                let path = folder.path.clone();
                let service = service.clone();
                let sink = waker.clone();
                if let Err(e) = std::thread::Builder::new().name("git-discover".into()).spawn(move || {
                    let sub = vcs::repo_for(&path).and_then(|repo| service.subscribe(&repo, &path));
                    sink.send(AppMsg::Git(Message::Attached(id, sub)));
                }) {
                    log::warn!("Cannot start Git discovery: {e}");
                }
            }
        }
    }

    pub fn attach_git(&mut self, id: u64, sub: &mut Option<Subscription>) -> bool {
        for (pane, _) in self.all_panes_mut() {
            for f in folders(pane) {
                if f.git.request == Some(id) {
                    f.git.subscription = sub.take();
                    if f.git.subscription.is_none() { f.git.snapshot = None; }
                    return true;
                }
            }
        }
        false
    }

    pub fn update_git(&mut self, path: &std::path::Path, outcome: &Arc<Result<FolderStatus, Unavailable>>) -> bool {
        let mut redraw = false;
        for (pane, shown) in self.all_panes_mut() {
            for f in folders(pane) {
                // A quick status run can arrive before the subscription handle.
                if f.path == path && f.git.request.is_some() && f.git.snapshot.as_ref() != Some(outcome) {
                    f.git.snapshot = Some(outcome.clone());
                    redraw |= shown;
                }
            }
        }
        redraw
    }
}
