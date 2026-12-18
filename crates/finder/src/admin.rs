//! The unprivileged job always runs first. Retain only operations the helper can
//! represent exactly. Never replay a sequence, conflict resolution or a partial batch.
use crate::alert::Alert;
use crate::browser::{AlertKind, AppMsg};
use crate::jobs::{JobInfo, Jobs, OpsMsg};
use elevate::{Op, Request};
use fsx::{JobKind, JobSpec};
use platform::{Waker, WindowId};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone)]
pub enum Retry {
    Known(Op),
    NewFolder(PathBuf),
}

impl Retry {
    pub fn from_job(spec: &JobSpec) -> Option<Self> {
        let op = match spec {
            JobSpec::Copy { sources, dest_dir }
                if sources.len() == 1 && sources[0].parent() != Some(dest_dir.as_path()) =>
            {
                Op::Copy {
                    srcs: sources.clone(),
                    dest_dir: dest_dir.clone(),
                }
            }
            JobSpec::Move { sources, dest_dir } if sources.len() == 1 => Op::Move {
                srcs: sources.clone(),
                dest_dir: dest_dir.clone(),
            },
            JobSpec::Rename { path, new_name } => Op::Rename {
                path: path.clone(),
                new_name: new_name.into(),
            },
            JobSpec::NewFolder { parent, .. } => return Some(Self::NewFolder(parent.clone())),
            JobSpec::Trash { items } | JobSpec::DeleteImmediately { items } if items.len() == 1 => {
                Op::Delete {
                    paths: items.clone(),
                }
            }
            JobSpec::SetPermissions {
                items,
                recursive: false,
            } => {
                let [(path, fsx::ModeChange::Set(mode))] = items.as_slice() else {
                    return None;
                };
                Op::SetMode {
                    path: path.clone(),
                    mode: *mode,
                }
            }
            _ => return None,
        };
        Some(Self::Known(op))
    }

    fn resolve(self, failed: &Path) -> Option<Request> {
        let op = match self {
            Self::Known(op) => op,
            Self::NewFolder(parent) if failed.parent() == Some(parent.as_path()) => Op::MakeDir {
                parent,
                name: failed.file_name()?.to_owned(),
            },
            _ => return None,
        };
        elevate::prepare(&Request::new(op)).ok()
    }

    // All stat calls, including capability discovery, run off the UI thread.
    pub fn check(self, failed: &Path) -> Option<Request> {
        if !elevate::available() {
            return None;
        }
        let req = self.resolve(failed)?;
        let foreign = |path: &Path| {
            std::fs::symlink_metadata(path).is_ok_and(|m| m.uid() != unsafe { libc::geteuid() })
        };
        let owned_by_other = match &req.op {
            Op::Copy { srcs, dest_dir } | Op::Move { srcs, dest_dir } => {
                foreign(&srcs[0]) || foreign(dest_dir)
            }
            Op::MakeDir { parent, .. } => foreign(parent),
            Op::Rename { path, .. } | Op::SetMode { path, .. } => foreign(path),
            Op::Delete { paths } => foreign(&paths[0]),
            _ => false,
        };
        owned_by_other.then_some(req)
    }
}

fn describe(request: &Request) -> String {
    match &request.op {
        Op::Copy { srcs, dest_dir } => format!(
            "Copy “{}” into “{}”.",
            srcs[0].display(),
            dest_dir.display()
        ),
        Op::Move { srcs, dest_dir } => format!(
            "Move “{}” into “{}”.",
            srcs[0].display(),
            dest_dir.display()
        ),
        Op::Rename { path, new_name } => format!(
            "Rename “{}” to “{}”.",
            path.display(),
            new_name.to_string_lossy()
        ),
        Op::Delete { paths } => format!(
            "Permanently delete “{}”. You can’t undo this action.",
            paths[0].display()
        ),
        Op::MakeDir { parent, name } => format!("Create “{}”.", parent.join(name).display()),
        Op::SetMode { path, .. } | Op::SetOwner { path, .. } => {
            format!("Change permissions for “{}”.", path.display())
        }
    }
}

