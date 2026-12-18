//! Running the `git` binary: environment hygiene, idle priority, time budget, kill on timeout.

use std::ffi::{OsStr, OsString};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::StatusConfig;
use crate::discover::RepoInfo;
use crate::porcelain;
use crate::status::{FolderStatus, Unavailable};

/// Finds an executable `git` on `$PATH` (no subprocess).
pub fn find_git() -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .filter(|d| d.is_absolute())
        .map(|d| d.join("git"))
        .find(|p| is_executable(p))
}

/// The git to use for `config`: `git_program` (made absolute, since git runs in the work tree)
/// if it is executable, else a `$PATH` search.
pub(crate) fn resolve(config: &StatusConfig) -> Option<PathBuf> {
    match &config.git_program {
        Some(p) => {
            let abs = if p.is_absolute() {
                p.clone()
            } else {
                std::env::current_dir().ok()?.join(p)
            };
            is_executable(&abs).then_some(abs)
        }
        None => find_git(),
    }
}

fn is_executable(p: &Path) -> bool {
    std::fs::metadata(p)
        .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Lowers the calling thread's CPU and I/O priority (nice 19, I/O class idle). Processes
/// spawned from this thread inherit both. Failures are ignored: priority is an optimisation.
pub(crate) fn lower_thread_priority() {
    // SAFETY: plain syscalls on the calling thread's own id.
    unsafe {
        let tid = libc::syscall(libc::SYS_gettid) as libc::id_t;
        libc::setpriority(libc::PRIO_PROCESS, tid, 19);
        const IOPRIO_WHO_PROCESS: libc::c_long = 1;
        const IOPRIO_CLASS_IDLE: libc::c_long = 3;
        const IOPRIO_CLASS_SHIFT: libc::c_long = 13;
        libc::syscall(
            libc::SYS_ioprio_set,
            IOPRIO_WHO_PROCESS,
            tid as libc::c_long,
            IOPRIO_CLASS_IDLE << IOPRIO_CLASS_SHIFT,
        );
    }
}

#[derive(Debug)]
pub(crate) enum RunError {
    NotFound,
    TimedOut,
    Cancelled,
    Failed { code: Option<i32>, stderr: String },
    Io(io::Error),
}

pub(crate) struct Output {
    pub stdout: Vec<u8>,
    pub code: i32,
}

/// Environment variables that would redirect git away from the repository we discovered.
const SCRUB_ENV: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_CONFIG",
    "GIT_EXTERNAL_DIFF",
    "GIT_TRACE",
    "GIT_TRACE2",
    "GIT_TRACE2_EVENT",
    "GIT_TRACE2_PERF",
    "GIT_FLUSH",
];

