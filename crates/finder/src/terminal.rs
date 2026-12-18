//! The terminal drawer (design spec §2): a shell at the bottom of a browser window's content
//! area, below both panes and above the status bar, drawn from `term` snapshots.
//!
//! The shell belongs to the window, not to a tab or pane, and starts lazily the first time the
//! drawer is shown (in the focused pane's folder). Hiding keeps the session; dropping the window
//! drops it (SIGHUP). Only a visible drawer snapshots the PTY; a hidden one still drains the event
//! queue on every notification, so it sees `Exited` and `CwdChanged`. Nothing polls: the I/O
//! thread's notification is the only thing that redraws the drawer.
use crate::browser::{AlertKind, AppAction, AppMsg, BrowserWindow};
use crate::motion;
use crate::pane::DividerDrag;
use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use platform::{CursorIcon, Key, Waker, WindowId};
use std::path::PathBuf;
use term::{
    CellFlags as Flags, CursorShape, GridSize, Palette, Session, SessionOptions, Snapshot,
    TermEvent,
};
use ui::{Id, KeyPress, Sense, Ui};

const HEADER: f32 = 22.;
const LINE: f32 = 16.;
const FONT: FontSpec = FontSpec::mono(13.).with_line_height(LINE);
const THIRD: f32 = 1. / 3.;
const LIMIT: f32 = 0.7;
/// Grid inset from the drawer's sides and from the header.
const PAD_X: f32 = 10.;
const PAD_Y: f32 = 4.;

pub enum Message {
    Ready(Result<Box<Session>, String>),
    Wake,
}

/// Per-window drawer state.
///
/// `visible`, `fraction` and `follow` are the drawer's persistent state, kept as plain fields so
/// that session restore can save and restore them per window (`session.rs` does so today).
pub struct Drawer {
    /// Shown (or animating towards shown). Toggled by View ▸ Show/Hide Terminal (Ctrl+`).
    pub visible: bool,
    /// The terminal has the keyboard (instead of the files).
    pub focused: bool,
    /// Open height as a fraction of the content height below the toolbar: one of the detents
    /// (1/3 or 1/2) after a drag, clamped to 0.1…0.7 when restored.
    pub fraction: f32,
    /// Follow Folder: keep the shell and the focused pane in the same folder. Mirrors the
    /// persisted preference `general.follow_folder`.
    pub follow: bool,
    pub paste_request: Option<u64>,
    paste: Option<String>,
    body: Option<Box<Body>>,
    bounds: Rect,
    drag: Option<DividerDrag>,
    released: bool,
    opacity: f32,
    /// Cell size in logical px, a whole number of device pixels each (crisp grid at any scale).
    cell: (f32, f32),
    /// Last frame's (visible, fraction, target height), to tell a window resize from a toggle.
    settled: (bool, f32, f32),
}

impl Default for Drawer {
    fn default() -> Self {
        Self {
            visible: false,
            focused: false,
            fraction: THIRD,
            follow: true,
            paste_request: None,
            paste: None,
            body: None,
            bounds: Rect::default(),
            drag: None,
            released: false,
            opacity: 1.,
            cell: (8., LINE),
            settled: (false, THIRD, 0.),
        }
    }
}

#[derive(Default)]
struct Body {
    shell: Option<Box<Session>>,
    error: Option<String>,
    waiting: bool,
    cwd: PathBuf,
    last_folder: Option<PathBuf>,
    last_focus: bool,
    dark: bool,
    snapshot: Snapshot,
    scroll: f32,
    pending: Vec<KeyPress>,
    /// Shaped single characters by (char, bold, italic): one hash lookup per cell per frame
    /// instead of a text-system layout lookup.
    glyphs: GlyphCache,
}

type GlyphCache = std::collections::HashMap<(char, bool, bool), std::sync::Arc<gfx::TextLayout>>;

