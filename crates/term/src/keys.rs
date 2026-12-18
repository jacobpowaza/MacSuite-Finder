//! Keyboard and paste encoding (xterm conventions), independent of the windowing layer, plus
//! POSIX shell quoting.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;

/// A key as the terminal understands it. Printable input arrives as [`Key::Char`] with the
/// character the keyboard layout produced (Shift already applied, e.g. `'A'`, `'!'`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Escape,
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    Delete,
    /// Function keys F1–F12 (other numbers encode to nothing).
    F(u8),
}

/// Modifier state for a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Mods {
    pub shift: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Mods {
    pub const NONE: Mods = Mods { shift: false, alt: false, ctrl: false };
    pub const SHIFT: Mods = Mods { shift: true, alt: false, ctrl: false };
    pub const ALT: Mods = Mods { shift: false, alt: true, ctrl: false };
    pub const CTRL: Mods = Mods { shift: false, alt: false, ctrl: true };

    pub fn is_empty(self) -> bool {
        !(self.shift || self.alt || self.ctrl)
    }

    /// xterm modifier parameter: 1 + Shift(1) + Alt(2) + Ctrl(4).
    fn param(self) -> u8 {
        1 + self.shift as u8 + 2 * self.alt as u8 + 4 * self.ctrl as u8
    }
}

/// Terminal modes that change how keys are encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyMode {
    /// DECCKM: cursor keys send `ESC O x` instead of `ESC [ x`.
    pub app_cursor: bool,
}

/// Encodes a key press into the bytes to write to the PTY, or `None` when the combination
/// has no terminal encoding (e.g. `F(13)`, Ctrl with a character that has no control code is
/// sent as the plain character).
pub fn encode_key(key: Key, mods: Mods, mode: KeyMode) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(8);
    match key {
        Key::Char(c) => encode_char(c, mods, &mut out),
        Key::Enter => {
            alt_prefix(mods, &mut out);
            out.push(b'\r');
        }
        Key::Tab => {
            if mods.shift {
                out.extend_from_slice(b"\x1b[Z");
            } else {
                alt_prefix(mods, &mut out);
                out.push(b'\t');
            }
        }
        Key::Backspace => {
            alt_prefix(mods, &mut out);
            out.push(if mods.ctrl { 0x08 } else { 0x7f });
        }
        Key::Escape => {
            alt_prefix(mods, &mut out);
            out.push(0x1b);
        }
        Key::Up => cursor(b'A', mods, mode, &mut out),
        Key::Down => cursor(b'B', mods, mode, &mut out),
        Key::Right => cursor(b'C', mods, mode, &mut out),
        Key::Left => cursor(b'D', mods, mode, &mut out),
        Key::Home => cursor(b'H', mods, mode, &mut out),
        Key::End => cursor(b'F', mods, mode, &mut out),
        Key::Insert => tilde(2, mods, &mut out),
        Key::Delete => tilde(3, mods, &mut out),
        Key::PageUp => tilde(5, mods, &mut out),
        Key::PageDown => tilde(6, mods, &mut out),
        Key::F(n @ 1..=4) => {
            let final_byte = b"PQRS"[n as usize - 1];
            if mods.is_empty() {
                out.extend_from_slice(&[0x1b, b'O', final_byte]);
            } else {
                out.extend_from_slice(format!("\x1b[1;{}", mods.param()).as_bytes());
                out.push(final_byte);
            }
        }
        Key::F(n @ 5..=12) => {
            const CODES: [u8; 8] = [15, 17, 18, 19, 20, 21, 23, 24];
            tilde(CODES[n as usize - 5], mods, &mut out);
        }
        Key::F(_) => return None,
    }
    Some(out)
}

fn alt_prefix(mods: Mods, out: &mut Vec<u8>) {
    if mods.alt {
        out.push(0x1b);
    }
}

/// Arrow keys and Home/End: SS3 form in application-cursor mode, CSI otherwise, and
/// `CSI 1 ; m x` when modified.
fn cursor(final_byte: u8, mods: Mods, mode: KeyMode, out: &mut Vec<u8>) {
    if !mods.is_empty() {
        out.extend_from_slice(format!("\x1b[1;{}", mods.param()).as_bytes());
        out.push(final_byte);
    } else if mode.app_cursor {
        out.extend_from_slice(&[0x1b, b'O', final_byte]);
    } else {
        out.extend_from_slice(&[0x1b, b'[', final_byte]);
    }
}

fn tilde(code: u8, mods: Mods, out: &mut Vec<u8>) {
    if mods.is_empty() {
        out.extend_from_slice(format!("\x1b[{code}~").as_bytes());
    } else {
        out.extend_from_slice(format!("\x1b[{code};{}~", mods.param()).as_bytes());
    }
}

