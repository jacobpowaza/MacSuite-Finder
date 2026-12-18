//! Running helper programs (thumbnailers, `gsettings`, `gio`, `umount`) with a timeout and
//! optional cancellation. All functions here block the calling thread until the program exits.

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// What a finished helper produced.
#[derive(Debug)]
pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn stderr_str(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

fn reader(mut r: impl Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = r.read_to_end(&mut v);
        v
    })
}

/// Run `cmd` to completion. The child runs in its own process group, which is killed with
/// `SIGKILL` when `timeout` passes (error kind `TimedOut`) or `cancel` becomes true (error
/// kind `Interrupted`). `stdin` is written to the child and then closed; without it the child
/// reads `/dev/null`.
pub fn run(cmd: &mut Command, timeout: Duration, cancel: Option<&AtomicBool>, stdin: Option<&[u8]>) -> std::io::Result<Output> {
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() });
    cmd.process_group(0);
    let mut child = cmd.spawn()?;
    if let (Some(data), Some(mut w)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = w.write_all(&data);
        });
    }
    let out = reader(child.stdout.take().expect("piped stdout"));
    let err = reader(child.stderr.take().expect("piped stderr"));
    let start = Instant::now();
    let pgid = child.id() as i32;
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        let kind = if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            Some(std::io::ErrorKind::Interrupted)
        } else if start.elapsed() >= timeout {
            Some(std::io::ErrorKind::TimedOut)
        } else {
            None
        };
        if let Some(kind) = kind {
            // SAFETY: plain syscall on the child's process group.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(kind, if kind == std::io::ErrorKind::TimedOut { "helper timed out" } else { "cancelled" }));
        }
        let waited = start.elapsed();
        std::thread::sleep(if waited < Duration::from_millis(50) { Duration::from_millis(2) } else { Duration::from_millis(15) });
    };
    let stdout = out.join().unwrap_or_default();
    let stderr = err.join().unwrap_or_default();
    Ok(Output { status, stdout, stderr })
}

/// Run a program found on `$PATH` and return its trimmed standard output if it succeeded.
/// `None` if the program is missing, fails or takes longer than `timeout`.
pub fn capture(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let path = crate::xdg::find_executable(program)?;
    let out = run(Command::new(path).args(args), timeout, None, None).ok()?;
    out.status.success().then(|| out.stdout_str().trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_and_times_out() {
        let o = run(Command::new("sh").args(["-c", "cat; echo err >&2"]), Duration::from_secs(5), None, Some(b"hello")).unwrap();
        assert!(o.status.success());
        assert_eq!(o.stdout, b"hello");
        assert_eq!(o.stderr_str(), "err");
        let t = Instant::now();
        let e = run(Command::new("sh").args(["-c", "sleep 30 & wait"]), Duration::from_millis(200), None, None).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(5));
        let cancel = AtomicBool::new(true);
        let e = run(Command::new("sleep").arg("30"), Duration::from_secs(60), Some(&cancel), None).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(capture("sh", &["-c", "echo ' x '"], Duration::from_secs(5)).as_deref(), Some("x"));
        assert_eq!(capture("definitely-not-installed-xyz", &[], Duration::from_secs(1)), None);
    }
}