impl Body {
    fn start(&mut self, win: WindowId, waker: Waker, size: GridSize) {
        self.waiting = true;
        self.error = None;
        self.snapshot = Snapshot::default();
        self.shell = None;
        self.last_focus = false;
        self.scroll = 0.;
        let mut opts = SessionOptions::new(&self.cwd);
        opts.size = size;
        opts.env_remove = [
            "MACSUITE_SCRIPT",
            "MACSUITE_SCRIPT_OFFER",
            "MACSUITE_PORTAL_TEST_NAME",
        ]
        .into_iter()
        .map(Into::into)
        .collect();
        opts.palette = palette(self.dark);
        if let Err(e) = std::thread::Builder::new()
            .name("terminal-open".into())
            .spawn(move || {
                let notify = waker.clone();
                let result = Session::spawn(opts, move || {
                    notify.send(AppMsg::Terminal(win, Message::Wake))
                })
                .map(Box::new)
                .map_err(|e| e.user_message());
                waker.send(AppMsg::Terminal(win, Message::Ready(result)));
            })
        {
            self.error = Some(format!("The terminal couldn’t be opened. {e}"));
            self.waiting = false;
        }
    }

    fn sync(&mut self, folder: Option<PathBuf>) {
        if self.last_folder == folder {
            return;
        }
        let Some(shell) = self.shell.as_ref() else {
            return;
        };
        if let Some(path) = folder.as_deref() {
            if shell.exited().is_none()
                && let Err(e) = shell.cd(path)
            {
                self.error = Some(e.user_message());
            }
        } else {
            shell.cancel_pending_cd();
        }
        self.last_folder = folder;
    }

    fn input(&mut self, k: &KeyPress, actions: &mut Vec<AppAction>) {
        let Some(shell) = self.shell.as_ref() else {
            if self.waiting && self.pending.len() < 1024 {
                self.pending.push(k.clone());
            }
            return;
        };
        let m = k.mods;
        if m.ctrl && m.shift && !m.alt && !m.logo {
            match k.key {
                Key::Char('c') => {
                    if let Some(s) = shell.selection_text() {
                        actions.push(AppAction::Clipboard(vec![
                            ("text/plain;charset=utf-8".into(), s.as_bytes().to_vec()),
                            ("text/plain".into(), s.into_bytes()),
                        ]));
                    }
                    return;
                }
                Key::Char('v') => {
                    actions.push(AppAction::TerminalPaste);
                    return;
                }
                _ => {}
            }
        }
        if shell.exited().is_some() {
            return;
        }
        shell.select_clear();
        let mods = term::Mods {
            shift: m.shift,
            alt: m.alt,
            ctrl: m.ctrl,
        };
        if let Some(key) = terminal_key(&k.key) {
            shell.send_key(key, mods);
        } else if let Some(text) = &k.text
            && !text.is_empty()
            && !m.ctrl
        {
            for c in text.chars() {
                shell.send_key(term::Key::Char(c), mods);
            }
        } else if let Key::Char(c) = k.key {
            shell.send_key(
                term::Key::Char(if m.shift { c.to_ascii_uppercase() } else { c }),
                mods,
            );
        }
    }
}

fn terminal_key(key: &Key) -> Option<term::Key> {
    use term::Key as T;
    Some(match key {
        Key::Up => T::Up,
        Key::Down => T::Down,
        Key::Left => T::Left,
        Key::Right => T::Right,
        Key::Enter => T::Enter,
        Key::Backspace => T::Backspace,
        Key::Tab => T::Tab,
        Key::Space => T::Char(' '),
        Key::Escape => T::Escape,
        Key::Delete => T::Delete,
        Key::Insert => T::Insert,
        Key::Home => T::Home,
        Key::End => T::End,
        Key::PageUp => T::PageUp,
        Key::PageDown => T::PageDown,
        Key::F(n) => T::F(*n),
        _ => return None,
    })
}

/// The grabber: a 6 px band centred on the drawer's top edge.
fn grip_zone(r: Rect) -> Rect {
    rect(r.x, r.y - 3., r.w, 6.)
}

fn palette(dark: bool) -> Palette {
    if dark {
        Palette::dark()
    } else {
        Palette::light()
    }
}

fn detent(height: f32, velocity: f32, available: f32) -> f32 {
    let projected = (height + motion::project(velocity)) / available.max(1.);
    if projected < THIRD * 0.5 {
        0.
    } else if projected < (THIRD + 0.5) * 0.5 {
        THIRD
    } else {
        0.5
    }
}

