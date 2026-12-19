//! A terminal session: one shell in a PTY, one I/O thread, a VT emulator with scrollback.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use alacritty_terminal::event::{Event as AlacEvent, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Direction, Line, Point};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::vte::ansi::{
    Color as AnsiColor, CursorShape as AnsiCursorShape, NamedColor, Processor, StdSyncHandler,
};
use parking_lot::Mutex;

use crate::keys::{self, Key, KeyMode, Mods};
use crate::osc7::Osc7Scanner;
use crate::palette::{Palette, Resolver};
use crate::pty;
use crate::snapshot::{Cell, CellFlags, Cursor, CursorShape, Row, Snapshot};

/// Default scrollback, in lines.
pub const DEFAULT_SCROLLBACK: usize = 10_000;

/// Read buffer size and the most bytes parsed per wake-up before the UI gets a turn.
const READ_CHUNK: usize = 64 * 1024;
const MAX_BYTES_PER_WAKE: usize = 4 * READ_CHUNK;

/// Grid size in cells plus the cell size in pixels (for selection hit-testing and the
/// `TIOCSWINSZ` pixel fields that some programs use for images).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridSize {
    pub cols: u16,
    pub rows: u16,
    pub cell_w: f32,
    pub cell_h: f32,
}

impl GridSize {
    pub fn new(cols: u16, rows: u16, cell_w: f32, cell_h: f32) -> Self {
        GridSize { cols, rows, cell_w, cell_h }.clamped()
    }

    fn clamped(self) -> Self {
        GridSize {
            cols: self.cols.max(2),
            rows: self.rows.max(1),
            cell_w: if self.cell_w.is_finite() && self.cell_w > 0.0 { self.cell_w } else { 8.0 },
            cell_h: if self.cell_h.is_finite() && self.cell_h > 0.0 { self.cell_h } else { 16.0 },
        }
    }

    fn px(self) -> (u16, u16) {
        let w = (self.cols as f32 * self.cell_w).round().min(u16::MAX as f32) as u16;
        let h = (self.rows as f32 * self.cell_h).round().min(u16::MAX as f32) as u16;
        (w, h)
    }
}

impl Default for GridSize {
    fn default() -> Self {
        GridSize { cols: 80, rows: 24, cell_w: 8.0, cell_h: 16.0 }
    }
}

impl Dimensions for GridSize {
    fn total_lines(&self) -> usize {
        self.rows as usize
    }
    fn screen_lines(&self) -> usize {
        self.rows as usize
    }
    fn columns(&self) -> usize {
        self.cols as usize
    }
}

/// How to start a session.
#[derive(Debug, Clone)]
pub struct SessionOptions {
    /// Starting folder. Falls back to `$HOME`, then `/`, if it can't be entered.
    pub cwd: PathBuf,
    /// Program to run; `None` uses `$SHELL`, falling back to `/bin/sh`.
    pub program: Option<PathBuf>,
    pub args: Vec<OsString>,
    /// Extra environment, applied after `TERM=xterm-256color`, `COLORTERM=truecolor` and
    /// `MACSUITE_FINDER=1` (so callers can override them).
    pub env: Vec<(OsString, OsString)>,
    /// Variables removed from the inherited environment.
    pub env_remove: Vec<OsString>,
    pub size: GridSize,
    pub scrollback: usize,
    pub palette: Palette,
}

impl SessionOptions {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        SessionOptions {
            cwd: cwd.into(),
            program: None,
            args: Vec::new(),
            env: Vec::new(),
            env_remove: Vec::new(),
            size: GridSize::default(),
            scrollback: DEFAULT_SCROLLBACK,
            palette: Palette::default(),
        }
    }
}

/// Things the UI should react to; collected with [`Session::take_events`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermEvent {
    /// OSC 0/2 title set (`Some`) or reset (`None`).
    TitleChanged(Option<String>),
    /// The shell's working directory changed. `by_user` is false when the change is the
    /// result of [`Session::cd`]; true when the user changed it (typed `cd`, `pushd`, …).
    CwdChanged { path: PathBuf, by_user: bool },
    Bell,
    /// The application asked to copy text (OSC 52). Reading the clipboard is never allowed.
    CopyToClipboard(String),
    /// The shell exited with this code (128 + signal number when killed by a signal).
    Exited(i32),
}

/// Result of [`Session::cd`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CdStatus {
    /// The command was typed into the idle shell.
    Sent,
    /// The shell is busy (a program is in the foreground, or the user has typed part of a
    /// line); the `cd` will be sent when it is idle again. A newer `cd` replaces it.
    Deferred,
    /// The shell is already there; nothing was sent.
    AlreadyThere,
}

/// Mouse selection granularity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionKind {
    /// Character-wise (single click and drag).
    Simple,
    /// Whole words (double click).
    Word,
    /// Whole lines (triple click).
    Line,
    /// Rectangular (Alt/Option + drag).
    Block,
}

#[derive(Debug)]
pub enum TermError {
    /// No PTY could be allocated.
    Pty(io::Error),
    /// The shell program couldn't be started.
    Spawn { program: PathBuf, source: io::Error },
    /// The I/O thread couldn't be created.
    Thread(io::Error),
    /// The path can't be sent to a shell (relative, empty, or contains control characters).
    InvalidPath(PathBuf),
    /// The shell has exited; use [`Session::restart`].
    Exited,
}

