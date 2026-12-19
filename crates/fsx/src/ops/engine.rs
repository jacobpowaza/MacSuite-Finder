//! The job engine: one worker thread per job, cancel / pause / resume, completion reports.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use parking_lot::Mutex;

use super::control::{Ctx, Halt, JobControl, Shared};
use super::transfer::Out;
use super::{Callbacks, JobId, JobKind, JobReport, JobSpec, JobStatus, Origin, Phase, jobs};
use crate::error::FsError;
use crate::trash::Trash;

/// Engine configuration.
#[derive(Clone, Debug)]
pub struct EngineConfig {
    /// The trash used by Trash, Put Back and Empty Trash jobs.
    pub trash: Trash,
}

impl Default for EngineConfig {
    fn default() -> EngineConfig {
        EngineConfig { trash: Trash::system() }
    }
}

struct JobEntry {
    ctl: Arc<JobControl>,
    kind: JobKind,
    thread: Option<JoinHandle<()>>,
}

struct Inner {
    shared: Arc<Shared>,
    trash: Arc<Trash>,
    jobs: Mutex<HashMap<JobId, JobEntry>>,
    next: AtomicU64,
}

/// Runs file operations on worker threads. Cheap to clone (clones share the jobs).
#[derive(Clone)]
pub struct OpsEngine {
    inner: Arc<Inner>,
}

impl OpsEngine {
    /// An engine using the user's Trash.
    pub fn new(callbacks: Callbacks) -> OpsEngine {
        OpsEngine::with_config(callbacks, EngineConfig::default())
    }

    pub fn with_config(callbacks: Callbacks, config: EngineConfig) -> OpsEngine {
        OpsEngine {
            inner: Arc::new(Inner {
                shared: Arc::new(Shared { cbs: Mutex::new(callbacks) }),
                trash: Arc::new(config.trash),
                jobs: Mutex::new(HashMap::new()),
                next: AtomicU64::new(1),
            }),
        }
    }

    /// The trash this engine uses.
    pub fn trash(&self) -> &Trash {
        &self.inner.trash
    }

    /// Start a job requested by the user.
    pub fn submit(&self, spec: JobSpec) -> JobId {
        self.submit_as(spec, Origin::User)
    }

    /// Start a job with an explicit origin (undo / redo requests from the
    /// [`UndoStack`](crate::undo::UndoStack)).
    pub fn submit_as(&self, spec: JobSpec, origin: Origin) -> JobId {
        let id = self.inner.next.fetch_add(1, Ordering::Relaxed);
        let ctl = Arc::new(JobControl::default());
        let kind = spec.kind();
        // Register before spawning so the worker's removal can't race ahead of us.
        let mut jobs = self.inner.jobs.lock();
        let inner = self.inner.clone();
        let c = ctl.clone();
        let spawned = std::thread::Builder::new().name(format!("fsx-job-{id}")).spawn(move || {
            // A panic in a job must still finish it, or the UI waits forever and `wait_all` never returns.
            let report = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| execute(id, &spec, origin.clone(), c, inner.shared.clone(), inner.trash.clone())))
                .unwrap_or_else(|_| {
                    log::error!("job {id} panicked");
                    let err = FsError::from_io(&std::io::Error::other("internal error"), std::path::Path::new(""));
                    JobReport { job_id: id, kind: spec.kind(), origin, status: JobStatus::Failed(err), results: vec![], skipped: vec![], undo: None }
                });
            {
                let cbs = inner.shared.cbs.lock();
                if let Some(f) = &cbs.finished {
                    f(report);
                }
            }
            inner.jobs.lock().remove(&id);
        });
        match spawned {
            Ok(h) => {
                jobs.insert(id, JobEntry { ctl, kind, thread: Some(h) });
            }
            Err(e) => {
                drop(jobs);
                log::error!("cannot spawn job thread: {e}");
                let err = FsError::from_io(&e, std::path::Path::new(""));
                let cbs = self.inner.shared.cbs.lock();
                if let Some(f) = &cbs.finished {
                    f(JobReport { job_id: id, kind, origin: Origin::User, status: JobStatus::Failed(err), results: vec![], skipped: vec![], undo: None });
                }
            }
        }
        id
    }

    /// Cancel a job. A copy in progress removes its partial item; finished items stay.
    pub fn cancel(&self, id: JobId) {
        if let Some(j) = self.inner.jobs.lock().get(&id) {
            j.ctl.cancel();
        }
    }

    pub fn pause(&self, id: JobId) {
        if let Some(j) = self.inner.jobs.lock().get(&id) {
            j.ctl.set_paused(true);
        }
    }

    pub fn resume(&self, id: JobId) {
        if let Some(j) = self.inner.jobs.lock().get(&id) {
            j.ctl.set_paused(false);
        }
    }

    pub fn is_paused(&self, id: JobId) -> bool {
        self.inner.jobs.lock().get(&id).is_some_and(|j| j.ctl.is_paused())
    }

    pub fn cancel_all(&self) {
        for j in self.inner.jobs.lock().values() {
            j.ctl.cancel();
        }
    }

    /// Running jobs.
    pub fn active_jobs(&self) -> Vec<(JobId, JobKind)> {
        let mut v: Vec<(JobId, JobKind)> = self.inner.jobs.lock().iter().map(|(id, j)| (*id, j.kind)).collect();
        v.sort();
        v
    }

    /// Block until a job has finished and its `finished` callback has returned. Don't call this
    /// on the UI thread.
    pub fn wait(&self, id: JobId) {
        let h = self.inner.jobs.lock().get_mut(&id).and_then(|j| j.thread.take());
        if let Some(h) = h {
            let _ = h.join();
        }
    }

    /// Block until all current jobs have finished.
    pub fn wait_all(&self) {
        loop {
            let ids: Vec<JobId> = self.inner.jobs.lock().keys().copied().collect();
            if ids.is_empty() {
                return;
            }
            let before = ids.len();
            for id in ids {
                self.wait(id);
            }
            // Jobs whose handle was already taken by another waiter finish on their own.
            if self.inner.jobs.lock().len() >= before {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Only reached when no worker holds the engine any more; nothing left to stop.
        for j in self.jobs.get_mut().values() {
            j.ctl.cancel();
        }
    }
}

fn execute(id: JobId, spec: &JobSpec, origin: Origin, ctl: Arc<JobControl>, shared: Arc<Shared>, trash: Arc<Trash>) -> JobReport {
    let mut ctx = Ctx::new(id, spec.kind(), ctl, shared, trash);
    ctx.emit(true);
    let mut out = Out::default();
    let r = jobs::run(&mut ctx, spec, &mut out);
    let status = match r {
        Ok(()) => JobStatus::Completed,
        Err(Halt::Cancelled) => JobStatus::Cancelled,
        Err(Halt::Stopped) => JobStatus::Stopped,
        Err(ref h) => JobStatus::Failed(jobs::fatal_error(h).unwrap_or_else(|| FsError::cancelled(&ctx.current))),
    };
    ctx.set_phase(Phase::Done);
    let undo = jobs::undo_record(spec, &mut out);
    JobReport { job_id: id, kind: spec.kind(), origin, status, results: out.results, skipped: std::mem::take(&mut ctx.skipped), undo }
}