fn encode_char(c: char, mods: Mods, out: &mut Vec<u8>) {
    alt_prefix(mods, out);
    if mods.ctrl
        && let Some(code) = ctrl_code(c)
    {
        out.push(code);
        return;
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// The C0 control code xterm sends for Ctrl + `c`.
fn ctrl_code(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        'A'..='Z' => c as u8 - b'A' + 1,
        '@' | ' ' | '2' => 0x00,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '~' | '6' => 0x1e,
        '_' | '/' | '7' | '-' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

/// Encodes pasted text. With bracketed paste on, the text is wrapped in `ESC [200~ … ESC [201~`
/// and any ESC bytes inside it are removed so the paste can't end the bracket early; without
/// it, line feeds become carriage returns (what a typed Return sends).
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    if bracketed {
        let mut out = Vec::with_capacity(text.len() + 12);
        out.extend_from_slice(b"\x1b[200~");
        out.extend(text.bytes().filter(|&b| b != 0x1b));
        out.extend_from_slice(b"\x1b[201~");
        out
    } else {
        text.replace("\r\n", "\r").replace('\n', "\r").into_bytes()
    }
}

/// Quotes a string for a POSIX shell (also valid for bash, zsh and fish). Strings made only of
/// safe characters are returned as-is; anything else is single-quoted with `'` written as `'\''`.
pub fn shell_quote(s: &OsStr) -> Vec<u8> {
    let bytes = s.as_bytes();
    let safe = !bytes.is_empty()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b"_@%+=:,./-".contains(&b));
    if safe {
        return bytes.to_vec();
    }
    always_quote(bytes)
}

pub(crate) fn always_quote(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 2);
    out.push(b'\'');
    for &b in bytes {
        if b == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(b);
        }
    }
    out.push(b'\'');
    out
}