impl TermError {
    /// A complete, Finder-style sentence for an alert.
    pub fn user_message(&self) -> String {
        match self {
            TermError::Pty(_) | TermError::Thread(_) => {
                "The terminal can’t be opened because the system couldn’t create a new terminal session.".into()
            }
            TermError::Spawn { program, .. } => format!(
                "The terminal can’t be opened because the shell “{}” couldn’t be started.",
                program.display()
            ),
            TermError::InvalidPath(p) => format!(
                "The terminal can’t go to “{}” because its name contains characters a shell can’t accept.",
                p.display()
            ),
            TermError::Exited => "The terminal’s process has completed.".into(),
        }
    }
}

impl fmt::Display for TermError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TermError::Pty(e) => write!(f, "allocating a PTY failed: {e}"),
            TermError::Spawn { program, source } => write!(f, "spawning {} failed: {source}", program.display()),
            TermError::Thread(e) => write!(f, "spawning the terminal I/O thread failed: {e}"),
            TermError::InvalidPath(p) => write!(f, "path not usable in a cd command: {p:?}"),
            TermError::Exited => write!(f, "the shell has exited"),
        }
    }
}

impl std::error::Error for TermError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            TermError::Pty(e) | TermError::Thread(e) | TermError::Spawn { source: e, .. } => Some(e),
            _ => None,
        }
    }
}

type Notify = Arc<dyn Fn() + Send + Sync + 'static>;

/// Collects the emulator's out-of-band events; drained by the I/O thread.
#[derive(Clone)]
struct Listener(Arc<Mutex<Vec<AlacEvent>>>);

impl EventListener for Listener {
    fn send_event(&self, event: AlacEvent) {
        match event {
            AlacEvent::MouseCursorDirty
            | AlacEvent::Wakeup
            | AlacEvent::CursorBlinkingChange
            | AlacEvent::ClipboardLoad(..)
            | AlacEvent::Exit
            | AlacEvent::ChildExit(_) => {}
            other => self.0.lock().push(other),
        }
    }
}

struct State {
    size: GridSize,
    palette: Palette,
    title: Option<String>,
    events: Vec<TermEvent>,
    exited: Option<i32>,
    /// Directory following.
    pending_cd: Option<PathBuf>,
    expected_cwd: Option<PathBuf>,
    known_cwd: Option<PathBuf>,
    osc7_cwd: Option<PathBuf>,
    /// Best guess that the shell's input line is empty (nothing typed since Return/^C/^U).
    line_empty: bool,
    /// Ctrl+C is echoed by the terminal driver before the shell receives SIGINT.
    /// Wait for the shell's newline before injecting a queued directory change.
    interrupt_pending: bool,
    interrupt_probe: Option<Instant>,
    fg_was_shell: bool,
}

struct Shared {
    master: OwnedFd,
    pid: i32,
    term: Mutex<Term<Listener>>,
    listener: Listener,
    state: Mutex<State>,
    /// Bytes waiting for the PTY to accept them.
    out: Mutex<Vec<u8>>,
    waker: pty::Waker,
    shutdown: AtomicBool,
    screen_dirty: AtomicBool,
    events_pending: AtomicBool,
    notify: Notify,
}

impl Shared {
    fn fd(&self) -> RawFd {
        self.master.as_raw_fd()
    }

    /// Queues bytes for the PTY without ever blocking the caller.
    fn queue_write(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut out = self.out.lock();
        let mut rest = bytes;
        if out.is_empty() {
            match pty::write_some(self.fd(), rest) {
                Ok(n) => rest = &rest[n..],
                Err(e) => {
                    log::debug!("term: PTY write failed: {e}");
                    return;
                }
            }
        }
        if !rest.is_empty() {
            out.extend_from_slice(rest);
            drop(out);
            self.waker.wake();
        }
    }

    /// Writes queued bytes; returns true when the queue is empty.
    fn flush(&self) -> bool {
        let mut out = self.out.lock();
        while !out.is_empty() {
            match pty::write_some(self.fd(), &out) {
                Ok(0) => return false,
                Ok(n) => {
                    out.drain(..n);
                }
                Err(e) => {
                    log::debug!("term: PTY write failed: {e}");
                    out.clear();
                }
            }
        }
        true
    }

    fn exited(&self) -> bool {
        self.state.lock().exited.is_some()
    }

    fn foreground_is_shell(&self) -> bool {
        !self.exited() && pty::foreground_pgrp(self.fd()) == Some(self.pid)
    }

    /// Calls `notify` when the screen or the event queue goes from clean to dirty.
    fn signal(&self, screen: bool, events: bool) {
        let mut fire = false;
        if screen && !self.screen_dirty.swap(true, Ordering::AcqRel) {
            fire = true;
        }
        if events && !self.events_pending.swap(true, Ordering::AcqRel) {
            fire = true;
        }
        if fire {
            (self.notify)();
        }
    }