/// The Authenticate sheet for a failed operation. `title` is the error sheet's own sentence
/// ("“x” can’t be moved because you don’t have permission to access “/etc”."); the message says
/// what authenticating will do.
pub fn offer(key: u64, request: Request, title: String) -> Alert<AlertKind> {
    let message = format!("{} You can authenticate as an administrator to do it anyway.", describe(&request));
    Alert::new(AlertKind::Authenticate { key, request }, title, message)
        .buttons(&["Cancel", "Authenticate…"], Some(1), Some(0))
        .caution()
}

/// How a folder is named in a permission sentence: by its name, as Finder does, except the
/// top-level system folders, which read better as paths (“/etc”, “/opt”, the spec's example).
fn folder_label(dir: &Path) -> String {
    match dir.file_name() {
        Some(n) if dir.parent() != Some(Path::new("/")) => n.to_string_lossy().into_owned(),
        _ => dir.to_string_lossy().into_owned(),
    }
}

/// Finder's sentence for a permission error, by operation. fsx reports every EACCES/EPERM as
/// “The item “x” can’t be opened because you don’t have permission to see its contents.”, which
/// is only right for reading. `path` is the item the error is about, `dest` the job's destination
/// folder (copies: an error outside it is a source that can't be read, which keeps fsx's text).
/// None: keep fsx's message.
pub fn permission_message(kind: JobKind, path: &Path, dest: Option<&Path>) -> Option<String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
    let folder = folder_label(path.parent()?);
    let tail = format!("because you don’t have permission to access “{folder}”.");
    let (subject, verb) = match kind {
        JobKind::NewFolder => (format!("The folder “{name}”"), "created"),
        JobKind::CreateFile => (format!("The document “{name}”"), "created"),
        JobKind::MakeAlias => (format!("The alias “{name}”"), "created"),
        JobKind::Compress => (format!("The archive “{name}”"), "created"),
        JobKind::Copy if dest.is_some_and(|d| path.starts_with(d)) => (format!("“{name}”"), "copied"),
        JobKind::Duplicate => (format!("“{name}”"), "duplicated"),
        JobKind::Extract if dest.is_none_or(|d| path.starts_with(d)) => (format!("“{name}”"), "extracted"),
        JobKind::Move | JobKind::PutBack => (format!("“{name}”"), "moved"),
        JobKind::Rename => (format!("“{name}”"), "renamed"),
        JobKind::Trash => (format!("“{name}”"), "moved to the Trash"),
        JobKind::DeleteImmediately | JobKind::EmptyTrash => (format!("“{name}”"), "deleted"),
        JobKind::SetPermissions => return Some(format!("The permissions of “{name}” can’t be changed because you aren’t its owner.")),
        _ => return None,
    };
    Some(format!("{subject} can’t be {verb} {tail}"))
}

/// The sheet text for a job error: Finder's sentence for permission errors, fsx's otherwise.
pub fn error_text(kind: JobKind, e: &fsx::FsError, dest: Option<&Path>) -> String {
    match e.code {
        fsx::ErrorCode::PermissionDenied => permission_message(kind, &e.path, dest).unwrap_or_else(|| e.message.clone()),
        _ => e.message.clone(),
    }
}

/// Whether authenticated operations are installed (`None` until checked on a worker by
/// [`probe`]). Scripted runs (`MACSUITE_SCRIPT`) can set `MACSUITE_SCRIPT_ADMIN=1` to show the
/// controls without an installation, for screenshots; requests still go through `elevate`, which
/// checks the installation again and fails with “not installed”.
pub fn available() -> Option<bool> {
    AVAILABLE.get().copied()
}

static AVAILABLE: OnceLock<bool> = OnceLock::new();
static ACCOUNTS: OnceLock<Accounts> = OnceLock::new();

/// Users and groups offered by Get Info's owner and group pop-ups (read with the probe).
#[derive(Default)]
pub struct Accounts {
    pub users: Vec<(u32, String)>,
    pub groups: Vec<(u32, String)>,
}

pub fn accounts() -> Option<&'static Accounts> {
    ACCOUNTS.get()
}

