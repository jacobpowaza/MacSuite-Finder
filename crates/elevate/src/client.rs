//! The app side: find `pkexec` and the helper, run one request on a worker thread, and turn
//! the helper's JSON lines (or pkexec's exit status) into progress callbacks and a result.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::protocol::{ErrorCode, ErrorInfo, Event, PROTOCOL_VERSION, Progress, Request};

/// Where the helper is installed. Packagers may change it at build time with
/// `MACSUITE_FINDER_HELPER_PATH=/usr/libexec/... cargo build` (and must then also change
/// `org.freedesktop.policykit.exec.path` in the polkit policy).
pub const DEFAULT_HELPER_PATH: &str = match option_env!("MACSUITE_FINDER_HELPER_PATH") {
    Some(p) => p,
    None => "/usr/lib/macsuite-finder/macsuite-finder-helper",
};

/// Reserved action identifier for a future opt-in polkit integration.
pub const POLKIT_ACTION: &str = "dev.macsuite.Finder.modify-system-files";

/// The error type of this crate's runner: a typed code with a Finder-style message.
pub type Error = ErrorInfo;

/// Never search the user's PATH for authentication tools or accept an
/// environment-selected helper. Validate the full installation path.
fn trusted_executable(p: &Path, allow_setuid: bool) -> bool {
    use std::os::unix::fs::MetadataExt;
    p.is_absolute()
        && p.ancestors().all(|part| {
            std::fs::symlink_metadata(part).is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && if part == p {
                        m.is_file()
                            && m.mode() & 0o111 != 0
                            && (allow_setuid || m.mode() & 0o6000 == 0)
                    } else {
                        m.is_dir()
                    }
            })
        })
}

/// The helper configured when building the application.
pub fn helper_path() -> PathBuf {
    PathBuf::from(DEFAULT_HELPER_PATH)
}

/// Find pkexec in a trusted system prefix.
pub fn pkexec_path() -> Option<PathBuf> {
    ["/usr/bin/pkexec", "/usr/local/bin/pkexec", "/bin/pkexec"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| trusted_executable(p, true))
}

/// Check on a worker before offering authenticated operations.
pub fn available() -> bool {
    pkexec_path().is_some() && trusted_executable(&helper_path(), false)
}

/// The result of a successful run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Completed {
    /// Items that now exist because of the operation (copies, moved/renamed items, new
    /// folders), in request order.
    pub created: Vec<PathBuf>,
}

#[derive(Default)]
struct RunState {
    cancelled: AtomicBool,
    running: AtomicBool,
    pid: Mutex<Option<u32>>,
    stdin: Mutex<Option<ChildStdin>>,
}

/// Cancels a running operation. Cheap to clone.
#[derive(Clone, Default)]
pub struct RunHandle {
    state: Arc<RunState>,
}

impl RunHandle {
    pub fn new() -> RunHandle {
        RunHandle::default()
    }

    /// Ask the operation to stop. While the authentication dialog is still up, `pkexec` is
    /// terminated (the dialog closes); once the helper runs it stops at the next safe point and
    /// removes a partial copy. The result is then [`ErrorCode::Cancelled`] (or success, if it
    /// had already finished).
    pub fn cancel(&self) {
        self.state.cancelled.store(true, Ordering::SeqCst);
        if let Some(mut stdin) = self
            .state
            .stdin
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            let _ = stdin.write_all(b"cancel\n").and_then(|_| stdin.flush());
        }
        if let Some(pid) = *self.state.pid.lock().unwrap_or_else(|e| e.into_inner()) {
            // pkexec keeps our real uid until it starts the helper, so this is permitted then
            // and harmlessly refused (EPERM) afterwards.
            let _ = rustix::process::kill_process(
                rustix::process::Pid::from_raw(pid as i32).expect("child pid"),
                rustix::process::Signal::TERM,
            );
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancelled.load(Ordering::SeqCst)
    }
}

/// Validate before requesting authorization. Never rewrite a path through a
/// symbolic link. The helper performs the authoritative descriptor-based walk.
pub fn prepare(request: &Request) -> Result<Request, Error> {
    crate::validate::check_request(request)?;
    Ok(request.clone())
}

