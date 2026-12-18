//! The helper side: `macsuite-finder-helper` reads one request, performs it and reports on
//! standard output. It is meant to run as root through `pkexec`; it never starts other
//! programs, never uses a shell and reads nothing from the environment.

mod ops;
mod resolve;

use std::io::{BufRead, Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::protocol::{ErrorCode, ErrorInfo, Event, MAX_REQUEST_BYTES, PROTOCOL_VERSION, Request};

/// Exit status: success.
pub const EXIT_OK: i32 = 0;
/// Exit status: the operation failed (the reason was reported in [`Event::Done`]).
pub const EXIT_FAILED: i32 = 1;
/// Exit status: the request was refused before anything was touched.
pub const EXIT_INVALID: i32 = 2;
/// Exit status: standard output could not be written.
pub const EXIT_IO: i32 = 3;

/// Refuse setuid installation and fail closed on any hardening failure.
/// The helper needs no capabilities for device creation, execution, or networking.
fn harden() -> std::io::Result<()> {
    use rustix::thread::{self, CapabilitySet as Cap, CapabilitySets};
    if rustix::process::getuid() != rustix::process::geteuid()
        || rustix::process::getgid() != rustix::process::getegid()
    {
        return Err(std::io::Error::other(
            "The helper must not be installed setuid or setgid.",
        ));
    }
    // SAFETY: umask is a plain syscall without memory arguments.
    unsafe {
        libc::umask(0o077);
    }
    std::env::set_current_dir("/")?;
    thread::set_no_new_privs(true)?;
    let caps = thread::capabilities(None)?;
    let mut keep = Cap::empty();
    if rustix::process::geteuid().is_root() {
        keep = caps.effective & (Cap::CHOWN | Cap::DAC_OVERRIDE | Cap::FOWNER);
        for bit in 0..64 {
            let cap = Cap::from_bits_retain(1_u64 << bit);
            match thread::capability_is_in_bounding_set(cap) {
                Ok(true) if !keep.contains(cap) => {
                    thread::remove_capability_from_bounding_set(cap)?
                }
                Ok(_) => {}
                Err(rustix::io::Errno::INVAL) => break,
                Err(e) => return Err(e.into()),
            }
        }
    }
    thread::clear_ambient_capability_set()?;
    thread::set_capabilities(
        None,
        CapabilitySets {
            effective: keep,
            permitted: keep,
            inheritable: Cap::empty(),
        },
    )?;
    Ok(())
}

/// Read the request line (bounded). `Ok(None)` = too large.
fn read_request_line(input: &mut impl BufRead) -> std::io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    loop {
        let buf = input.fill_buf()?;
        if buf.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "The request is missing its newline.",
            ));
        }
        let (chunk, found) = match buf.iter().position(|&b| b == b'\n') {
            Some(i) => (&buf[..i], i + 1),
            None => (buf, 0),
        };
        if line.len() + chunk.len() >= MAX_REQUEST_BYTES {
            return Ok(None);
        }
        line.extend_from_slice(chunk);
        let used = if found > 0 { found } else { buf.len() };
        input.consume(used);
        if found > 0 {
            return Ok(Some(line));
        }
    }
}

struct Out {
    ok: bool,
}

impl Out {
    fn send(&mut self, ev: &Event) -> bool {
        if !self.ok {
            return false;
        }
        let mut line = serde_json::to_vec(ev).expect("events serialize");
        line.push(b'\n');
        let mut o = std::io::stdout().lock();
        self.ok = o.write_all(&line).and_then(|_| o.flush()).is_ok();
        self.ok
    }
}

/// The helper's `main`: returns the process exit status.
pub fn main() -> i32 {
    if let Err(e) = harden() {
        eprintln!("Couldn’t prepare the file operation: {e}");
        return EXIT_INVALID;
    }
    let mut out = Out { ok: true };
    if !out.send(&Event::Started {
        version: PROTOCOL_VERSION,
    }) {
        return EXIT_IO;
    }
    let mut input = std::io::BufReader::new(std::io::stdin());
    let fail = |out: &mut Out, e: ErrorInfo, code: i32| {
        out.send(&Event::Done {
            created: Vec::new(),
            error: Some(e),
        });
        code
    };
    let line = match read_request_line(&mut input) {
        Ok(Some(l)) => l,
        Ok(None) => {
            return fail(
                &mut out,
                ErrorInfo::plain(ErrorCode::RequestTooLarge)
                    .with_detail(format!("request longer than {MAX_REQUEST_BYTES} bytes")),
                EXIT_INVALID,
            );
        }
        Err(e) => {
            return fail(
                &mut out,
                ErrorInfo::plain(ErrorCode::InvalidRequest).with_detail(e.to_string()),
                EXIT_INVALID,
            );
        }
    };
    let request: Request = match serde_json::from_slice(&line) {
        Ok(r) => r,
        Err(e) => {
            // Report a version mismatch as such even when the rest doesn't parse.
            let v = serde_json::from_slice::<serde_json::Value>(&line)
                .ok()
                .and_then(|v| v.get("version").and_then(|v| v.as_u64()));
            let code = if v.is_some_and(|v| v != PROTOCOL_VERSION as u64) {
                ErrorCode::UnsupportedVersion
            } else {
                ErrorCode::InvalidRequest
            };
            return fail(
                &mut out,
                ErrorInfo::plain(code).with_detail(e.to_string()),
                EXIT_INVALID,
            );
        }
    };
    if let Err(e) = crate::validate::check_request(&request) {
        return fail(&mut out, e, EXIT_INVALID);
    }

    // After the request, a `cancel` line on standard input stops the operation.
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        std::thread::spawn(move || {
            let mut rest = Vec::new();
            let mut byte = [0u8; 1];
            while let Ok(1) = input.read(&mut byte) {
                if byte[0] == b'\n' {
                    if rest.trim_ascii() == b"cancel" {
                        cancel.store(true, Ordering::Relaxed);
                        return;
                    }
                    rest.clear();
                } else if rest.len() < 64 {
                    rest.push(byte[0]);
                }
            }
        });
    }

    let mut emit = |ev: &Event| out.send(ev);
    let mut ctx = ops::Ctx::new(&cancel, &mut emit);
    let result = ops::execute(&mut ctx, &request.op);
    ctx.report(None, true);
    let created = std::mem::take(&mut ctx.created);
    drop(ctx);
    let status = if result.is_ok() { EXIT_OK } else { EXIT_FAILED };
    if !out.send(&Event::Done {
        created,
        error: result.err(),
    }) {
        return EXIT_IO;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_line_reader() {
        let mut r = std::io::BufReader::with_capacity(7, &b"hello world\ncancel\n"[..]);
        assert_eq!(read_request_line(&mut r).unwrap().unwrap(), b"hello world");
        let big = vec![b'a'; MAX_REQUEST_BYTES + 1];
        assert!(read_request_line(&mut &big[..]).unwrap().is_none());
        let mut exact = vec![b'a'; MAX_REQUEST_BYTES - 1];
        assert!(read_request_line(&mut &exact[..]).is_err());
        exact.push(b'\n');
        assert_eq!(
            read_request_line(&mut &exact[..]).unwrap().unwrap().len(),
            MAX_REQUEST_BYTES - 1
        );
    }
}
