//! A tiny side-scanner for OSC 7 (`ESC ] 7 ; file://host/path BEL|ST`), which the VT parser
//! ignores. It sees the same byte stream as the parser and keeps state across reads.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;

/// Longest OSC payload we keep; longer ones are dropped.
const MAX_PAYLOAD: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Esc,
    /// Inside an OSC; `keep` is false once the payload is known not to be OSC 7 or too long.
    Osc { keep: bool },
    /// ESC seen inside an OSC (ST is `ESC \`).
    OscEsc { keep: bool },
}

pub(crate) struct Osc7Scanner {
    state: State,
    buf: Vec<u8>,
    hostname: Vec<u8>,
}

impl Osc7Scanner {
    pub fn new() -> Self {
        Osc7Scanner { state: State::Ground, buf: Vec::new(), hostname: local_hostname() }
    }

    /// Feeds bytes; returns the last local directory reported in them, if any.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<PathBuf> {
        let mut found = None;
        let mut i = 0;
        while i < bytes.len() {
            if self.state == State::Ground {
                match memchr_esc(&bytes[i..]) {
                    Some(off) => {
                        i += off + 1;
                        self.state = State::Esc;
                        continue;
                    }
                    None => break,
                }
            }
            let b = bytes[i];
            i += 1;
            self.state = match self.state {
                State::Ground => unreachable!(),
                State::Esc => match b {
                    b']' => {
                        self.buf.clear();
                        State::Osc { keep: true }
                    }
                    0x1b => State::Esc,
                    _ => State::Ground,
                },
                State::Osc { keep } => match b {
                    0x07 => {
                        if keep && let Some(p) = self.finish() {
                            found = Some(p);
                        }
                        State::Ground
                    }
                    0x1b => State::OscEsc { keep },
                    0x18 | 0x1a => State::Ground,
                    _ => State::Osc { keep: keep && self.push(b) },
                },
                State::OscEsc { keep } => match b {
                    b'\\' => {
                        if keep && let Some(p) = self.finish() {
                            found = Some(p);
                        }
                        State::Ground
                    }
                    // ESC aborts the OSC and starts a new escape sequence.
                    b']' => {
                        self.buf.clear();
                        State::Osc { keep: true }
                    }
                    0x1b => State::Esc,
                    _ => State::Ground,
                },
            };
        }
        found
    }

    /// Appends a payload byte; returns false once the payload can't be a useful OSC 7.
    fn push(&mut self, b: u8) -> bool {
        if self.buf.len() >= MAX_PAYLOAD {
            return false;
        }
        self.buf.push(b);
        // Reject other OSCs after their first two bytes.
        !(self.buf.len() <= 2 && !b"7;".starts_with(&self.buf))
    }

    fn finish(&mut self) -> Option<PathBuf> {
        let payload = self.buf.strip_prefix(b"7;")?;
        parse_file_url(payload, &self.hostname)
    }
}

fn memchr_esc(bytes: &[u8]) -> Option<usize> {
    bytes.iter().position(|&b| b == 0x1b)
}

/// Parses `file://host/path`; returns the decoded path when the host is this machine.
pub(crate) fn parse_file_url(url: &[u8], hostname: &[u8]) -> Option<PathBuf> {
    let rest = url.strip_prefix(b"file://")?;
    let slash = rest.iter().position(|&b| b == b'/')?;
    let host = &rest[..slash];
    let local = host.is_empty()
        || host.eq_ignore_ascii_case(b"localhost")
        || host.eq_ignore_ascii_case(hostname)
        // Some shells send the short name, some the FQDN.
        || (!hostname.is_empty()
            && host.len() > hostname.len()
            && host[..hostname.len()].eq_ignore_ascii_case(hostname)
            && host[hostname.len()] == b'.');
    if !local {
        return None;
    }
    let raw = &rest[slash..];
    // Drop a query or fragment, which a path never contains unencoded.
    let raw = &raw[..raw.iter().position(|&b| b == b'?' || b == b'#').unwrap_or(raw.len())];
    let decoded: Vec<u8> = percent_encoding::percent_decode(raw).collect();
    if decoded.contains(&0) {
        return None;
    }
    Some(PathBuf::from(OsStr::from_bytes(&decoded)))
}

fn local_hostname() -> Vec<u8> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; gethostname NUL-terminates on success.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return Vec::new();
    }
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    buf[..len].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bel_and_st_terminated_across_chunks() {
        let mut s = Osc7Scanner::new();
        assert_eq!(s.feed(b"hello \x1b]7;file:///tmp/a%20b\x07$ "), Some(PathBuf::from("/tmp/a b")));
        assert_eq!(s.feed(b"\x1b]7;file://localhost/var"), None);
        assert_eq!(s.feed(b"/tmp\x1b"), None);
        assert_eq!(s.feed(b"\\"), Some(PathBuf::from("/var/tmp")));
        // Other OSCs (titles) are ignored.
        assert_eq!(s.feed(b"\x1b]0;title\x07\x1b]2;7;x\x07"), None);
        // Remote hosts are ignored.
        assert_eq!(s.feed(b"\x1b]7;file://some-other-host.invalid/etc\x07"), None);
    }

    #[test]
    fn host_matching() {
        assert_eq!(parse_file_url(b"file://box/x", b"box"), Some(PathBuf::from("/x")));
        assert_eq!(parse_file_url(b"file://box.lan/x", b"box"), Some(PathBuf::from("/x")));
        assert_eq!(parse_file_url(b"file://boxer/x", b"box"), None);
        assert_eq!(parse_file_url(b"http://box/x", b"box"), None);
        assert_eq!(parse_file_url(b"file:///a%00b", b"box"), None);
    }
}