/// Run `request` through `pkexec <helper>` on a worker thread. `on_progress` is called on that
/// thread (at most ~10 times a second); `on_done` once at the end. Forward both to the UI's
/// event loop. Dismissing the authentication dialog gives [`ErrorCode::Cancelled`] (show
/// nothing); a refused authorization gives [`ErrorCode::NotAuthorized`].
pub fn run(
    request: Request,
    on_progress: impl Fn(&Progress) + Send + 'static,
    on_done: impl FnOnce(Result<Completed, Error>) + Send + 'static,
) -> RunHandle {
    let handle = RunHandle::new();
    let h = handle.clone();
    // Keep the completion callback available even if thread creation fails.
    let callback = Arc::new(Mutex::new(Some(on_done)));
    let worker = callback.clone();
    let spawned = std::thread::Builder::new()
        .name("elevate".into())
        .spawn(move || {
            let done = worker.lock().unwrap().take().unwrap();
            done(run_blocking(&request, &on_progress, &h));
        });
    if let Err(e) = spawned {
        let done = callback.lock().unwrap().take().unwrap();
        done(Err(
            ErrorInfo::plain(ErrorCode::HelperFailed).with_detail(e.to_string())
        ));
    }
    handle
}

/// The blocking version of [`run`] (call it from a worker thread).
pub fn run_blocking(
    request: &Request,
    on_progress: &dyn Fn(&Progress),
    handle: &RunHandle,
) -> Result<Completed, Error> {
    crate::validate::check_request(request)?;
    let helper = helper_path();
    if !trusted_executable(&helper, false) {
        return Err(ErrorInfo::plain(ErrorCode::HelperMissing)
            .with_detail(format!("{} is not installed", helper.display())));
    }
    let Some(pkexec) = pkexec_path() else {
        return Err(
            ErrorInfo::plain(ErrorCode::HelperMissing).with_detail("pkexec is not installed")
        );
    };
    run_with(request, on_progress, handle, &pkexec, &helper)
}