    /// Typing tracking for "is the input line empty".
    fn track_typing(&self, bytes: &[u8]) {
        if bytes.is_empty() || !self.foreground_is_shell() {
            return;
        }
        let mut st = self.state.lock();
        for &b in bytes {
            match b {
                b'\r' | b'\n' | 0x15 => {
                    st.interrupt_pending = false;
                    st.interrupt_probe = None;
                    st.line_empty = true;
                }
                0x03 => {
                    st.interrupt_pending = true;
                    st.interrupt_probe = Some(Instant::now() + Duration::from_millis(250));
                    self.waker.wake();
                    st.line_empty = false;
                }
                0x0c => {}
                _ => {
                    st.interrupt_pending = false;
                    st.interrupt_probe = None;
                    st.line_empty = false;
                }
            }
        }
    }
}

/// The running shell plus its I/O thread. Dropping it hangs up the shell; the I/O thread
/// reaps it in the background, so dropping never blocks.
struct Running {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let sh = &self.shared;
        sh.shutdown.store(true, Ordering::Release);
        let st = sh.state.lock();
        if st.exited.is_none() {
            if let Some(fg) = pty::foreground_pgrp(sh.fd())
                && fg != sh.pid
            {
                pty::kill_group(fg, libc::SIGHUP);
            }
            pty::kill_group(sh.pid, libc::SIGHUP);
        }
        drop(st);
        sh.waker.wake();
        // Detach: the thread finishes reaping on its own (bounded by a SIGKILL after 1 s).
        drop(self.thread.take());
    }
}

/// A terminal session. All methods are cheap and non-blocking, safe to call from the UI thread.
pub struct Session {
    opts: SessionOptions,
    notify: Notify,
    run: Running,
}

impl Session {
    /// Starts the shell. `notify` is called from the I/O thread (never with a lock held) when the
    /// screen changes or events arrive; calls are coalesced until the UI calls
    /// [`Session::snapshot`] (screen) or [`Session::take_events`] (events).
    pub fn spawn(opts: SessionOptions, notify: impl Fn() + Send + Sync + 'static) -> Result<Session, TermError> {
        let notify: Notify = Arc::new(notify);
        let mut opts = opts;
        opts.size = opts.size.clamped();
        let run = Running::start(&opts, notify.clone())?;
        Ok(Session { opts, notify, run })
    }

    /// Ends the current shell (if any) and starts a fresh one with the same options, current
    /// size and palette. Scrollback is cleared.
    pub fn restart(&mut self) -> Result<(), TermError> {
        {
            let st = self.run.shared.state.lock();
            self.opts.size = st.size;
            self.opts.palette = st.palette;
        }
        let run = Running::start(&self.opts, self.notify.clone())?;
        self.run = run;
        self.run.shared.signal(true, false);
        Ok(())
    }

    fn sh(&self) -> &Shared {
        &self.run.shared
    }

    /// Process id of the shell (also its process group and session id).
    pub fn pid(&self) -> i32 {
        self.sh().pid
    }

    /// The shell's exit code once it has exited (128 + signal when killed).
    pub fn exited(&self) -> Option<i32> {
        self.sh().state.lock().exited
    }

    /// True when no program runs in the foreground: the terminal's foreground process group
    /// is the shell's own.
    pub fn foreground_is_shell(&self) -> bool {
        self.sh().foreground_is_shell()
    }

    /// The shell's current directory: the last OSC 7 report if the shell sends them, else
    /// `/proc/<pid>/cwd`.
    pub fn shell_cwd(&self) -> Option<PathBuf> {
        let sh = self.sh();
        {
            let st = sh.state.lock();
            if st.exited.is_some() {
                return st.known_cwd.clone();
            }
            if let Some(p) = &st.osc7_cwd {
                return Some(p.clone());
            }
        }
        pty::proc_cwd(sh.pid)
    }

    /// Changes the shell's directory by typing ` cd -- '<path>'` + Return when the shell is
    /// idle; otherwise remembers it and sends it once the foreground job ends.
    pub fn cd(&self, path: &Path) -> Result<CdStatus, TermError> {
        let sh = self.sh();
        if !path.is_absolute() {
            return Err(TermError::InvalidPath(path.to_path_buf()));
        }
        let cmd = keys::cd_command(path).ok_or_else(|| TermError::InvalidPath(path.to_path_buf()))?;
        if sh.exited() {
            return Err(TermError::Exited);
        }
        let fg_shell = sh.foreground_is_shell();
        let mut st = sh.state.lock();
        if st.expected_cwd.is_none() && st.known_cwd.as_deref() == Some(path) {
            st.pending_cd = None;
            return Ok(CdStatus::AlreadyThere);
        }
        if fg_shell && st.line_empty {
            st.pending_cd = None;
            st.expected_cwd = Some(path.to_path_buf());
            drop(st);
            sh.queue_write(&cmd);
            Ok(CdStatus::Sent)
        } else {
            st.pending_cd = Some(path.to_path_buf());
            if st.interrupt_probe.is_some() {
                sh.waker.wake();
            }
            Ok(CdStatus::Deferred)
        }
    }

    /// A `cd` waiting for the shell to become idle.
    pub fn pending_cd(&self) -> Option<PathBuf> {
        self.sh().state.lock().pending_cd.clone()
    }

    /// Drops a deferred `cd` (e.g. when Follow Folder is turned off).
    pub fn cancel_pending_cd(&self) {
        self.sh().state.lock().pending_cd = None;
    }

