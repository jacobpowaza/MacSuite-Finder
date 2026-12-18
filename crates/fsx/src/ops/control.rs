//! Per-job context: cancellation, pause, progress accounting and asking the UI.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::{RecvTimeoutError, bounded};
use parking_lot::{Condvar, Mutex};

use super::{
    Callbacks, Conflict, ConflictAnswer, ConflictRequest, ErrorAnswer, ErrorChoice, ErrorRequest, JobId, JobKind, Phase, Progress, Resolution,
};
use crate::error::{ErrorCode, FsError};
use crate::trash::Trash;

/// Why a job stops early.
#[derive(Debug)]
pub(crate) enum Halt {
    Cancelled,
    Stopped,
    /// An item failed; [`Ctx::attempt`] turns this into a question for the user.
    Error(FsError),
}

impl From<FsError> for Halt {
    fn from(e: FsError) -> Halt {
        if e.code == ErrorCode::Cancelled { Halt::Cancelled } else { Halt::Error(e) }
    }
}

pub(crate) type R<T> = Result<T, Halt>;

/// Shared cancel / pause state of one job.
#[derive(Default)]
pub(crate) struct JobControl {
    cancelled: AtomicBool,
    paused: Mutex<bool>,
    cv: Condvar,
}

impl JobControl {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        let _g = self.paused.lock();
        self.cv.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, p: bool) {
        let mut g = self.paused.lock();
        *g = p;
        self.cv.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self.paused.lock()
    }
}

/// The callbacks, made shareable between job threads.
pub(crate) struct Shared {
    pub cbs: Mutex<Callbacks>,
}

const EMIT_EVERY: Duration = Duration::from_millis(66);
const SPEED_WINDOW: Duration = Duration::from_secs(4);
const ASK_POLL: Duration = Duration::from_millis(100);

pub(crate) struct Ctx {
    pub id: JobId,
    pub kind: JobKind,
    pub ctl: Arc<JobControl>,
    pub shared: Arc<Shared>,
    pub trash: Arc<Trash>,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_items: u64,
    pub done_items: u64,
    pub current: PathBuf,
    phase: Phase,
    last_emit: Option<Instant>,
    samples: VecDeque<(Instant, u64)>,
    conflict_all: Option<Resolution>,
    error_all: Option<ErrorChoice>,
    pub skipped: Vec<FsError>,
}

impl Ctx {
    pub fn new(id: JobId, kind: JobKind, ctl: Arc<JobControl>, shared: Arc<Shared>, trash: Arc<Trash>) -> Ctx {
        Ctx {
            id,
            kind,
            ctl,
            shared,
            trash,
            total_bytes: 0,
            done_bytes: 0,
            total_items: 0,
            done_items: 0,
            current: PathBuf::new(),
            phase: Phase::Preparing,
            last_emit: None,
            samples: VecDeque::new(),
            conflict_all: None,
            error_all: None,
            skipped: Vec::new(),
        }
    }

    /// Return `Err(Cancelled)` if the job was cancelled; block while it is paused.
    pub fn checkpoint(&mut self) -> R<()> {
        if self.ctl.is_cancelled() {
            return Err(Halt::Cancelled);
        }
        if self.ctl.is_paused() {
            let prev = self.phase;
            self.phase = Phase::Paused;
            self.emit(true);
            {
                let mut g = self.ctl.paused.lock();
                while *g && !self.ctl.is_cancelled() {
                    self.ctl.cv.wait_for(&mut g, Duration::from_millis(250));
                }
            }
            // Paused time doesn't count towards the speed.
            self.samples.clear();
            self.phase = prev;
            if self.ctl.is_cancelled() {
                return Err(Halt::Cancelled);
            }
            self.emit(true);
        }
        Ok(())
    }

    pub fn is_cancelled(&self) -> bool {
        self.ctl.is_cancelled()
    }

    pub fn set_phase(&mut self, p: Phase) {
        self.phase = p;
        self.emit(true);
    }

    pub fn set_current(&mut self, p: &Path) {
        self.current = p.to_path_buf();
        self.emit(false);
    }

    pub fn add_bytes(&mut self, n: u64) {
        self.done_bytes = self.done_bytes.saturating_add(n);
        self.emit(false);
    }

    pub fn item_done(&mut self) {
        self.done_items += 1;
        self.emit(false);
    }

    fn speed(&mut self, now: Instant) -> f64 {
        self.samples.push_back((now, self.done_bytes));
        while let Some(&(t, _)) = self.samples.front() {
            if now.duration_since(t) > SPEED_WINDOW && self.samples.len() > 2 {
                self.samples.pop_front();
            } else {
                break;
            }
        }
        match (self.samples.front(), self.samples.back()) {
            (Some(&(t0, b0)), Some(&(t1, b1))) if t1 > t0 => {
                let dt = t1.duration_since(t0).as_secs_f64();
                if dt < 0.2 { 0.0 } else { (b1.saturating_sub(b0)) as f64 / dt }
            }
            _ => 0.0,
        }
    }