impl Drawer {
    pub fn toggle(&mut self) {
        self.visible = !self.visible;
        self.focused = self.visible;
        self.drag = None;
        self.released = false;
    }

    pub fn accepts_drop(&self, pos: gfx::Point) -> bool {
        self.visible
            && self.bounds.contains(pos)
            && self
                .body
                .as_ref()
                .and_then(|b| b.shell.as_ref())
                .is_some_and(|s| s.exited().is_none())
    }

    pub fn insert_paths(&mut self, paths: &[PathBuf]) {
        if self.visible
            && !paths.is_empty()
            && let Some(shell) = self.body.as_ref().and_then(|b| b.shell.as_ref())
        {
            self.focused = true;
            shell.insert_paths(paths);
        }
    }

    pub fn finish_paste(&mut self, confirmed: bool) {
        if let Some(text) = self.paste.take()
            && confirmed
            && self.focused
            && let Some(shell) = self.body.as_ref().and_then(|b| b.shell.as_ref())
        {
            shell.paste(&text);
        }
    }

    /// Reserve content before drawing either pane. Resize the PTY once per
    /// target size, not once per spring frame, to avoid repeated shell reflow.
    fn geometry(&mut self, ui: &mut Ui, area: Rect, top: f32) -> GridSize {
        let available = (area.h - top).max(1.);
        let id = Id::new("terminal-height");
        self.fraction = self.fraction.clamp(0.1, LIMIT);
        let target = self.fraction * available;
        let mut grid_h = target;
        self.opacity = 1.;
        let height = if let Some(drag) = &mut self.drag {
            let raw = area.bottom() - ui.pointer().y + drag.grab;
            drag.push(ui.time(), raw);
            let max = LIMIT * available;
            let h = if raw > max {
                max + ui::scroll::rubber_band(raw - max, available - max)
            } else {
                raw.max(0.)
            };
            ui.anim_snap(id, h);
            if !ui.input.left_down {
                let v = drag.velocity().clamp(-2000., 2000.);
                let stop = detent(raw, v, available);
                if stop == 0. {
                    self.visible = false;
                    self.focused = false;
                } else {
                    self.fraction = stop;
                }
                self.drag = None;
                self.released = true;
                if !motion::reduced() {
                    ui.anim_kick(id, v);
                }
                ui.redraw_in(0.);
            }
            grid_h = h;
            h
        } else if motion::reduced() {
            self.opacity = ui.anim_from(
                id.with("fade"),
                0.,
                if self.visible { 1. } else { 0. },
                motion::fade(),
            );
            if self.opacity > 0. { target } else { 0. }
        } else {
            let motion = if self.released {
                motion::released()
            } else {
                motion::panel()
            };
            let to = if self.visible { target } else { 0. };
            // A settled drawer tracks window resizes 1:1; only toggles and releases animate.
            let (was_visible, was_fraction, was_to) = self.settled;
            if was_visible == self.visible
                && was_fraction == self.fraction
                && (self.bounds.h - was_to.round()).abs() < 1.
                && to != was_to
            {
                ui.anim_snap(id, to);
            }
            self.settled = (self.visible, self.fraction, to);
            ui.anim_from(id, 0., to, motion).clamp(0., available)
        };
        let h = height.round();
        self.bounds = rect(area.x, area.bottom() - h, area.w, h);
        // Whole device pixels per cell, so every glyph and background lands on the pixel grid
        // at fractional scales too.
        let s = ui.scale.max(0.5);
        let cw = ((ui.measure("M", FONT) * s).round() / s).max(4.);
        let line = (LINE * s).round() / s;
        self.cell = (cw, line);
        GridSize::new(
            ((area.w - 2. * PAD_X) / cw) as u16,
            ((grid_h - HEADER - PAD_Y - 6.) / line) as u16,
            cw,
            line,
        )
    }

