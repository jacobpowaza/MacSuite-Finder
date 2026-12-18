//! Running actions and `test` commands off the UI thread, each process in its own process group
//! so it can be cancelled as a whole.

use std::ffi::OsString;
use std::io::Read;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::model::{Action, Context, Exec};
use crate::template::{Invocation, display_argv};
use crate::uri::file_uri;

/// Most stderr kept per run (the rest is read and discarded so the process never blocks).
pub const STDERR_CAP: usize = 64 * 1024;

/// How actions that run in a terminal are started.
#[derive(Clone, Debug, Default)]
pub struct Launcher {
    /// The terminal command the action's argv is appended to, e.g. `["kitty", "--"]`,
    /// `["xdg-terminal-exec"]`, `["gnome-terminal", "--"]`, `["konsole", "-e"]`. `None` when the
    /// app found no terminal.
    pub terminal: Option<Vec<OsString>>,
}

/// A user-facing error: `message` is the sheet's text, `detail` goes under "Show Details".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionError {
    pub message: String,
    pub detail: String,
}

impl ActionError {
    fn new(name: &str, detail: impl Into<String>) -> ActionError {
        ActionError { message: format!("The action “{name}” couldn’t be completed."), detail: detail.into() }
    }
}

impl std::fmt::Display for ActionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.message, self.detail)
    }
}

impl std::error::Error for ActionError {}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunStatus {
    /// Every process exited with status 0.
    Success,
    /// The first failing process exited with this status.
    Exited(i32),
    /// The first failing process was killed by this signal.
    Signaled(i32),
    /// [`RunHandle::cancel`] was called.
    Cancelled,
    /// Nothing (or not everything) could be started; the reason is user-facing.
    NotStarted(String),
}

/// The result of [`run`], delivered to `on_done` on the worker thread.
#[derive(Clone, Debug)]
pub struct RunOutcome {
    pub action_id: String,
    pub action_name: String,
    pub status: RunStatus,
    /// Standard error of all processes (lossy UTF-8), at most [`STDERR_CAP`] bytes.
    pub stderr: String,
    pub stderr_truncated: bool,
    pub elapsed: Duration,
}

impl RunOutcome {
    pub fn success(&self) -> bool {
        self.status == RunStatus::Success
    }

    /// The error sheet for a failed run; `None` on success or cancellation.
    pub fn error(&self) -> Option<ActionError> {
        let first_lines = || {
            let lines: Vec<&str> = self.stderr.lines().filter(|l| !l.trim().is_empty()).take(12).collect();
            (!lines.is_empty()).then(|| lines.join("\n"))
        };
        let detail = match &self.status {
            RunStatus::Success | RunStatus::Cancelled => return None,
            RunStatus::NotStarted(r) => r.clone(),
            RunStatus::Exited(c) => first_lines().unwrap_or_else(|| format!("The command exited with status {c}.")),
            RunStatus::Signaled(s) => first_lines().unwrap_or_else(|| format!("The command was stopped by signal {s}.")),
        };
        Some(ActionError::new(&self.action_name, detail))
    }
}

/// The processes `action` starts for `ctx`, terminal wrapping included. Pure: no I/O.
pub fn prepare(action: &Action, ctx: &Context, launcher: &Launcher) -> Result<Vec<Invocation>, ActionError> {
    let mut inv = match &action.exec {
        Exec::Command(t) => t.invocations(ctx).map_err(|e| ActionError::new(&action.name, e))?,
        Exec::NautilusScript(script) => vec![nautilus_invocation(script, ctx)],
    };
    if action.terminal {
        let Some(term) = launcher.terminal.as_ref().filter(|t| !t.is_empty()) else {
            return Err(ActionError::new(&action.name, "No terminal application was found. Set $TERMINAL or install a terminal emulator."));
        };
        for i in &mut inv {
            let mut argv = term.clone();
            argv.append(&mut i.argv);
            i.argv = argv;
        }
    }
    Ok(inv)
}

/// Nautilus: argv = the script and the selected files relative to the current folder (absolute
/// when outside it), cwd = the current folder, and the `NAUTILUS_SCRIPT_*` variables.
fn nautilus_invocation(script: &Path, ctx: &Context) -> Invocation {
    let mut argv: Vec<OsString> = vec![script.as_os_str().to_owned()];
    let mut paths = OsString::new();
    let mut uris = String::new();
    for i in &ctx.items {
        argv.push(match i.path.strip_prefix(&ctx.folder) {
            Ok(rel) if !rel.as_os_str().is_empty() => rel.as_os_str().to_owned(),
            _ => i.path.as_os_str().to_owned(),
        });
        paths.push(i.path.as_os_str());
        paths.push("\n");
        uris.push_str(&file_uri(&i.path));
        uris.push('\n');
    }
    let mut env: Vec<(OsString, OsString)> = vec![
        ("NAUTILUS_SCRIPT_SELECTED_FILE_PATHS".into(), paths),
        ("NAUTILUS_SCRIPT_SELECTED_URIS".into(), uris.into()),
        ("NAUTILUS_SCRIPT_CURRENT_URI".into(), file_uri(&ctx.folder).into()),
    ];
    if let Some(g) = ctx.window_geometry {
        env.push(("NAUTILUS_SCRIPT_WINDOW_GEOMETRY".into(), format!("{}x{}+{}+{}", g.width, g.height, g.x, g.y).into()));
    }
    Invocation { argv, cwd: ctx.folder.clone(), env }
}