/// Check once, on a worker, whether authentication is available, and read the account lists.
/// Sends [`AppMsg::AdminProbed`] when done.
pub fn probe(waker: Waker) {
    if AVAILABLE.get().is_some() {
        return;
    }
    static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new().name("admin-probe".into()).spawn(move || {
        let scripted = std::env::var_os("MACSUITE_SCRIPT").is_some() && std::env::var("MACSUITE_SCRIPT_ADMIN").as_deref() == Ok("1");
        let _ = ACCOUNTS.set(read_accounts());
        let _ = AVAILABLE.set(scripted || elevate::available());
        waker.send(AppMsg::AdminProbed);
    });
    if spawned.is_err() {
        let _ = AVAILABLE.set(false);
    }
}

/// Human users (uid 1000–59999), root, and every group, from the local account files.
fn read_accounts() -> Accounts {
    let parse = |path: &str, keep: &dyn Fn(u32) -> bool| -> Vec<(u32, String)> {
        let mut v: Vec<(u32, String)> = std::fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let mut f = l.split(':');
                let name = f.next()?.to_string();
                let id = f.nth(1)?.parse::<u32>().ok()?;
                (!name.is_empty() && !name.starts_with('#') && keep(id)).then_some((id, name))
            })
            .collect();
        v.sort_by(|a, b| a.1.cmp(&b.1));
        v.dedup_by_key(|a| a.0);
        v
    };
    Accounts { users: parse("/etc/passwd", &|id| id == 0 || (1000..60000).contains(&id)), groups: parse("/etc/group", &|id| id != 65534) }
}

/// Get Info: the request that changes `path`'s permission bits. The helper refuses setuid and
/// setgid bits, so they must not be set here either.
pub fn mode_request(path: &Path, mode: u32) -> Result<Request, elevate::ErrorInfo> {
    elevate::prepare(&Request::new(Op::SetMode { path: path.to_path_buf(), mode }))
}

/// Get Info: the request that changes `path`'s owner and/or group.
pub fn owner_request(path: &Path, uid: Option<u32>, gid: Option<u32>) -> Result<Request, elevate::ErrorInfo> {
    elevate::prepare(&Request::new(Op::SetOwner { path: path.to_path_buf(), uid, gid }))
}

impl Jobs {
    pub fn authenticate(&mut self, owner: WindowId, key: u64, request: Request, waker: Waker) {
        let Some(job) = self.stop_for_auth(key) else {
            return;
        };
        let kind = job.kind;
        let after = job.after;
        let title = job.title.clone();
        // Engine ids increase from 1. Isolate authenticated progress from the engine.
        let id = u64::MAX - key;
        let sink = waker.clone();
        let handle = elevate::run(
            request,
            move |pr| {
                let progress = fsx::Progress {
                    job_id: id,
                    kind,
                    phase: fsx::Phase::Running,
                    total_bytes: pr.bytes_total,
                    done_bytes: pr.bytes_done,
                    total_items: pr.items_total,
                    done_items: pr.items_done,
                    current: pr.current.clone().unwrap_or_default(),
                    bytes_per_sec: 0.,
                    eta: None,
                };
                sink.send(AppMsg::Ops(OpsMsg::Progress(progress)));
            },
            move |result| waker.send(AppMsg::Ops(OpsMsg::Authenticated(id, result))),
        );
        self.jobs.insert(
            id,
            JobInfo {
                dest: None,
                owner: Some(owner),
                title,
                started: Instant::now(),
                progress: None,
                multiple_items: false,
                after,
                kind: if kind == JobKind::Trash {
                    JobKind::DeleteImmediately
                } else {
                    kind
                },
                extraction: None,
                retry: None,
                authenticated: Some(handle),
            },
        );
    }
}