    pub fn draw(
        &mut self,
        ui: &mut Ui,
        actions: &mut Vec<AppAction>,
        drop_pos: Option<gfx::Point>,
    ) {
        let r = self.bounds;
        if r.h < 1. {
            return;
        }
        let accepting = drop_pos.is_some_and(|pos| self.accepts_drop(pos));
        let Some(b) = self.body.as_mut() else { return };
        let t = ui.theme.clone();
        let id = Id::new("terminal");
        let grip = ui.interact(id.with("grip"), grip_zone(r), Sense::DRAG);
        let hot = grip.hovered || self.drag.is_some();
        if hot {
            ui.set_cursor(CursorIcon::RowResize);
        }
        if self.visible && grip.pressed && ui.input.left_down {
            self.drag = Some(DividerDrag {
                grab: grip.press_pos.y - r.y,
                samples: vec![(ui.time(), r.h)],
            });
        }
        ui.push_clip(r, 0.);
        ui.push_opacity(self.opacity);
        ui.fill(r, 0., t.window_bg);
        ui.fill(
            rect(r.x, r.y, r.w, 1.),
            0.,
            if hot { t.secondary } else { t.separator },
        );
        let y = r.y + HEADER * 0.5 + 1.;
        let folder = tilde(&b.cwd);
        let hint = ui.input.pointer_inside
            && rect(r.right() - 56., y - 9., 22., 18.).contains(ui.pointer());
        if hint && r.w > 220. {
            let title = ui.layout(
                "Follow Folder",
                FontSpec::regular(11.),
                TextOpts::unbounded(),
            );
            ui.text(
                &title,
                pt(r.right() - 61. - title.width, y - title.height * 0.5),
                t.secondary,
            );
        }
        let label = ui.layout(
            &folder,
            FontSpec::regular(11.),
            TextOpts::single_line(
                (r.w - if hint && r.w > 220. { 158. } else { 86. }).max(1.),
                Truncate::Middle,
            ),
        );
        ui.text(&label, pt(r.x + 12., y - label.height * 0.5), t.secondary);
        for (name, x) in [("link", r.right() - 45.), ("xmark", r.right() - 20.)] {
            let link = name == "link";
            let resp = ui.interact(id.with(name), rect(x - 11., y - 9., 22., 18.), Sense::CLICK);
            if resp.hovered {
                ui.fill(
                    resp.rect,
                    5.,
                    t.label.with_alpha(if resp.held { 0.18 } else { 0.08 }),
                );
            }
            if link || (ui.input.pointer_inside && r.contains(ui.pointer())) {
                crate::chrome::symbol(
                    ui,
                    name,
                    pt(x, y),
                    if link { 14. } else { 9. },
                    if link && self.follow {
                        t.accent
                    } else {
                        t.secondary
                    },
                );
            }
            if resp.clicked {
                if link {
                    self.follow = !self.follow;
                    actions.push(AppAction::TerminalFollow(self.follow));
                } else {
                    self.visible = false;
                    self.focused = false;
                    self.released = false;
                }
            }
        }
        let body = rect(r.x, r.y + HEADER, r.w, (r.h - HEADER).max(0.));
        if let Some(shell) = b.shell.as_ref() {
            let region = ui.interact(
                id.with("grid"),
                body,
                Sense {
                    scroll: true,
                    ..Sense::DRAG
                },
            );
            let s = ui.scale.max(0.5);
            let origin = pt(
                ((body.x + PAD_X) * s).round() / s,
                ((body.y + PAD_Y) * s).round() / s,
            );
            if region.hovered {
                ui.set_cursor(CursorIcon::Text);
            }
            if region.pressed {
                let kind = match region.click_count {
                    2 => term::SelectionKind::Word,
                    3 => term::SelectionKind::Line,
                    _ if ui.input.mods.alt => term::SelectionKind::Block,
                    _ => term::SelectionKind::Simple,
                };
                let pos = region.press_pos - origin;
                shell.select_start(pos.x, pos.y, kind);
            }
            if region.dragging || region.drag_released {
                let pos = ui.pointer() - origin;
                shell.select_extend(pos.x, pos.y);
            }
            let scroll = &ui.input.scroll;
            if ui.st.scroll_target == Some(region.id) && scroll.any {
                b.scroll -= scroll.dy / self.cell.1;
                let lines = b.scroll.trunc() as i32;
                if lines != 0 {
                    shell.scroll(lines);
                    b.scroll -= lines as f32;
                }
            }
            shell.snapshot_into(&mut b.snapshot);
            if shell.exited().is_some() {
                b.snapshot.cursor.visible = false;
            }
            ui.fill(body, 0., rgb(b.snapshot.background));
            draw_grid(ui, &b.snapshot, origin, self.cell, b.last_focus, &mut b.glyphs);
            if accepting {
                ui.fill_bordered(body, 6., t.accent.with_alpha(0.06), t.accent, 2.);
            }
        }
        let completed = b.shell.as_ref().is_some_and(|s| s.exited().is_some());
        if completed || b.error.is_some() {
            let footer = rect(r.x, (r.bottom() - 28.).max(body.y), r.w, 28.);
            ui.fill(footer, 0., t.window_bg);
            let text = b.error.as_deref().unwrap_or("Process completed");
            let label = ui.layout(
                text,
                FontSpec::regular(12.),
                TextOpts::single_line((r.w - 100.).max(1.), Truncate::End),
            );
            ui.text(
                &label,
                pt(footer.x + 12., footer.center().y - label.height / 2.),
                t.secondary,
            );
            let button = ui.interact(
                id.with("restart"),
                rect(r.right() - 72., footer.y + 2., 60., 24.),
                Sense::CLICK,
            );
            let restart = completed || b.shell.is_none();
            let label = ui.layout(
                if restart { "Restart" } else { "Dismiss" },
                FontSpec::medium(12.),
                TextOpts::unbounded(),
            );
            ui.text(
                &label,
                pt(button.rect.x + 5., footer.center().y - label.height / 2.),
                t.accent.mul_alpha(if button.held { 0.5 } else { 1. }),
            );
            if button.clicked {
                b.error = None;
                if restart {
                    self.body = None;
                    self.focused = true;
                }
            }
        }
        ui.pop_opacity();
        ui.pop_clip();
    }
}