#[derive(Default)]
struct Procs {
    /// (process group id, leader not yet waited for)
    groups: Vec<(i32, bool)>,
}

struct Shared {
    cancelled: AtomicBool,
    finished: AtomicBool,
    procs: Mutex<Procs>,
}

impl Shared {
    fn signal_live(&self, sig: i32) {
        let p = self.procs.lock().unwrap_or_else(|e| e.into_inner());
        for &(pgid, live) in &p.groups {
            // The leader is unreaped while `live`, so the group id can't have been reused.
            if live {
                unsafe { libc::kill(-pgid, sig) };
            }
        }
    }
}

/// A running action.
#[derive(Clone)]
pub struct RunHandle {
    shared: Arc<Shared>,
}

impl RunHandle {
    /// Stop the action: SIGTERM to each process group, SIGKILL after 2 s if still running.
    /// `on_done` still runs, with [`RunStatus::Cancelled`].
    pub fn cancel(&self) {
        if self.shared.cancelled.swap(true, Ordering::SeqCst) {
            return;
        }
        self.shared.signal_live(libc::SIGTERM);
        let shared = self.shared.clone();
        std::thread::Builder::new()
            .name("quick-action-kill".into())
            .spawn(move || {
                let end = Instant::now() + Duration::from_secs(2);
                while Instant::now() < end {
                    if shared.finished.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                shared.signal_live(libc::SIGKILL);
            })
            .ok();
    }

    pub fn is_finished(&self) -> bool {
        self.shared.finished.load(Ordering::SeqCst)
    }
}

/// Run `action` for `ctx` on a worker thread. Returns at once; `on_done` is called exactly once,
/// on the worker, when every process has exited (or nothing could start). Processes get
/// stdin/stdout from /dev/null; stderr is captured for the error sheet.
pub fn run(action: &Action, ctx: &Context, launcher: &Launcher, on_done: impl FnOnce(RunOutcome) + Send + 'static) -> RunHandle {
    let shared = Arc::new(Shared { cancelled: AtomicBool::new(false), finished: AtomicBool::new(false), procs: Mutex::new(Procs::default()) });
    let handle = RunHandle { shared: shared.clone() };
    let prepared = prepare(action, ctx, launcher);
    let (id, name) = (action.id.clone(), action.name.clone());
    let worker = move || {
        let start = Instant::now();
        let mut outcome = RunOutcome { action_id: id, action_name: name, status: RunStatus::Success, stderr: String::new(), stderr_truncated: false, elapsed: Duration::ZERO };
        match prepared {
            Err(e) => outcome.status = RunStatus::NotStarted(e.detail),
            Ok(inv) => execute(&inv, &shared, &mut outcome),
        }
        if shared.cancelled.load(Ordering::SeqCst) {
            outcome.status = RunStatus::Cancelled;
        }
        outcome.elapsed = start.elapsed();
        shared.finished.store(true, Ordering::SeqCst);
        on_done(outcome);
    };
    if let Err(e) = std::thread::Builder::new().name("quick-action".into()).spawn(worker) {
        log::error!("quick actions: can’t start a worker thread: {e}");
        handle.shared.finished.store(true, Ordering::SeqCst);
    }
    handle
}

fn spawn_error(argv0: &OsString, e: &std::io::Error) -> String {
    let p = Path::new(argv0).display().to_string();
    match e.kind() {
        std::io::ErrorKind::NotFound => format!("The program “{p}” wasn’t found."),
        std::io::ErrorKind::PermissionDenied => format!("“{p}” isn’t executable or can’t be opened."),
        _ => format!("“{p}” couldn’t be started: {e}."),
    }
}

fn command(inv: &Invocation) -> Command {
    let mut c = Command::new(&inv.argv[0]);
    c.args(&inv.argv[1..]).current_dir(&inv.cwd).envs(inv.env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).process_group(0);
    c
}

/// Wait for `pid` to exit without reaping it (so its process group id stays reserved).
fn wait_exit_nowait(pid: u32) {
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    loop {
        let r = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT) };
        if r == 0 || std::io::Error::last_os_error().raw_os_error() != Some(libc::EINTR) {
            return;
        }
    }
}