/// Runs `program args…` in `cwd` with a hard deadline. The child gets its own process group so
/// that on timeout or cancellation the whole group (git and anything it started) is killed.
/// Exit codes listed in `ok_codes` count as success.
pub(crate) fn run(
    program: &Path,
    cwd: &Path,
    args: &[OsString],
    deadline: Instant,
    cancel: &AtomicBool,
    ok_codes: &[i32],
) -> Result<Output, RunError> {
    let mut cmd = Command::new(program);
    cmd.current_dir(cwd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_PAGER", "cat")
        .env("PAGER", "cat")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("GIT_LITERAL_PATHSPECS", "1");
    for k in SCRUB_ENV {
        cmd.env_remove(k);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(RunError::NotFound),
        Err(e) => return Err(RunError::Io(e)),
    };
    let result = collect(&mut child, deadline, cancel);
    if result.is_err() {
        kill_group(&mut child);
    }
    let (stdout, stderr) = result?;
    let status = wait_until(&mut child, deadline, cancel)?;
    let code = status.code();
    match code {
        Some(c) if ok_codes.contains(&c) => Ok(Output { stdout, code: c }),
        _ => Err(RunError::Failed {
            code,
            stderr: String::from_utf8_lossy(&stderr).trim().to_string(),
        }),
    }
}

fn kill_group(child: &mut Child) {
    // SAFETY: signals the process group we created for this child (pgid == child pid).
    unsafe {
        libc::kill(-(child.id() as libc::pid_t), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

const STDERR_CAP: usize = 16 * 1024;
const SLICE: Duration = Duration::from_millis(50);

/// Reads stdout and stderr until both close, the deadline passes, or `cancel` is set.
fn collect(
    child: &mut Child,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<(Vec<u8>, Vec<u8>), RunError> {
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    while out_pipe.is_some() || err_pipe.is_some() {
        if cancel.load(Ordering::Relaxed) {
            return Err(RunError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(RunError::TimedOut);
        }
        let wait = (deadline - now).min(SLICE);
        let mut fds = Vec::with_capacity(2);
        if let Some(p) = &out_pipe {
            fds.push(libc::pollfd {
                fd: p.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        if let Some(p) = &err_pipe {
            fds.push(libc::pollfd {
                fd: p.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
        }
        // SAFETY: `fds` is a valid array of pollfd for the duration of the call.
        let n = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                wait.as_millis().max(1) as i32,
            )
        };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(RunError::Io(e));
        }
        for fd in &fds {
            if fd.revents == 0 {
                continue;
            }
            let is_out = out_pipe.as_ref().is_some_and(|p| p.as_raw_fd() == fd.fd);
            let read = if is_out {
                out_pipe.as_mut().map(|p| p.read(&mut buf))
            } else {
                err_pipe.as_mut().map(|p| p.read(&mut buf))
            };
            match read {
                Some(Ok(0)) | None => {
                    if is_out {
                        out_pipe = None
                    } else {
                        err_pipe = None
                    }
                }
                Some(Ok(k)) => {
                    if is_out {
                        stdout.extend_from_slice(&buf[..k]);
                    } else if stderr.len() < STDERR_CAP {
                        stderr.extend_from_slice(&buf[..k.min(STDERR_CAP - stderr.len())]);
                    }
                }
                Some(Err(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Some(Err(e)) => return Err(RunError::Io(e)),
            }
        }
    }
    Ok((stdout, stderr))
}

fn wait_until(
    child: &mut Child,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<std::process::ExitStatus, RunError> {
    loop {
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s),
            Ok(None) => {}
            Err(e) => {
                kill_group(child);
                return Err(RunError::Io(e));
            }
        }
        if cancel.load(Ordering::Relaxed) {
            kill_group(child);
            return Err(RunError::Cancelled);
        }
        if Instant::now() >= deadline {
            kill_group(child);
            return Err(RunError::TimedOut);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// One folder to report on in a status run.
pub(crate) struct FolderRequest {
    /// As the caller passed it (echoed back in the result).
    pub folder: PathBuf,
    /// Relative to the work tree; empty for the root.
    pub rel: PathBuf,
}

/// Runs one `git status` for all `folders` of `repo` (pathspecs limit the scan to them) and
/// splits the result per folder.
pub(crate) fn status(
    git: &Path,
    repo: &RepoInfo,
    folders: &[FolderRequest],
    config: &StatusConfig,
    cancel: &AtomicBool,
) -> Result<Vec<FolderStatus>, StatusError> {
    let deadline = Instant::now() + config.time_budget;
    let mut args: Vec<OsString> = vec!["--no-optional-locks".into()];
    if !config.trust_repo_config {
        args.extend(neutralising_overrides(
            git,
            repo,
            deadline,
            cancel,
            config.time_budget,
        )?);
    }
    args.extend(
        [
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
            "--branch",
        ]
        .map(OsString::from),
    );
    if !config.ahead_behind {
        args.push("--no-ahead-behind".into());
    }
    if config.report_ignored {
        args.push("--ignored=matching".into());
    }
    args.push("--".into());
    args.extend(pathspecs(folders));
    let budget = config.time_budget;
    let out = run(git, repo.work_tree(), &args, deadline, cancel, &[0])
        .map_err(|e| StatusError::from_run(e, budget))?;
    let parsed = porcelain::parse(&out.stdout)
        .map_err(|detail| StatusError::Unavailable(Unavailable::Failed { detail }))?;
    Ok(folders
        .iter()
        .map(|f| {
            FolderStatus::from_entries(
                f.folder.clone(),
                &f.rel,
                &parsed.entries,
                parsed.branch.clone(),
            )
        })
        .collect())
}

/// Minimal pathspec set: the root alone covers everything; folders inside another requested
/// folder are dropped.
fn pathspecs(folders: &[FolderRequest]) -> Vec<OsString> {
    let mut rels: Vec<&Path> = folders.iter().map(|f| f.rel.as_path()).collect();
    rels.sort();
    rels.dedup();
    if rels.iter().any(|r| r.as_os_str().is_empty()) {
        return vec![".".into()];
    }
    let mut kept: Vec<&Path> = Vec::new();
    for r in rels {
        if !kept.iter().any(|k| r.starts_with(k)) {
            kept.push(r);
        }
    }
    kept.into_iter().map(|p| p.as_os_str().to_owned()).collect()
}

pub(crate) enum StatusError {
    Unavailable(Unavailable),
    GitMissing,
    Cancelled,
}

impl StatusError {
    fn from_run(e: RunError, budget: Duration) -> Self {
        match e {
            RunError::NotFound => StatusError::GitMissing,
            RunError::Cancelled => StatusError::Cancelled,
            RunError::TimedOut => StatusError::Unavailable(Unavailable::TimedOut { budget }),
            RunError::Failed { code, stderr } => StatusError::Unavailable(Unavailable::Failed {
                detail: if stderr.is_empty() {
                    format!("git exited with status {code:?}")
                } else {
                    stderr
                },
            }),
            RunError::Io(e) => StatusError::Unavailable(Unavailable::Failed {
                detail: e.to_string(),
            }),
        }
    }
}

/// `git status` can run commands named in the repository's own config: `core.fsmonitor` hooks
/// and clean filters (`filter.<driver>.clean`/`.process`, applied to stat-dirty files). A
/// repository unpacked from an archive or found on a USB stick is owned by the user, so git's
/// `safe.directory` check does not protect against that. Repository-scoped (local/worktree)
/// definitions are overridden with empty values; system and global config stay trusted, so
/// git-lfs and the built-in fsmonitor daemon keep working.
fn neutralising_overrides(
    git: &Path,
    repo: &RepoInfo,
    deadline: Instant,
    cancel: &AtomicBool,
    budget: Duration,
) -> Result<Vec<OsString>, StatusError> {
    let args: Vec<OsString> = [
        "config",
        "--show-scope",
        "--includes",
        "--null",
        "--get-regexp",
        r"^(filter\..*\.(clean|process)|core\.fsmonitor)$",
    ]
    .map(OsString::from)
    .to_vec();
    // Exit status 1 = no matching keys.
    let out = run(git, repo.work_tree(), &args, deadline, cancel, &[0, 1])
        .map_err(|e| StatusError::from_run(e, budget))?;
    if out.code == 1 {
        return Ok(Vec::new());
    }
    let mut overrides = Vec::new();
    let mut it = out.stdout.split(|&b| b == 0);
    while let (Some(scope), Some(kv)) = (it.next(), it.next()) {
        if !matches!(scope, b"local" | b"worktree") {
            continue;
        }
        let (key, value) = match kv.iter().position(|&b| b == b'\n') {
            Some(i) => (&kv[..i], &kv[i + 1..]),
            None => (kv, &b""[..]),
        };
        if key.eq_ignore_ascii_case(b"core.fsmonitor") {
            let builtin = matches!(
                value.to_ascii_lowercase().as_slice(),
                b"true" | b"yes" | b"on" | b"1"
            );
            if !builtin {
                overrides.push(OsString::from("-c"));
                overrides.push(OsString::from("core.fsmonitor=false"));
            }
            continue;
        }
        // filter.<driver>.clean / .process; the driver name sits between the first and last dot.
        let Some(driver) = key
            .strip_prefix(b"filter.")
            .and_then(|r| r.rsplit_once_dot())
        else {
            continue;
        };
        if driver.contains(&b'=') || driver.contains(&b'\n') || driver.is_empty() {
            return Err(StatusError::Unavailable(Unavailable::UnsafeConfig {
                detail: format!("filter driver {:?}", String::from_utf8_lossy(driver)),
            }));
        }
        for (suffix, val) in [(".clean=", ""), (".process=", ""), (".required=", "false")] {
            let mut kvo = b"filter.".to_vec();
            kvo.extend_from_slice(driver);
            kvo.extend_from_slice(suffix.as_bytes());
            kvo.extend_from_slice(val.as_bytes());
            overrides.push(OsString::from("-c"));
            overrides.push(OsStr::from_bytes(&kvo).to_owned());
        }
    }
    Ok(overrides)
}

trait RsplitDot {
    fn rsplit_once_dot(&self) -> Option<&[u8]>;
}

impl RsplitDot for [u8] {
    /// `"a.b.clean"` → `"a.b"`.
    fn rsplit_once_dot(&self) -> Option<&[u8]> {
        let i = self.iter().rposition(|&b| b == b'.')?;
        Some(&self[..i])
    }
}