/// Separate the transport so tests need neither an installation nor polkit.
fn run_with(
    request: &Request,
    on_progress: &dyn Fn(&Progress),
    handle: &RunHandle,
    pkexec: &Path,
    helper: &Path,
) -> Result<Completed, Error> {
    if handle.state.running.swap(true, Ordering::SeqCst) {
        return Err(ErrorInfo::plain(ErrorCode::InvalidRequest)
            .with_detail("A RunHandle may only be used once."));
    }
    if handle.is_cancelled() {
        return Err(ErrorInfo::plain(ErrorCode::Cancelled));
    }
    let mut line = serde_json::to_vec(&request).expect("requests serialize");
    line.push(b'\n');
    if line.len() > crate::protocol::MAX_REQUEST_BYTES {
        return Err(ErrorInfo::plain(ErrorCode::RequestTooLarge));
    }

    let mut child = Command::new(pkexec)
        .arg(helper)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            ErrorInfo::plain(ErrorCode::HelperMissing)
                .with_detail(format!("{}: {e}", pkexec.display()))
        })?;
    let st = &handle.state;
    *st.pid.lock().unwrap_or_else(|e| e.into_inner()) = Some(child.id());
    if handle.is_cancelled() {
        handle.cancel();
    }
    let mut stderr = child.stderr.take().expect("piped");
    let err_reader = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut v);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        String::from_utf8_lossy(&v).trim().to_string()
    });

    let mut started = false;
    let mut done = None;
    let mut reader = BufReader::new(child.stdout.take().expect("piped"));
    let mut protocol_error = None;
    loop {
        let mut buf = Vec::new();
        match (&mut reader).take(8 << 20).read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) if buf.last() == Some(&b'\n') => {}
            _ => {
                protocol_error =
                    Some("Incomplete or oversized response from the helper.".to_string());
                break;
            }
        }
        match serde_json::from_slice::<Event>(&buf) {
            Ok(Event::Started { version }) if !started && version == PROTOCOL_VERSION => {
                // Do not send any paths or instructions until version negotiation
                // succeeds. After this point we cancel cooperatively, never by PID.
                st.pid.lock().unwrap().take();
                started = true;
                if handle.is_cancelled() {
                    break;
                }
                let mut stdin = child.stdin.take().expect("piped");
                if let Err(e) = stdin.write_all(&line).and_then(|_| stdin.flush()) {
                    protocol_error = Some(e.to_string());
                    break;
                }
                *st.stdin.lock().unwrap() = Some(stdin);
                if handle.is_cancelled() {
                    handle.cancel();
                }
            }
            Ok(Event::Progress(p)) if started && done.is_none() => on_progress(&p),
            Ok(Event::Done { created, error }) if started && done.is_none() => {
                done = Some((created, error))
            }
            _ => {
                protocol_error = Some("Unexpected response from the helper.".to_string());
                break;
            }
        }
    }
    // Clear PID before wait() allows it to be reused by another process.
    st.pid.lock().unwrap().take();
    st.stdin.lock().unwrap().take();
    child.stdin.take();
    drop(reader);
    let status = child.wait();
    let stderr = err_reader.join().unwrap_or_default();
    let code = status.as_ref().ok().and_then(|s| s.code());
    if protocol_error.is_none()
        && let Some((created, error)) = done
    {
        match (code, error) {
            (Some(0), None) => return Ok(Completed { created }),
            (Some(1 | 2), Some(e)) => return Err(e),
            _ => {
                protocol_error =
                    Some("The helper’s result did not match its exit status.".to_string())
            }
        }
    }
    let detail = |what: &str| {
        if stderr.is_empty() {
            what.to_string()
        } else {
            format!("{what}: {stderr}")
        }
    };
    Err(match code {
        _ if handle.is_cancelled() => ErrorInfo::plain(ErrorCode::Cancelled),
        Some(126) if !started => ErrorInfo::plain(ErrorCode::Cancelled)
            .with_detail(detail("the authentication dialog was dismissed")),
        Some(127) if !started => {
            if stderr.contains("No authentication agent") {
                ErrorInfo::new(
                    ErrorCode::NotAuthorized,
                    "The operation can’t be completed because no authentication agent is running.",
                )
                .with_detail(stderr)
            } else {
                ErrorInfo::plain(ErrorCode::NotAuthorized).with_detail(detail("not authorized"))
            }
        }
        _ => ErrorInfo::plain(ErrorCode::HelperFailed).with_detail(
            match (&protocol_error, &status) {
                (Some(p), _) => p.clone(),
                (None, Ok(s)) => detail(&format!("the helper exited with {s}")),
                (None, Err(e)) => detail(&e.to_string()),
            },
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Op;

    fn stand_in(
        script: &str,
        progress: &dyn Fn(&Progress),
        handle: &RunHandle,
    ) -> Result<Completed, Error> {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("fixture.sh");
        std::fs::write(&file, script).unwrap();
        let request = Request::new(Op::MakeDir {
            parent: dir.path().into(),
            name: "Folder".into(),
        });
        run_with(&request, progress, handle, Path::new("/bin/sh"), &file)
    }

    #[test]
    fn request_only_sent_after_handshake() {
        let result = stand_in(
            r#"echo '{"event":"started","version":1}'
        read -r line || exit 2
        echo '{"event":"progress","items_done":1,"items_total":1,"bytes_done":0,"bytes_total":0}'
        echo '{"event":"done","created":["Folder"]}'"#,
            &|p| assert_eq!(p.items_done, 1),
            &RunHandle::new(),
        )
        .unwrap();
        assert_eq!(result.created, [PathBuf::from("Folder")]);
    }

    #[test]
    fn cannot_report_success_on_bad_handshake_or_failed_exit() {
        for script in [
            r#"echo '{"event":"started","version":2}'
               read -r line
               echo '{"event":"done"}'"#,
            r#"echo '{"event":"done"}'"#,
            r#"echo '{"event":"started","version":1}'
               read -r line
               echo '{"event":"done"}'
               exit 1"#,
            r#"echo '{"event":"started","version":1}'
               read -r line
               echo '{"event":"done"}'
               echo '{"event":"done"}'"#,
        ] {
            assert_eq!(
                stand_in(script, &|_| (), &RunHandle::new())
                    .unwrap_err()
                    .code,
                ErrorCode::HelperFailed
            );
        }
    }

    #[test]
    fn denied_and_cancelled_are_distinct() {
        for (script, code) in [
            ("exit 126", ErrorCode::Cancelled),
            ("exit 127", ErrorCode::NotAuthorized),
        ] {
            assert_eq!(
                stand_in(script, &|_| (), &RunHandle::new())
                    .unwrap_err()
                    .code,
                code
            );
        }
        let handle = RunHandle::new();
        let error=stand_in(r#"echo '{"event":"started","version":1}'
            read -r line
            echo '{"event":"progress","items_done":1,"items_total":2,"bytes_done":0,"bytes_total":0}'
            read -r cancel
            [ "$cancel" = cancel ] || exit 3
            echo '{"event":"done","error":{"code":"cancelled","message":"Stopped."}}'
            exit 1"#,&|_| { handle.cancel(); handle.cancel(); },&handle).unwrap_err();
        assert_eq!(error.message, "Stopped.");
        assert_eq!(error.code, ErrorCode::Cancelled);
    }

    #[test]
    fn asynchronous_invalid_request_still_completes() {
        let (tx, rx) = std::sync::mpsc::channel();
        run(
            Request::new(Op::Delete { paths: vec![] }),
            |_| panic!("unexpected progress"),
            move |result| tx.send(result).unwrap(),
        );
        assert_eq!(
            rx.recv_timeout(std::time::Duration::from_secs(5))
                .unwrap()
                .unwrap_err()
                .code,
            ErrorCode::InvalidRequest
        );
    }
}