fn execute(invs: &[Invocation], shared: &Shared, out: &mut RunOutcome) {
    let buf = Arc::new(Mutex::new((Vec::<u8>::new(), false)));
    let mut children: Vec<(Child, std::sync::mpsc::Receiver<()>)> = Vec::new();
    for inv in invs {
        if shared.cancelled.load(Ordering::SeqCst) {
            break;
        }
        if !inv.cwd.is_dir() {
            out.status = RunStatus::NotStarted(format!("The folder “{}” no longer exists.", inv.cwd.display()));
            break;
        }
        log::info!("quick actions: running {}", display_argv(&inv.argv));
        let mut cmd = command(inv);
        cmd.stdout(Stdio::null()).stderr(Stdio::piped());
        // Hold the lock across spawn so cancel() can't miss a process.
        let mut procs = shared.procs.lock().unwrap_or_else(|e| e.into_inner());
        match cmd.spawn() {
            Err(e) => {
                drop(procs);
                out.status = RunStatus::NotStarted(spawn_error(&inv.argv[0], &e));
                break;
            }
            Ok(mut child) => {
                procs.groups.push((child.id() as i32, true));
                drop(procs);
                let (tx, rx) = std::sync::mpsc::channel();
                if let Some(mut err) = child.stderr.take() {
                    let buf = buf.clone();
                    std::thread::Builder::new()
                        .name("quick-action-stderr".into())
                        .spawn(move || {
                            let mut chunk = [0u8; 8192];
                            while let Ok(n) = err.read(&mut chunk) {
                                if n == 0 {
                                    break;
                                }
                                let mut b = buf.lock().unwrap_or_else(|e| e.into_inner());
                                let room = STDERR_CAP.saturating_sub(b.0.len());
                                b.0.extend_from_slice(&chunk[..n.min(room)]);
                                if n > room {
                                    b.1 = true;
                                }
                            }
                            let _ = tx.send(());
                        })
                        .ok();
                }
                children.push((child, rx));
            }
        }
    }
    let mut first_failure: Option<RunStatus> = None;
    for (child, rx) in children.iter_mut() {
        wait_exit_nowait(child.id());
        {
            let mut p = shared.procs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(g) = p.groups.iter_mut().find(|g| g.0 == child.id() as i32) {
                g.1 = false;
            }
        }
        let status = child.wait();
        // Background processes the action left behind may keep stderr open: don't wait for them.
        let _ = rx.recv_timeout(Duration::from_millis(200));
        let st = match status {
            Ok(s) if s.success() => None,
            Ok(s) => Some(match (s.code(), s.signal()) {
                (Some(c), _) => RunStatus::Exited(c),
                (None, Some(sig)) => RunStatus::Signaled(sig),
                _ => RunStatus::Exited(-1),
            }),
            Err(e) => Some(RunStatus::NotStarted(format!("The command’s status couldn’t be read: {e}."))),
        };
        if first_failure.is_none() {
            first_failure = st;
        }
    }
    if out.status == RunStatus::Success
        && let Some(f) = first_failure {
            out.status = f;
        }
    let b = buf.lock().unwrap_or_else(|e| e.into_inner());
    out.stderr = String::from_utf8_lossy(&b.0).into_owned();
    out.stderr_truncated = b.1;
}

/// Run `test` invocations for several actions at once with a shared time budget. An action passes
/// when every one of its processes exits 0 before the deadline; the rest are killed.
pub(crate) fn run_tests(jobs: Vec<(String, Vec<Invocation>)>, budget: Duration) -> Vec<(String, bool)> {
    let deadline = Instant::now() + budget;
    let mut running: Vec<(usize, Child)> = Vec::new();
    // A test that couldn't be prepared (no invocations) fails.
    let mut ok: Vec<bool> = jobs.iter().map(|(_, i)| !i.is_empty()).collect();
    for (k, (_, invs)) in jobs.iter().enumerate() {
        for inv in invs {
            let mut c = command(inv);
            c.stdout(Stdio::null()).stderr(Stdio::null());
            match c.spawn() {
                Ok(child) => running.push((k, child)),
                Err(e) => {
                    log::debug!("quick actions: test {} couldn’t start: {e}", display_argv(&inv.argv));
                    ok[k] = false;
                }
            }
        }
    }
    while !running.is_empty() {
        running.retain_mut(|(k, child)| match child.try_wait() {
            Ok(Some(s)) => {
                if !s.success() {
                    ok[*k] = false;
                }
                false
            }
            Ok(None) => true,
            Err(_) => {
                ok[*k] = false;
                false
            }
        });
        if running.is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            for (k, child) in &mut running {
                // Not yet reaped, so the group id is still ours.
                unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) };
                let _ = child.wait();
                ok[*k] = false;
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    jobs.into_iter().zip(ok).map(|((id, _), ok)| (id, ok)).collect()
}