    /// Resizes the grid (reflowing text) and tells the shell (SIGWINCH).
    pub fn resize(&self, cols: u16, rows: u16, cell_w: f32, cell_h: f32) {
        let size = GridSize::new(cols, rows, cell_w, cell_h);
        let sh = self.sh();
        {
            let mut st = sh.state.lock();
            if st.size == size {
                return;
            }
            st.size = size;
        }
        sh.term.lock().resize(size);
        let (pw, ph) = size.px();
        if let Err(e) = pty::set_winsize(sh.fd(), size.cols, size.rows, pw, ph) {
            log::debug!("term: TIOCSWINSZ failed: {e}");
        }
    }

    pub fn size(&self) -> GridSize {
        self.sh().state.lock().size
    }

    /// Switches palettes (e.g. when the window theme changes). Takes effect on the next snapshot.
    pub fn set_palette(&self, palette: Palette) {
        self.sh().state.lock().palette = palette;
    }

    /// Sends raw bytes as if typed. Scrolls the view back to the bottom.
    pub fn write_input(&self, bytes: &[u8]) {
        let sh = self.sh();
        sh.track_typing(bytes);
        self.scroll_to_bottom();
        sh.queue_write(bytes);
    }

    /// Encodes and sends a key press using the terminal's current modes. Returns false when
    /// the key has no encoding.
    pub fn send_key(&self, key: Key, mods: Mods) -> bool {
        let mode = self.key_mode();
        match keys::encode_key(key, mods, mode) {
            Some(bytes) => {
                self.write_input(&bytes);
                true
            }
            None => false,
        }
    }

    pub fn key_mode(&self) -> KeyMode {
        KeyMode { app_cursor: self.sh().term.lock().mode().contains(TermMode::APP_CURSOR) }
    }

    /// Pastes text, bracketed when the application enabled bracketed paste.
    pub fn paste(&self, text: &str) {
        let sh = self.sh();
        let bracketed = sh.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let bytes = keys::encode_paste(text, bracketed);
        if bracketed {
            // A bracketed paste never submits the line, even if it contains newlines.
            sh.track_typing(b"x");
            self.scroll_to_bottom();
            sh.queue_write(&bytes);
        } else {
            self.write_input(&bytes);
        }
    }

    /// Inserts shell-quoted paths separated by spaces, with a trailing space (file drops).
    pub fn insert_paths<P: AsRef<Path>>(&self, paths: &[P]) {
        let mut text = Vec::new();
        for p in paths {
            text.extend_from_slice(&keys::shell_quote(p.as_ref().as_os_str()));
            text.push(b' ');
        }
        // Paths may be non-UTF-8; send them raw (bracketed when enabled) rather than via `paste`.
        let sh = self.sh();
        let bracketed = sh.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        text.retain(|&b| b >= 0x20 || b == b'\t');
        let mut bytes = Vec::with_capacity(text.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(&text);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        sh.track_typing(b"x");
        self.scroll_to_bottom();
        sh.queue_write(&bytes);
    }

    /// Reports focus changes to applications that asked for them (DECSET 1004).
    pub fn focus_changed(&self, focused: bool) {
        let sh = self.sh();
        let wants = {
            let mut term = sh.term.lock();
            term.is_focused = focused;
            term.mode().contains(TermMode::FOCUS_IN_OUT)
        };
        if wants {
            sh.queue_write(if focused { b"\x1b[I" } else { b"\x1b[O" });
        }
    }

    /// Scroll wheel. Positive `lines` scrolls up (towards older output). In full-screen apps
    /// (alternate screen) the wheel sends cursor up/down keys instead, as Terminal.app does.
    pub fn scroll(&self, lines: i32) {
        if lines == 0 {
            return;
        }
        let sh = self.sh();
        let mut term = sh.term.lock();
        let mode = *term.mode();
        if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
            drop(term);
            let key = if lines > 0 { Key::Up } else { Key::Down };
            let km = KeyMode { app_cursor: mode.contains(TermMode::APP_CURSOR) };
            let one = keys::encode_key(key, Mods::NONE, km).unwrap_or_default();
            let n = lines.unsigned_abs().min(200) as usize;
            sh.queue_write(&one.repeat(n));
        } else {
            term.scroll_display(Scroll::Delta(lines));
        }
    }

    pub fn scroll_to_bottom(&self) {
        let mut term = self.sh().term.lock();
        if term.grid().display_offset() != 0 {
            term.scroll_display(Scroll::Bottom);
        }
    }

    /// Converts a point in pixels (relative to the grid's top-left) to a grid point and side.
    fn hit(&self, term: &Term<Listener>, size: GridSize, x: f32, y: f32) -> (Point, Direction) {
        let cols = term.columns();
        let rows = term.screen_lines();
        let fx = (x / size.cell_w).max(0.0);
        let col = (fx as usize).min(cols - 1);
        let side = if x >= cols as f32 * size.cell_w || fx.fract() >= 0.5 { Direction::Right } else { Direction::Left };
        let row = ((y / size.cell_h).max(0.0) as usize).min(rows - 1);
        let offset = term.grid().display_offset();
        let point = Point::new(Line(row as i32 - offset as i32), Column(col));
        (point, side)
    }