pub fn confirm(key: u64, request: Request) -> Alert<AlertKind> {
    let message = describe(&request);
    Alert::new(
        AlertKind::ConfirmAdminDelete { key, request },
        "Are you sure you want to delete this item immediately?",
        message,
    )
    .buttons(&["Cancel", "Delete"], Some(0), Some(0))
    .destructive(1)
    .caution()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_only_the_original_operation() {
        let src = PathBuf::from("/tmp/item");
        let dest_dir = PathBuf::from("/tmp/folder");
        let copy = JobSpec::Copy {
            sources: vec![src.clone()],
            dest_dir: dest_dir.clone(),
        };
        let r = Retry::from_job(&copy)
            .unwrap()
            .resolve(Path::new("/tmp/other"))
            .unwrap();
        assert_eq!(
            r.op,
            Op::Copy {
                srcs: vec![src.clone()],
                dest_dir: dest_dir.clone()
            }
        );
        assert!(
            Retry::from_job(&JobSpec::Trash {
                items: vec![src.clone(), dest_dir.clone()]
            })
            .is_none()
        );
        assert!(
            Retry::from_job(&JobSpec::SetPermissions {
                items: vec![(src.clone(), fsx::ModeChange::Set(0o4755))],
                recursive: false
            })
            .unwrap()
            .resolve(&src)
            .is_none()
        );
        assert!(
            Retry::from_job(&JobSpec::Copy {
                sources: vec![src.clone()],
                dest_dir: "/tmp".into()
            })
            .is_none()
        );
        let new = Retry::from_job(&JobSpec::NewFolder {
            parent: dest_dir.clone(),
            name: None,
        })
        .unwrap();
        assert!(new.clone().resolve(&src).is_none());
        assert_eq!(
            new.resolve(&dest_dir.join("untitled folder 2")).unwrap().op,
            Op::MakeDir {
                parent: dest_dir,
                name: "untitled folder 2".into()
            }
        );
    }
    #[test]
    fn permission_sentences_follow_the_operation() {
        let p = |k, path: &str, dest: Option<&str>| permission_message(k, Path::new(path), dest.map(Path::new));
        assert_eq!(p(JobKind::Move, "/etc/x", Some("/etc")).unwrap(), "“x” can’t be moved because you don’t have permission to access “/etc”.");
        assert_eq!(p(JobKind::NewFolder, "/srv/ro/untitled folder", None).unwrap(), "The folder “untitled folder” can’t be created because you don’t have permission to access “ro”.");
        assert_eq!(p(JobKind::Trash, "/opt/a b", None).unwrap(), "“a b” can’t be moved to the Trash because you don’t have permission to access “/opt”.");
        // A copy that can't read its source keeps fsx's “can’t be opened” sentence.
        assert!(p(JobKind::Copy, "/root/secret", Some("/tmp")).is_none());
        assert!(p(JobKind::Copy, "/etc/secret", Some("/etc")).is_some());
        if let Some(home) = crate::model::home_dir() {
            let f = home.join("Locked/untitled folder");
            assert_eq!(permission_message(JobKind::NewFolder, &f, None).unwrap(), "The folder “untitled folder” can’t be created because you don’t have permission to access “Locked”.");
        }
        let e = fsx::FsError::from_io(&std::io::Error::from_raw_os_error(libc::EACCES), Path::new("/srv/ro/untitled folder"));
        assert!(e.message.contains("can’t be opened"));
        assert_eq!(error_text(JobKind::NewFolder, &e, None), "The folder “untitled folder” can’t be created because you don’t have permission to access “ro”.");
        assert_eq!(error_text(JobKind::Sequence, &e, None), e.message);
    }

    #[test]
    fn get_info_requests_are_exact_and_validated() {
        let r = mode_request(Path::new("/etc/hosts"), 0o644).unwrap();
        assert_eq!(r.op, Op::SetMode { path: PathBuf::from("/etc/hosts"), mode: 0o644 });
        let r = owner_request(Path::new("/srv/data"), Some(1000), None).unwrap();
        assert_eq!(r.op, Op::SetOwner { path: PathBuf::from("/srv/data"), uid: Some(1000), gid: None });
        let r = owner_request(Path::new("/srv/data"), None, Some(100)).unwrap();
        assert_eq!(r.op, Op::SetOwner { path: PathBuf::from("/srv/data"), uid: None, gid: Some(100) });
        // Relative paths and setuid bits are refused before any authentication.
        assert!(mode_request(Path::new("etc/hosts"), 0o644).is_err());
        assert!(mode_request(Path::new("/usr/bin/x"), 0o4755).is_err());
    }

    #[test]
    fn deletion_requires_second_confirmation_with_cancel_as_default() {
        let req = Request::new(Op::Delete {
            paths: vec![PathBuf::from("/tmp/test")],
        });
        let ask = offer(7, req.clone(), "“test” can’t be deleted because you don’t have permission to access “/tmp”.".into());
        assert_eq!(ask.default, Some(1));
        let second = confirm(7, req);
        assert_eq!(second.default, second.cancel);
        assert_eq!(second.destructive, Some(1));
    }
}