/// The exact bytes sent to change the shell's directory: a leading space (keeps the command out
/// of history under `ignorespace`/`HIST_IGNORE_SPACE`), `cd -- '<path>'`, and Return.
/// Returns `None` for paths containing control characters, which a line editor would act on.
pub fn cd_command(path: &std::path::Path) -> Option<Vec<u8>> {
    let bytes = path.as_os_str().as_bytes();
    if bytes.is_empty() || bytes.iter().any(|&b| b < 0x20 || b == 0x7f) {
        return None;
    }
    let mut out = b" cd -- ".to_vec();
    out.extend_from_slice(&always_quote(bytes));
    out.push(b'\r');
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn enc(key: Key, mods: Mods) -> Vec<u8> {
        encode_key(key, mods, KeyMode::default()).unwrap()
    }

    #[test]
    fn key_table() {
        let app = KeyMode { app_cursor: true };
        let cases: &[(Key, Mods, KeyMode, &[u8])] = &[
            (Key::Char('a'), Mods::NONE, KeyMode::default(), b"a"),
            (Key::Char('A'), Mods::SHIFT, KeyMode::default(), b"A"),
            (Key::Char('é'), Mods::NONE, KeyMode::default(), "é".as_bytes()),
            (Key::Char('c'), Mods::CTRL, KeyMode::default(), b"\x03"),
            (Key::Char('C'), Mods { ctrl: true, shift: true, alt: false }, KeyMode::default(), b"\x03"),
            (Key::Char(' '), Mods::CTRL, KeyMode::default(), b"\x00"),
            (Key::Char('['), Mods::CTRL, KeyMode::default(), b"\x1b"),
            (Key::Char('\\'), Mods::CTRL, KeyMode::default(), b"\x1c"),
            (Key::Char('?'), Mods::CTRL, KeyMode::default(), b"\x7f"),
            (Key::Char('b'), Mods::ALT, KeyMode::default(), b"\x1bb"),
            (Key::Char('x'), Mods { ctrl: true, alt: true, shift: false }, KeyMode::default(), b"\x1b\x18"),
            (Key::Enter, Mods::NONE, KeyMode::default(), b"\r"),
            (Key::Enter, Mods::ALT, KeyMode::default(), b"\x1b\r"),
            (Key::Tab, Mods::NONE, KeyMode::default(), b"\t"),
            (Key::Tab, Mods::SHIFT, KeyMode::default(), b"\x1b[Z"),
            (Key::Backspace, Mods::NONE, KeyMode::default(), b"\x7f"),
            (Key::Backspace, Mods::CTRL, KeyMode::default(), b"\x08"),
            (Key::Backspace, Mods::ALT, KeyMode::default(), b"\x1b\x7f"),
            (Key::Escape, Mods::NONE, KeyMode::default(), b"\x1b"),
            (Key::Up, Mods::NONE, KeyMode::default(), b"\x1b[A"),
            (Key::Down, Mods::NONE, KeyMode::default(), b"\x1b[B"),
            (Key::Right, Mods::NONE, KeyMode::default(), b"\x1b[C"),
            (Key::Left, Mods::NONE, KeyMode::default(), b"\x1b[D"),
            (Key::Up, Mods::NONE, app, b"\x1bOA"),
            (Key::Left, Mods::NONE, app, b"\x1bOD"),
            (Key::Home, Mods::NONE, KeyMode::default(), b"\x1b[H"),
            (Key::End, Mods::NONE, KeyMode::default(), b"\x1b[F"),
            (Key::Home, Mods::NONE, app, b"\x1bOH"),
            (Key::End, Mods::NONE, app, b"\x1bOF"),
            (Key::Right, Mods::CTRL, KeyMode::default(), b"\x1b[1;5C"),
            (Key::Left, Mods::ALT, app, b"\x1b[1;3D"),
            (Key::Up, Mods::SHIFT, KeyMode::default(), b"\x1b[1;2A"),
            (Key::End, Mods { ctrl: true, shift: true, alt: false }, KeyMode::default(), b"\x1b[1;6F"),
            (Key::Insert, Mods::NONE, KeyMode::default(), b"\x1b[2~"),
            (Key::Delete, Mods::NONE, KeyMode::default(), b"\x1b[3~"),
            (Key::Delete, Mods::CTRL, KeyMode::default(), b"\x1b[3;5~"),
            (Key::PageUp, Mods::NONE, KeyMode::default(), b"\x1b[5~"),
            (Key::PageDown, Mods::NONE, KeyMode::default(), b"\x1b[6~"),
            (Key::PageUp, Mods::SHIFT, KeyMode::default(), b"\x1b[5;2~"),
            (Key::F(1), Mods::NONE, KeyMode::default(), b"\x1bOP"),
            (Key::F(2), Mods::NONE, KeyMode::default(), b"\x1bOQ"),
            (Key::F(3), Mods::NONE, KeyMode::default(), b"\x1bOR"),
            (Key::F(4), Mods::NONE, KeyMode::default(), b"\x1bOS"),
            (Key::F(1), Mods::SHIFT, KeyMode::default(), b"\x1b[1;2P"),
            (Key::F(5), Mods::NONE, KeyMode::default(), b"\x1b[15~"),
            (Key::F(6), Mods::NONE, KeyMode::default(), b"\x1b[17~"),
            (Key::F(7), Mods::NONE, KeyMode::default(), b"\x1b[18~"),
            (Key::F(8), Mods::NONE, KeyMode::default(), b"\x1b[19~"),
            (Key::F(9), Mods::NONE, KeyMode::default(), b"\x1b[20~"),
            (Key::F(10), Mods::NONE, KeyMode::default(), b"\x1b[21~"),
            (Key::F(11), Mods::NONE, KeyMode::default(), b"\x1b[23~"),
            (Key::F(12), Mods::NONE, KeyMode::default(), b"\x1b[24~"),
            (Key::F(12), Mods::CTRL, KeyMode::default(), b"\x1b[24;5~"),
        ];
        for (key, mods, mode, want) in cases {
            let got = encode_key(*key, *mods, *mode).unwrap();
            assert_eq!(got, *want, "{key:?} {mods:?} {mode:?}");
        }
        assert_eq!(encode_key(Key::F(13), Mods::NONE, KeyMode::default()), None);
        // Ctrl with a character that has no control code sends the character itself.
        assert_eq!(enc(Key::Char('é'), Mods::CTRL), "é".as_bytes());
    }

    #[test]
    fn paste_encoding() {
        assert_eq!(encode_paste("a\nb\r\nc", false), b"a\rb\rc");
        assert_eq!(encode_paste("x\x1b[201~y\n", true), b"\x1b[200~x[201~y\n\x1b[201~");
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote(OsStr::new("/usr/bin")), b"/usr/bin");
        assert_eq!(shell_quote(OsStr::new("a b")), b"'a b'");
        assert_eq!(shell_quote(OsStr::new("it's")), b"'it'\\''s'");
        assert_eq!(shell_quote(OsStr::new("")), b"''");
        assert_eq!(shell_quote(OsStr::new("$HOME")), b"'$HOME'");
        assert_eq!(cd_command(Path::new("/tmp/a b")).unwrap(), b" cd -- '/tmp/a b'\r");
        assert_eq!(cd_command(Path::new("/x/it's")).unwrap(), b" cd -- '/x/it'\\''s'\r");
        assert_eq!(cd_command(Path::new("/x/a\nb")), None);
        assert_eq!(cd_command(Path::new("")), None);
    }
}