    /// Starts a mouse selection at a pixel position relative to the grid's top-left corner.
    pub fn select_start(&self, x: f32, y: f32, kind: SelectionKind) {
        let sh = self.sh();
        let size = sh.state.lock().size;
        let mut term = sh.term.lock();
        let (point, side) = self.hit(&term, size, x, y);
        let ty = match kind {
            SelectionKind::Simple => SelectionType::Simple,
            SelectionKind::Word => SelectionType::Semantic,
            SelectionKind::Line => SelectionType::Lines,
            SelectionKind::Block => SelectionType::Block,
        };
        term.selection = Some(Selection::new(ty, point, side));
    }

    /// Extends the selection to a pixel position (drag).
    pub fn select_extend(&self, x: f32, y: f32) {
        let sh = self.sh();
        let size = sh.state.lock().size;
        let mut term = sh.term.lock();
        let (point, side) = self.hit(&term, size, x, y);
        if let Some(sel) = term.selection.as_mut() {
            sel.update(point, side);
        }
    }

    pub fn select_clear(&self) {
        self.sh().term.lock().selection = None;
    }

    /// The selected text (soft-wrapped lines joined, trailing blanks trimmed), if any.
    pub fn selection_text(&self) -> Option<String> {
        let term = self.sh().term.lock();
        term.selection_to_string().filter(|s| !s.is_empty())
    }

    /// The application-set title (OSC 0/2).
    pub fn title(&self) -> Option<String> {
        self.sh().state.lock().title.clone()
    }

    /// True when output arrived since the last snapshot.
    pub fn is_dirty(&self) -> bool {
        self.sh().screen_dirty.load(Ordering::Acquire)
    }

    /// Takes the events gathered since the last call.
    pub fn take_events(&self) -> Vec<TermEvent> {
        let sh = self.sh();
        sh.events_pending.store(false, Ordering::Release);
        std::mem::take(&mut sh.state.lock().events)
    }

    pub fn snapshot(&self) -> Snapshot {
        let mut s = Snapshot::default();
        self.snapshot_into(&mut s);
        s
    }

    /// Fills `snap` with the visible screen, reusing its allocations.
    pub fn snapshot_into(&self, snap: &mut Snapshot) {
        let sh = self.sh();
        sh.screen_dirty.store(false, Ordering::Release);
        let (palette, title) = {
            let st = sh.state.lock();
            (st.palette, st.title.clone())
        };
        let term = sh.term.lock();
        let content = term.renderable_content();
        let res = Resolver { palette: &palette, colors: content.colors };
        let cols = term.columns();
        let rows = term.screen_lines();
        let offset = content.display_offset;
        let default_bg = res.slot(257);
        let default_fg = res.slot(256);

        snap.cols = cols;
        snap.rows = rows;
        snap.lines.resize_with(rows, Row::default);
        for row in &mut snap.lines {
            row.cells.clear();
            row.wrapped = false;
        }
        let selection = content.selection;
        let cursor_point = content.cursor.point;
        let cursor_shape = content.cursor.shape;

        for indexed in content.display_iter {
            let Ok(r) = usize::try_from(indexed.point.line.0 + offset as i32) else { continue };
            if r >= rows {
                continue;
            }
            let c = indexed.cell;
            let f = c.flags;
            let mut flags = CellFlags::empty();
            let bold = f.contains(Flags::BOLD);
            let mut fg = res.fg(c.fg, bold);
            let mut bg = res.bg(c.bg);
            let mut is_default_bg = matches!(c.bg, AnsiColor::Named(NamedColor::Background));
            if bold {
                flags.insert(CellFlags::BOLD);
            }
            if f.contains(Flags::ITALIC) {
                flags.insert(CellFlags::ITALIC);
            }
            if f.intersects(Flags::ALL_UNDERLINES) {
                flags.insert(CellFlags::UNDERLINE);
            }
            if f.contains(Flags::DOUBLE_UNDERLINE) {
                flags.insert(CellFlags::DOUBLE_UNDERLINE);
            }
            if f.contains(Flags::UNDERCURL) {
                flags.insert(CellFlags::UNDERCURL);
            }
            if f.contains(Flags::STRIKEOUT) {
                flags.insert(CellFlags::STRIKEOUT);
            }
            if f.contains(Flags::DIM) {
                flags.insert(CellFlags::DIM);
                fg = res.dim(fg, bg);
            }
            if f.contains(Flags::INVERSE) {
                flags.insert(CellFlags::INVERSE);
                std::mem::swap(&mut fg, &mut bg);
                is_default_bg = false;
            }
            if f.contains(Flags::HIDDEN) {
                flags.insert(CellFlags::HIDDEN);
                fg = bg;
            }
            if f.contains(Flags::WIDE_CHAR) {
                flags.insert(CellFlags::WIDE);
            }
            if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                flags.insert(CellFlags::WIDE_SPACER);
            }
            if is_default_bg {
                flags.insert(CellFlags::DEFAULT_BG);
            }
            if let Some(sel) = &selection
                && sel.contains_cell(&indexed, cursor_point, cursor_shape)
            {
                flags.insert(CellFlags::SELECTED);
            }
            let line = &mut snap.lines[r];
            if indexed.point.column.0 + 1 == cols && f.contains(Flags::WRAPLINE) {
                line.wrapped = true;
            }
            let ch = if f.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) || c.c == '\t' {
                ' '
            } else {
                c.c
            };
            line.cells.push(Cell {
                ch,
                fg,
                bg,
                flags,
                combining: c.zerowidth().map(|z| z.to_vec().into_boxed_slice()),
            });
        }
        // Rows the iterator didn't reach (never expected) are padded so every row has `cols`.
        for row in &mut snap.lines {
            row.cells.resize_with(cols, || Cell {
                ch: ' ',
                fg: default_fg,
                bg: default_bg,
                flags: CellFlags::DEFAULT_BG,
                combining: None,
            });
        }

        let crow = cursor_point.line.0 + offset as i32;
        let visible = cursor_shape != AnsiCursorShape::Hidden && crow >= 0 && (crow as usize) < rows;
        snap.cursor = Cursor {
            row: crow.max(0) as usize,
            col: cursor_point.column.0.min(cols - 1),
            shape: match cursor_shape {
                AnsiCursorShape::Underline => CursorShape::Underline,
                AnsiCursorShape::Beam => CursorShape::Beam,
                AnsiCursorShape::HollowBlock => CursorShape::HollowBlock,
                _ => CursorShape::Block,
            },
            visible,
            wide: visible && term.grid()[cursor_point].flags.contains(Flags::WIDE_CHAR),
            color: res.slot(258),
            text_color: palette.cursor_text,
        };
        let mode = content.mode;
        snap.background = default_bg;
        snap.foreground = default_fg;
        snap.title = title;
        snap.alt_screen = mode.contains(TermMode::ALT_SCREEN);
        snap.display_offset = offset;
        snap.history_size = term.grid().history_size();
        snap.has_selection = selection.is_some();
        snap.app_cursor = mode.contains(TermMode::APP_CURSOR);
        snap.bracketed_paste = mode.contains(TermMode::BRACKETED_PASTE);
        snap.mouse_reporting = mode.intersects(TermMode::MOUSE_MODE);
    }
}