/// The shell's folder as a quiet label: the home folder abbreviated to `~`, as shells show it.
fn tilde(path: &std::path::Path) -> String {
    if let Some(home) = crate::model::home_dir()
        && home.as_os_str().len() > 1
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

fn rgb(c: term::Rgb) -> Color {
    Color::rgb8(c.r, c.g, c.b)
}

/// Draw one snapshot: backgrounds (merged into runs per row), selection, cursor, then one glyph
/// per cell at the cell's own pixel position, so proportional fallback glyphs never drift.
fn draw_grid(
    ui: &mut Ui,
    snapshot: &Snapshot,
    origin: gfx::Point,
    (cw, lh): (f32, f32),
    focused: bool,
    glyphs: &mut GlyphCache,
) {
    if glyphs.len() > 4096 {
        glyphs.clear();
    }
    let cursor = snapshot.cursor;
    let selection = if focused {
        ui.accent().with_alpha(0.32)
    } else {
        ui.theme.label.with_alpha(0.14)
    };
    let mut text = String::with_capacity(4);
    for (row, line) in snapshot.lines.iter().enumerate() {
        let y = origin.y + row as f32 * lh;
        // Backgrounds that differ from the terminal's, one fill per run of equal colour.
        let mut run: Option<(usize, term::Rgb)> = None;
        let mut sel: Option<usize> = None;
        for col in 0..=line.cells.len() {
            let cell = line.cells.get(col);
            let bg = cell.filter(|c| !c.flags.contains(Flags::DEFAULT_BG)).map(|c| c.bg);
            if let Some((start, color)) = run
                && bg != Some(color)
            {
                ui.fill(rect(origin.x + start as f32 * cw, y, (col - start) as f32 * cw, lh), 0., rgb(color));
                run = None;
            }
            if run.is_none()
                && let Some(color) = bg
            {
                run = Some((col, color));
            }
            let selected = cell.is_some_and(|c| c.flags.contains(Flags::SELECTED));
            match (sel, selected) {
                (Some(start), false) => {
                    ui.fill(rect(origin.x + start as f32 * cw, y, (col - start) as f32 * cw, lh), 0., selection);
                    sel = None;
                }
                (None, true) => sel = Some(col),
                _ => {}
            }
        }
        for (col, cell) in line.cells.iter().enumerate() {
            let flags = cell.flags;
            let x = origin.x + col as f32 * cw;
            let mut fg = rgb(cell.fg);
            if cursor.visible && (cursor.row, cursor.col) == (row, col) {
                let color = rgb(cursor.color);
                let r = rect(x, y, if cursor.wide { cw * 2. } else { cw }, lh);
                match if focused { cursor.shape } else { CursorShape::HollowBlock } {
                    CursorShape::Block => {
                        ui.fill(r, 0., color);
                        fg = rgb(cursor.text_color);
                    }
                    CursorShape::HollowBlock => ui.fill_bordered(r, 0., Color::TRANSPARENT, color, 1.),
                    CursorShape::Underline => ui.fill(rect(x, y + lh - 2., r.w, 2.), 0., color),
                    CursorShape::Beam => ui.fill(rect(x, y, 2., lh), 0., color),
                }
            }
            if flags.contains(Flags::WIDE_SPACER) {
                continue;
            }
            let w = if flags.contains(Flags::WIDE) { cw * 2. } else { cw };
            if cell.ch != ' ' && cell.ch != '\0' && !flags.contains(Flags::HIDDEN) {
                let (bold, italic) = (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC));
                let mut font = FONT;
                if bold {
                    font.weight = 700;
                }
                font.italic = italic;
                if let Some(combining) = &cell.combining {
                    text.clear();
                    text.push(cell.ch);
                    text.extend(combining.iter());
                    ui.label(&text, font, pt(x, y), fg, TextOpts::unbounded());
                } else {
                    let layout = glyphs.entry((cell.ch, bold, italic)).or_insert_with(|| {
                        let mut s = [0u8; 4];
                        ui.layout(cell.ch.encode_utf8(&mut s), font, TextOpts::unbounded())
                    });
                    ui.text(layout, pt(x, y), fg);
                }
            }
            if flags.contains(Flags::UNDERLINE) || flags.contains(Flags::UNDERCURL) {
                ui.fill(rect(x, y + lh - 2., w, 1.), 0., fg);
            }
            if flags.contains(Flags::DOUBLE_UNDERLINE) {
                ui.fill(rect(x, y + lh - 4., w, 1.), 0., fg);
            }
            if flags.contains(Flags::STRIKEOUT) {
                ui.fill(rect(x, (y + lh * 0.5).round(), w, 1.), 0., fg);
            }
        }
    }
}