    /// Send a progress snapshot (throttled unless `force`).
    pub fn emit(&mut self, force: bool) {
        let now = Instant::now();
        if !force && self.last_emit.is_some_and(|t| now.duration_since(t) < EMIT_EVERY) {
            return;
        }
        self.last_emit = Some(now);
        let bps = self.speed(now);
        let remaining = self.total_bytes.saturating_sub(self.done_bytes);
        let eta = if bps > 1.0 && self.total_bytes > 0 && self.phase == Phase::Running { Some(Duration::from_secs_f64(remaining as f64 / bps)) } else { None };
        let p = Progress {
            job_id: self.id,
            kind: self.kind,
            phase: self.phase,
            total_bytes: self.total_bytes.max(self.done_bytes),
            done_bytes: self.done_bytes,
            total_items: self.total_items.max(self.done_items),
            done_items: self.done_items,
            current: self.current.clone(),
            bytes_per_sec: bps,
            eta,
        };
        let cbs = self.shared.cbs.lock();
        if let Some(f) = &cbs.progress {
            f(p);
        }
    }

    /// Ask how to resolve a conflict (honouring an earlier "apply to all").
    pub fn ask_conflict(&mut self, c: Conflict) -> R<Resolution> {
        if let Some(r) = self.conflict_all
            && (r != Resolution::Merge || c.is_dir)
        {
            return Ok(r);
        }
        let is_dir = c.is_dir;
        let (tx, rx) = bounded::<ConflictAnswer>(1);
        {
            let cbs = self.shared.cbs.lock();
            match &cbs.conflict {
                Some(f) => f(ConflictRequest { job_id: self.id, conflict: c, reply: tx }),
                None => return Err(Halt::Stopped),
            }
        }
        let a = self.wait_reply(&rx)?;
        let Some(a) = a else { return Err(Halt::Stopped) };
        if a.resolution == Resolution::Merge && !is_dir {
            return Err(Halt::Stopped);
        }
        if a.apply_to_all {
            self.conflict_all = Some(a.resolution);
        }
        if a.resolution == Resolution::Stop {
            return Err(Halt::Stopped);
        }
        Ok(a.resolution)
    }

    /// Ask what to do about a failed item.
    pub fn ask_error(&mut self, e: &FsError, can_retry: bool, can_delete: bool) -> R<ErrorChoice> {
        if let Some(c) = self.error_all
            && (c != ErrorChoice::DeleteImmediately || can_delete)
        {
            return Ok(c);
        }
        let (tx, rx) = bounded::<ErrorAnswer>(1);
        {
            let cbs = self.shared.cbs.lock();
            match &cbs.error {
                Some(f) => f(ErrorRequest { job_id: self.id, kind: self.kind, error: e.clone(), current: self.current.clone(), can_retry, can_delete_immediately: can_delete, reply: tx }),
                None => return Err(Halt::Stopped),
            }
        }
        let Some(a) = self.wait_reply(&rx)? else { return Err(Halt::Stopped) };
        let choice = match a.choice {
            ErrorChoice::Retry if !can_retry => ErrorChoice::Skip,
            ErrorChoice::DeleteImmediately if !can_delete => ErrorChoice::Skip,
            c => c,
        };
        if a.apply_to_all && choice != ErrorChoice::Retry {
            self.error_all = Some(choice);
        }
        if choice == ErrorChoice::Stop {
            return Err(Halt::Stopped);
        }
        Ok(choice)
    }

    fn wait_reply<T>(&mut self, rx: &crossbeam_channel::Receiver<T>) -> R<Option<T>> {
        let prev = self.phase;
        self.phase = Phase::Waiting;
        self.emit(true);
        let r = loop {
            if self.ctl.is_cancelled() {
                break Err(Halt::Cancelled);
            }
            match rx.recv_timeout(ASK_POLL) {
                Ok(v) => break Ok(Some(v)),
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => break Ok(None),
            }
        };
        self.phase = prev;
        self.samples.clear();
        self.emit(true);
        r
    }

    /// Run `f`; when it fails with an item error, ask the user: Retry runs it again, Skip
    /// records the error and returns `Ok(None)`, Stop halts the job.
    pub fn attempt<T>(&mut self, mut f: impl FnMut(&mut Ctx) -> R<T>) -> R<Option<T>> {
        loop {
            match f(self) {
                Ok(v) => return Ok(Some(v)),
                Err(Halt::Error(e)) => {
                    if self.ctl.is_cancelled() {
                        return Err(Halt::Cancelled);
                    }
                    let retry = retryable(&e);
                    match self.ask_error(&e, retry, false)? {
                        ErrorChoice::Retry => continue,
                        _ => {
                            self.skipped.push(e);
                            return Ok(None);
                        }
                    }
                }
                Err(h) => return Err(h),
            }
        }
    }
}

/// Errors where trying again can help (the user may free space, fix permissions, …).
pub(crate) fn retryable(e: &FsError) -> bool {
    !matches!(e.code, ErrorCode::IntoItself | ErrorCode::InvalidName | ErrorCode::NameTooLong | ErrorCode::UnsafeArchive | ErrorCode::BadArchive | ErrorCode::Cancelled | ErrorCode::PasswordRequired | ErrorCode::WrongPassword)
}