impl fmt::Debug for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Session").field("pid", &self.pid()).field("exited", &self.exited()).finish()
    }
}

fn resolve_program(opts: &SessionOptions) -> (PathBuf, bool) {
    if let Some(p) = &opts.program {
        return (p.clone(), false);
    }
    match std::env::var_os("SHELL") {
        Some(s) if !s.is_empty() => (PathBuf::from(s), true),
        _ => (PathBuf::from("/bin/sh"), false),
    }
}

impl Running {
    fn start(opts: &SessionOptions, notify: Notify) -> Result<Running, TermError> {
        let size = opts.size.clamped();
        let (pw, ph) = size.px();
        let (master, slave) = pty::open_pty(size.cols, size.rows, pw, ph).map_err(TermError::Pty)?;

        let (program, may_fall_back) = resolve_program(opts);
        let spawn = |program: &Path| {
            let spec = pty::SpawnSpec {
                program,
                args: &opts.args,
                cwd: &opts.cwd,
                env: &opts.env,
                env_remove: &opts.env_remove,
            };
            pty::spawn_child(&spec, &slave)
        };
        let child = match spawn(&program) {
            Ok(c) => c,
            Err(e) if may_fall_back => {
                log::warn!("term: $SHELL {} failed to start ({e}); using /bin/sh", program.display());
                spawn(Path::new("/bin/sh"))
                    .map_err(|source| TermError::Spawn { program: PathBuf::from("/bin/sh"), source })?
            }
            Err(source) => return Err(TermError::Spawn { program, source }),
        };
        // Only the shell holds the slave now, so we see EOF/EIO when it (and its jobs) close it.
        drop(slave);
        let pid = child.id() as i32;
        let pidfd = pty::pidfd_open(pid);

        let listener = Listener(Arc::new(Mutex::new(Vec::new())));
        let config = Config { scrolling_history: opts.scrollback, ..Config::default() };
        let term = Term::new(config, &size, listener.clone());
        let waker = match pty::Waker::new() {
            Ok(w) => w,
            Err(e) => {
                kill_and_reap(pid, child);
                return Err(TermError::Pty(e));
            }
        };
        let shared = Arc::new(Shared {
            master,
            pid,
            term: Mutex::new(term),
            listener,
            state: Mutex::new(State {
                size,
                palette: opts.palette,
                title: None,
                events: Vec::new(),
                exited: None,
                pending_cd: None,
                expected_cwd: None,
                known_cwd: None,
                osc7_cwd: None,
                line_empty: true,
                interrupt_pending: false,
                interrupt_probe: None,
                fg_was_shell: true,
            }),
            out: Mutex::new(Vec::new()),
            waker,
            shutdown: AtomicBool::new(false),
            screen_dirty: AtomicBool::new(false),
            events_pending: AtomicBool::new(false),
            notify,
        });
        let child = Arc::new(Mutex::new(Some(child)));
        let thread_shared = shared.clone();
        let thread_child = child.clone();
        let thread = std::thread::Builder::new()
            .name("term-io".into())
            .spawn(move || {
                let child = thread_child.lock().take().expect("child handed to I/O thread once");
                io_loop(thread_shared, child, pidfd);
            });
        match thread {
            Ok(t) => Ok(Running { shared, thread: Some(t) }),
            Err(e) => {
                if let Some(c) = child.lock().take() {
                    kill_and_reap(pid, c);
                }
                Err(TermError::Thread(e))
            }
        }
    }
}