impl BrowserWindow {
    pub fn terminal_message(&mut self, msg: Message) -> bool {
        let Some(b) = self.terminal.body.as_mut() else {
            return false;
        };
        if let Message::Ready(result) = msg {
            b.waiting = false;
            match result {
                Ok(shell) => {
                    if let Some(path) = shell.shell_cwd() {
                        b.cwd = path;
                    }
                    b.shell = Some(shell);
                    for key in std::mem::take(&mut b.pending) {
                        b.input(&key, &mut self.actions);
                    }
                }
                Err(error) => {
                    b.pending.clear();
                    b.error = Some(error);
                }
            }
        }
        let mut go = None;
        if let Some(shell) = b.shell.as_ref() {
            for event in shell.take_events() {
                // In particular, never let OSC 52 silently overwrite the clipboard.
                if let TermEvent::CwdChanged { path, by_user } = event {
                    b.cwd = path.clone();
                    go = (by_user && self.terminal.follow && shell.pending_cd().is_none())
                        .then_some(path);
                }
            }
        }
        // A more recent browser navigation takes precedence over a queued
        // prompt. Never redirect a sheet's operation to another directory.
        if let Some(path) = go
            && self.pane.dest_folder() == b.last_folder
            && b.last_folder.as_ref() != Some(&path)
            && self.alert.is_none()
            && self.pane.rename.is_none()
            && self.batch.is_none()
            && self.palette.is_none()
            && self.go_sheet.is_none()
            && self.tag_sheet.is_none()
        {
            b.last_folder = Some(path.clone());
            self.go_path(path, None);
            return true;
        }
        self.terminal.visible
    }