fn kill_and_reap(pid: i32, mut child: Child) {
    pty::kill_group(pid, libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

fn exit_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status.code().or_else(|| status.signal().map(|s| 128 + s)).unwrap_or(-1)
}

/// The I/O thread: reads PTY output into the emulator, flushes queued input, watches the
/// child, and drives directory following. Blocks in `poll` when nothing happens.
fn io_loop(sh: Arc<Shared>, mut child: Child, pidfd: Option<OwnedFd>) {
    let mut parser: Processor<StdSyncHandler> = Processor::new();
    let mut osc7 = Osc7Scanner::new();
    let mut buf = vec![0u8; READ_CHUNK];
    let mut master_open = true;
    let mut child_alive = true;

    loop {
        if sh.shutdown.load(Ordering::Acquire) {
            break;
        }
        if !master_open && !child_alive {
            break;
        }
        let want_out = !sh.out.lock().is_empty();
        let mut fds: [libc::pollfd; 3] = [
            libc::pollfd { fd: sh.waker.fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd {
                fd: if master_open { sh.fd() } else { -1 },
                events: libc::POLLIN | if want_out { libc::POLLOUT } else { 0 },
                revents: 0,
            },
            libc::pollfd {
                fd: match (&pidfd, child_alive) {
                    (Some(p), true) => p.as_raw_fd(),
                    _ => -1,
                },
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let interrupt_deadline = {
            let st = sh.state.lock();
            st.interrupt_probe.filter(|_| st.pending_cd.is_some())
        };
        let deadline = [parser.sync_timeout().sync_timeout(), interrupt_deadline].into_iter().flatten().min();
        let timeout = match deadline {
            Some(t) => t.saturating_duration_since(Instant::now()).as_millis().min(i32::MAX as u128) as i32,
            None => -1,
        };
        // SAFETY: `fds` is a valid array of pollfd for its length.
        let rc = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, timeout) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            log::error!("term: poll failed: {err}");
            break;
        }

        let mut screen_changed = false;
        let mut new_events = false;

        if fds[0].revents & libc::POLLIN != 0 {
            sh.waker.drain();
        }

        // Synchronized-update timeout expired: show what we have.
        if rc == 0 && parser.sync_timeout().sync_timeout().is_some_and(|t| Instant::now() >= t) {
            parser.stop_sync(&mut *sh.term.lock());
            screen_changed = true;
        }

        if child_alive && fds[2].revents != 0 && try_reap(&sh, &mut child, false) {
            child_alive = false;
            new_events = true;
        }

        if master_open && fds[1].revents & libc::POLLOUT != 0 {
            sh.flush();
        }

        if master_open && fds[1].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
            let mut processed = 0usize;
            let mut found_cwd = None;
            let mut saw_newline = false;
            let mut replies: Vec<u8> = Vec::new();
            let palette = sh.state.lock().palette;
            let mut title: Option<Option<String>> = None;
            let mut evs: Vec<TermEvent> = Vec::new();
            while processed < MAX_BYTES_PER_WAKE {
                match pty::read_some(sh.fd(), &mut buf) {
                    Ok(Some(0)) => {
                        master_open = false;
                        break;
                    }
                    Ok(Some(n)) => {
                        let bytes = &buf[..n];
                        saw_newline |= bytes.contains(&b'\n');
                        if let Some(p) = osc7.feed(bytes) {
                            found_cwd = Some(p);
                        }
                        let mut term = sh.term.lock();
                        parser.advance(&mut *term, bytes);
                        processed += n;
                        drain_listener(&sh, &term, &palette, &mut replies, &mut title, &mut evs);
                    }
                    Ok(None) => break,
                    // EIO: every slave fd is closed (the shell and its jobs are gone).
                    Err(_) => {
                        master_open = false;
                        break;
                    }
                }
            }
            if processed > 0 {
                if parser.sync_bytes_count() < processed {
                    screen_changed = true;
                }
                if !replies.is_empty() {
                    sh.queue_write(&replies);
                }
                if title.is_some() || !evs.is_empty() {
                    let mut st = sh.state.lock();
                    if let Some(t) = title {
                        st.title = t.clone();
                        st.events.push(TermEvent::TitleChanged(t));
                    }
                    st.events.append(&mut evs);
                    new_events = true;
                }
                if child_alive && follow_directory(&sh, found_cwd, saw_newline) {
                    new_events = true;
                }
            }
        }

        // Without a pidfd (kernels < 5.3) the exit is noticed when the PTY hangs up or on any
        // other wake-up.
        if child_alive && pidfd.is_none() && try_reap(&sh, &mut child, !master_open) {
            child_alive = false;
            new_events = true;
        }

        // Some canonical-mode shells (including dash with libedit) echo Ctrl+C but
        // remain in a read until Return. Give the normal prompt time to arrive; if it
        // does not, submit a single empty line to acknowledge the interrupt. Never
        // do this for a foreground job, an edited line, or a raw-mode application.
        if child_alive {
            let mut st = sh.state.lock();
            if st.pending_cd.is_some() && st.interrupt_probe.is_some_and(|t| Instant::now() >= t) {
                st.interrupt_probe = None;
                if pty::foreground_pgrp(sh.fd()) == Some(sh.pid) && pty::canonical_interrupts(sh.fd()) {
                    sh.queue_write(b"\r");
                }
            }
        }

        sh.signal(screen_changed, new_events);
    }

    if child_alive {
        reap_on_shutdown(&sh, &mut child, pidfd.as_ref());
    }
}

/// Reaps the shell if it has exited (waiting for it when `block`). The state lock is held
/// across the reap so `Running::drop` never signals a process group whose leader was already
/// reaped (and whose pid could be reused).
fn try_reap(sh: &Shared, child: &mut Child, block: bool) -> bool {
    let mut st = sh.state.lock();
    let status = if block { child.wait().map(Some) } else { child.try_wait() };
    let code = match status {
        Ok(Some(status)) => exit_code(status),
        Ok(None) => return false,
        Err(e) => {
            log::error!("term: waiting for the shell failed: {e}");
            -1
        }
    };
    st.exited = Some(code);
    st.pending_cd = None;
    st.events.push(TermEvent::Exited(code));
    true
}

/// Hang up, give the shell a second to exit, then SIGKILL; always reaps.
fn reap_on_shutdown(sh: &Shared, child: &mut Child, pidfd: Option<&OwnedFd>) {
    if let Some(fg) = pty::foreground_pgrp(sh.fd())
        && fg != sh.pid
    {
        pty::kill_group(fg, libc::SIGHUP);
    }
    pty::kill_group(sh.pid, libc::SIGHUP);
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        match pidfd {
            Some(fd) => {
                let mut p = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                // SAFETY: one valid pollfd.
                unsafe { libc::poll(&mut p, 1, left.as_millis() as i32) };
            }
            None => std::thread::sleep(left.min(Duration::from_millis(10))),
        }
    }
    kill_and_reap_ref(sh.pid, child);
}