    pub fn paste_terminal(&mut self, data: &[u8]) {
        if !self.terminal.focused || self.alert.is_some() {
            return;
        }
        let Ok(text) = std::str::from_utf8(data) else {
            return;
        };
        self.terminal.paste = Some(text.to_owned());
        // With bracketed paste (bash ≥ 5.1, zsh, fish) a pasted line break doesn't run anything
        // until the user presses Return, so only ask when the shell would run it at once.
        let bracketed = self.terminal.body.as_ref().is_some_and(|b| b.snapshot.bracketed_paste);
        if !bracketed && text.chars().any(|c| c.is_control() && c != '\t') {
            self.alert = Some(crate::alert::Alert::new(
                AlertKind::TerminalPaste, "Paste into Terminal?",
                "This text contains line breaks or control characters. Pasting it could run commands immediately."
            ).buttons(&["Cancel", "Paste"], Some(0), Some(0)).caution());
        } else {
            self.terminal.finish_paste(true);
        }
    }

    /// Whether this frame's keys were consumed by the terminal.
    pub fn terminal_layout(
        &mut self,
        ui: &mut Ui,
        area: &mut Rect,
        top: f32,
        modal: bool,
        waker: Waker,
    ) -> bool {
        let d = &mut self.terminal;
        if self.panel.is_some() || (!d.visible && d.body.is_none()) {
            return false;
        }
        let size = d.geometry(ui, *area, top);
        area.h -= d.bounds.h;
        let folder = if d.follow || d.body.is_none() {
            self.pane.dest_folder()
        } else {
            None
        };
        let b = d.body.get_or_insert_with(Default::default);
        if b.shell.is_none() && !b.waiting && b.error.is_none() && d.visible {
            b.dark = ui.is_dark();
            b.cwd = folder
                .clone()
                .or_else(crate::model::home_dir)
                .unwrap_or_else(|| PathBuf::from("/"));
            b.last_folder = folder.clone();
            b.start(self.id, waker, size);
        }
        b.sync(if d.follow { folder } else { None });
        // Clicking the files gives them the keyboard back; the grabber leaves focus alone.
        if !modal
            && d.visible
            && let Some((_, pos)) = ui.input.pressed.last()
            && !grip_zone(d.bounds).contains(*pos)
        {
            d.focused = d.bounds.contains(*pos);
        }
        if d.focused {
            self.pane.pending_rename = None;
            if let Some(st) = self.pane.search.as_mut() {
                st.focused = false;
            }
            if let Some(f) = self.pane.filter.as_mut() {
                f.focused = false;
            }
        }
        if self.pane.rename.is_some() {
            d.focused = false;
        }
        let captured = d.focused && !modal;
        if captured {
            for k in &ui.input.keys {
                if crate::keymap::matches(k, &crate::commands::Cmd::ToggleTerminal) {
                    if !k.repeat {
                        d.focused = false;
                    }
                    break;
                }
                b.input(k, &mut self.actions);
            }
        }
        if let Some(shell) = &b.shell {
            let active = d.focused && self.state.activated && !modal;
            if active != b.last_focus {
                b.last_focus = active;
                shell.focus_changed(active);
            }
            if d.visible {
                if ui.is_dark() != b.dark {
                    b.dark = ui.is_dark();
                    shell.set_palette(palette(b.dark));
                }
                shell.resize(size.cols, size.rows, size.cell_w, size.cell_h);
            }
        }
        captured
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_projects_velocity_and_supports_flick_to_close() {
        assert_eq!(detent(60., 0., 600.), 0.);
        assert_eq!(detent(200., 0., 600.), THIRD);
        assert_eq!(detent(300., 0., 600.), 0.5);
        assert_eq!(detent(120., 600., 600.), 0.5);
        assert_eq!(detent(300., -800., 600.), 0.);
    }

    #[test]
    fn shell_is_lazy_until_presented() {
        let mut drawer = Drawer::default();
        assert!(drawer.follow && !drawer.visible && drawer.body.is_none());
        drawer.toggle();
        assert!(drawer.visible && drawer.focused);
        drawer.toggle();
        assert!(!drawer.visible && !drawer.focused && drawer.body.is_none());
    }

    #[test]
    fn terminal_keys_preserve_shell_controls() {
        assert_eq!(terminal_key(&Key::Space), Some(term::Key::Char(' ')));
        assert_eq!(terminal_key(&Key::Enter), Some(term::Key::Enter));
        assert_eq!(terminal_key(&Key::F(3)), Some(term::Key::F(3)));
        assert_eq!(terminal_key(&Key::Char('a')), None);
    }
}