fn kill_and_reap_ref(pid: i32, child: &mut Child) {
    pty::kill_group(pid, libc::SIGKILL);
    let _ = child.kill();
    let _ = child.wait();
}

/// Handles emulator events while the terminal lock is held (colour queries need it).
fn drain_listener(
    sh: &Shared,
    term: &Term<Listener>,
    palette: &Palette,
    replies: &mut Vec<u8>,
    title: &mut Option<Option<String>>,
    evs: &mut Vec<TermEvent>,
) {
    let events = std::mem::take(&mut *sh.listener.0.lock());
    if events.is_empty() {
        return;
    }
    let res = Resolver { palette, colors: term.colors() };
    for e in events {
        match e {
            AlacEvent::PtyWrite(s) => replies.extend_from_slice(s.as_bytes()),
            AlacEvent::ColorRequest(index, fmt) => replies.extend_from_slice(fmt(res.slot(index).into()).as_bytes()),
            AlacEvent::TextAreaSizeRequest(fmt) => {
                let size = sh.state.lock().size;
                let ws = WindowSize {
                    num_lines: size.rows,
                    num_cols: size.cols,
                    cell_width: size.cell_w.round() as u16,
                    cell_height: size.cell_h.round() as u16,
                };
                replies.extend_from_slice(fmt(ws).as_bytes());
            }
            AlacEvent::Title(t) => *title = Some(Some(t)),
            AlacEvent::ResetTitle => *title = Some(None),
            AlacEvent::Bell => evs.push(TermEvent::Bell),
            AlacEvent::ClipboardStore(_, text) => evs.push(TermEvent::CopyToClipboard(text)),
            _ => {}
        }
    }
}

/// Directory following, run after output arrives: send a deferred `cd` once the shell is idle,
/// and notice cwd changes. Returns true when an event was queued.
fn follow_directory(sh: &Shared, osc7: Option<PathBuf>, saw_newline: bool) -> bool {
    let fg_shell = pty::foreground_pgrp(sh.fd()) == Some(sh.pid);
    if !fg_shell {
        sh.state.lock().fg_was_shell = false;
        return false;
    }
    let (send, known, expected, osc7_cwd) = {
        let mut st = sh.state.lock();
        if !st.fg_was_shell || (st.interrupt_pending && saw_newline) {
            // A job ended, or the shell acknowledged an interrupt. Its line is empty.
            st.line_empty = true;
            st.interrupt_pending = false;
            st.interrupt_probe = None;
        }
        st.fg_was_shell = true;
        if let Some(p) = osc7 {
            st.osc7_cwd = Some(p);
        }
        let mut send = None;
        if st.line_empty
            && let Some(p) = st.pending_cd.take()
        {
            send = keys::cd_command(&p);
            st.expected_cwd = Some(p);
        }
        (send, st.known_cwd.clone(), st.expected_cwd.clone(), st.osc7_cwd.clone())
    };
    if let Some(cmd) = send {
        sh.queue_write(&cmd);
    }

    let Some(cur) = osc7_cwd.or_else(|| pty::proc_cwd(sh.pid)) else { return false };
    if known.as_ref() == Some(&cur) {
        return false;
    }
    // Ours if it matches the path we sent (as typed, or after resolving symlinks).
    let ours = expected
        .as_ref()
        .is_some_and(|e| *e == cur || std::fs::canonicalize(e).is_ok_and(|c| c == cur));
    let mut st = sh.state.lock();
    let first = st.known_cwd.is_none();
    st.known_cwd = Some(cur.clone());
    if ours {
        st.expected_cwd = None;
    }
    if first {
        return false;
    }
    st.events.push(TermEvent::CwdChanged { path: cur, by_user: !ours });
    true
}
