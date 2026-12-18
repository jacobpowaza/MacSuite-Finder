//! Editable text: inline rename fields, the search field, Go to Folder, Save panel names.
//!
//! macOS editing semantics: Ctrl stands in for ⌘ (select all, copy, cut, paste, undo), Alt for ⌥
//! (word movement/deletion); Home/End and Ctrl+Left/Right go to the line ends; Shift extends the
//! selection; double click selects a word, triple click everything.

use gfx::{Align, Color, FontSpec, Point, Rect, TextOpts, Truncate, pt, rect};
use platform::{CursorIcon, Key};

use crate::ui::{Id, Request, Sense, Ui};

#[derive(Clone, Default)]
pub struct TextEdit {
    password: bool,
    pub text: String,
    /// Caret byte index.
    pub cursor: usize,
    /// Selection anchor (byte index); equal to `cursor` when nothing is selected.
    pub anchor: usize,
    /// Horizontal scroll for single-line fields.
    scroll_x: f32,
    undo: Vec<(String, usize, usize)>,
    redo: Vec<(String, usize, usize)>,
    /// Time of the last edit or caret move (the caret stays solid for a moment after typing).
    last_activity: f64,
    dragging: bool,
    /// Whether the next typed character should coalesce into the previous undo step.
    coalesce: bool,
}

/// What happened in the field this frame.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct EditResponse {
    pub changed: bool,
    /// Return/Enter pressed.
    pub submitted: bool,
    /// Escape pressed.
    pub cancelled: bool,
    /// Tab / Shift+Tab pressed.
    pub tab: Option<bool>,
    /// Up/Down pressed in a single-line field (used by search suggestions).
    pub vertical: Option<i32>,
    /// The field was clicked (focus it).
    pub clicked: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct EditStyle {
    pub font: FontSpec,
    pub color: Color,
    pub selection: Color,
    pub caret: Color,
    pub align: Align,
    /// Wrap onto several lines (icon view rename) instead of scrolling horizontally.
    pub multiline: bool,
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn prev_boundary(s: &str, i: usize) -> usize {
    s[..i].char_indices().next_back().map(|(j, _)| j).unwrap_or(0)
}

fn next_boundary(s: &str, i: usize) -> usize {
    s[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(s.len())
}

fn prev_word(s: &str, i: usize) -> usize {
    let mut j = i;
    // Skip separators, then the word.
    while j > 0 {
        let p = prev_boundary(s, j);
        if is_word_char(s[p..j].chars().next().unwrap_or(' ')) {
            break;
        }
        j = p;
    }
    while j > 0 {
        let p = prev_boundary(s, j);
        if !is_word_char(s[p..j].chars().next().unwrap_or(' ')) {
            break;
        }
        j = p;
    }
    j
}

fn next_word(s: &str, i: usize) -> usize {
    let mut j = i;
    while j < s.len() {
        let c = s[j..].chars().next().unwrap_or(' ');
        if is_word_char(c) {
            break;
        }
        j += c.len_utf8();
    }
    while j < s.len() {
        let c = s[j..].chars().next().unwrap_or(' ');
        if !is_word_char(c) {
            break;
        }
        j += c.len_utf8();
    }
    j
}

/// Word around byte index `i` (for double click).
fn word_at(s: &str, i: usize) -> (usize, usize) {
    let c = s[i.min(s.len())..].chars().next();
    match c {
        Some(c) if is_word_char(c) => {
            let mut a = i;
            while a > 0 {
                let p = prev_boundary(s, a);
                if !is_word_char(s[p..a].chars().next().unwrap_or(' ')) {
                    break;
                }
                a = p;
            }
            let mut b = i;
            while b < s.len() {
                let ch = s[b..].chars().next().unwrap_or(' ');
                if !is_word_char(ch) {
                    break;
                }
                b += ch.len_utf8();
            }
            (a, b)
        }
        Some(c) => (i, i + c.len_utf8()),
        None => (i, i),
    }
}

impl std::fmt::Debug for TextEdit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextEdit").field("text", &if self.password { "[redacted]" } else { self.text.as_str() }).finish_non_exhaustive()
    }
}

impl TextEdit {
    /// Password entry masks text before layout, keeps no edit history and forbids copy/cut.
    pub fn password() -> TextEdit {
        TextEdit { password: true, ..Default::default() }
    }

    // TextLayout uses byte indices. Map to/from one bullet per Unicode scalar.
    fn display_index(&self, index: usize) -> usize {
        if self.password { self.text[..index].chars().count() * '•'.len_utf8() } else { index }
    }

    fn input_index(&self, index: usize) -> usize {
        if self.password {
            self.text.char_indices().nth(index / '•'.len_utf8()).map_or(self.text.len(), |(i, _)| i)
        } else {
            index.min(self.text.len())
        }
    }

    pub fn new(text: impl Into<String>) -> TextEdit {
        let text = text.into();
        let n = text.len();
        TextEdit { text, cursor: n, anchor: n, ..Default::default() }
    }

    /// New field with a range selected (Finder selects the name without its extension).
    pub fn with_selection(text: impl Into<String>, start: usize, end: usize) -> TextEdit {
        let mut t = TextEdit::new(text);
        t.anchor = start.min(t.text.len());
        t.cursor = end.min(t.text.len());
        t
    }

    pub fn selection(&self) -> (usize, usize) {
        (self.cursor.min(self.anchor), self.cursor.max(self.anchor))
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selected_text(&self) -> &str {
        let (a, b) = self.selection();
        &self.text[a..b]
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn set_text(&mut self, s: impl Into<String>) {
        self.text = s.into();
        self.cursor = self.text.len();
        self.anchor = self.cursor;
    }

    fn snapshot(&mut self, coalesce: bool) {
        if self.password { return; }
        if !(coalesce && self.coalesce) {
            self.undo.push((self.text.clone(), self.cursor, self.anchor));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
        self.redo.clear();
        self.coalesce = coalesce;
    }

    /// Replace the selection with `s`.
    pub fn insert(&mut self, s: &str) {
        let s: String = s.chars().filter(|c| !c.is_control() || *c == '\t').collect();
        if s.is_empty() && !self.has_selection() {
            return;
        }
        let single = s.chars().count() == 1;
        self.snapshot(single && !self.has_selection());
        let (a, b) = self.selection();
        self.text.replace_range(a..b, &s);
        self.cursor = a + s.len();
        self.anchor = self.cursor;
        // Typing continues the same undo step.
        self.coalesce = single;
    }

    fn delete_range(&mut self, a: usize, b: usize) {
        if a == b {
            return;
        }
        self.snapshot(false);
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.anchor = a;
    }

    fn move_to(&mut self, i: usize, extend: bool) {
        self.cursor = i.min(self.text.len());
        if !extend {
            self.anchor = self.cursor;
        }
        self.coalesce = false;
    }

    pub fn undo(&mut self) -> bool {
        if let Some((t, c, a)) = self.undo.pop() {
            self.redo.push((std::mem::replace(&mut self.text, t), self.cursor, self.anchor));
            self.cursor = c;
            self.anchor = a;
            self.coalesce = false;
            true
        } else {
            false
        }
    }

    pub fn redo(&mut self) -> bool {
        if let Some((t, c, a)) = self.redo.pop() {
            self.undo.push((std::mem::replace(&mut self.text, t), self.cursor, self.anchor));
            self.cursor = c;
            self.anchor = a;
            true
        } else {
            false
        }
    }

    /// Handle keyboard input. Call only while the field has focus.
    pub fn handle_keys(&mut self, ui: &mut Ui) -> EditResponse {
        let mut r = EditResponse::default();
        let keys = ui.input.keys.clone();
        let before = self.text.clone();
        for k in keys {
            let cmd = k.mods.ctrl;
            let alt = k.mods.alt;
            let shift = k.mods.shift;
            let (a, b) = self.selection();
            match &k.key {
                Key::Enter => r.submitted = true,
                Key::Escape => r.cancelled = true,
                Key::Tab => r.tab = Some(!shift),
                Key::Up => r.vertical = Some(-1),
                Key::Down => r.vertical = Some(1),
                Key::Left => {
                    let i = if cmd {
                        0
                    } else if alt {
                        prev_word(&self.text, self.cursor)
                    } else if self.has_selection() && !shift {
                        a
                    } else {
                        prev_boundary(&self.text, self.cursor)
                    };
                    self.move_to(i, shift);
                }
                Key::Right => {
                    let i = if cmd {
                        self.text.len()
                    } else if alt {
                        next_word(&self.text, self.cursor)
                    } else if self.has_selection() && !shift {
                        b
                    } else {
                        next_boundary(&self.text, self.cursor)
                    };
                    self.move_to(i, shift);
                }
                Key::Home => self.move_to(0, shift),
                Key::End => self.move_to(self.text.len(), shift),
                Key::Backspace => {
                    if self.has_selection() {
                        self.delete_range(a, b);
                    } else if cmd {
                        self.delete_range(0, self.cursor);
                    } else if alt {
                        let p = prev_word(&self.text, self.cursor);
                        self.delete_range(p, self.cursor);
                    } else if self.cursor > 0 {
                        let p = prev_boundary(&self.text, self.cursor);
                        self.snapshot(true);
                        self.text.replace_range(p..self.cursor, "");
                        self.cursor = p;
                        self.anchor = p;
                    }
                }
                Key::Delete => {
                    if self.has_selection() {
                        self.delete_range(a, b);
                    } else if alt {
                        let n = next_word(&self.text, self.cursor);
                        self.delete_range(self.cursor, n);
                    } else if self.cursor < self.text.len() {
                        let n = next_boundary(&self.text, self.cursor);
                        self.delete_range(self.cursor, n);
                    }
                }
                Key::Char('a') if cmd => self.select_all(),
                Key::Char('c') if cmd && !self.password => {
                    if self.has_selection() {
                        ui.request(Request::SetClipboard(text_clip(self.selected_text())));
                    }
                }
                Key::Char('x') if cmd && !self.password => {
                    if self.has_selection() {
                        ui.request(Request::SetClipboard(text_clip(self.selected_text())));
                        self.delete_range(a, b);
                    }
                }
                Key::Char('v') if cmd => ui.request(Request::PasteText),
                Key::Char('z') if cmd && shift => {
                    self.redo();
                }
                Key::Char('z') if cmd => {
                    self.undo();
                }
                _ if cmd => {}
                _ => {
                    if let Some(t) = &k.text {
                        self.insert(t);
                    }
                }
            }
            self.last_activity = ui.time();
        }
        if let Some(p) = ui.take_paste() {
            // A single-line field takes the first line only, like NSTextField.
            let line = p.lines().next().unwrap_or("").to_string();
            self.insert(&line);
            self.last_activity = ui.time();
        }
        r.changed = self.text != before;
        r
    }

    fn layout(&self, ui: &mut Ui, style: &EditStyle, width: f32) -> std::sync::Arc<gfx::TextLayout> {
        let opts = if style.multiline {
            TextOpts { max_width: Some(width), max_lines: 0, truncate: Truncate::None, align: style.align }
        } else {
            TextOpts { max_width: None, max_lines: 1, truncate: Truncate::None, align: Align::Left }
        };
        if self.password && !self.text.is_empty() {
            return ui.layout(&"•".repeat(self.text.chars().count()), style.font, opts);
        }
        // An empty layout still needs a line for the caret.
        let s = if self.text.is_empty() { " " } else { self.text.as_str() };
        ui.layout(s, style.font, opts)
    }

    /// Height the field needs at `width` (multi-line fields grow with their text).
    pub fn measure(&self, ui: &mut Ui, style: &EditStyle, width: f32) -> (f32, f32) {
        let l = self.layout(ui, style, width);
        (l.width, l.height.max(style.font.size * 1.25))
    }

    /// Draw the text with caret and selection inside `r` (the text box, no padding), and handle
    /// mouse interaction. Keyboard input is handled by [`TextEdit::handle_keys`].
    pub fn draw(&mut self, ui: &mut Ui, id: Id, r: Rect, style: &EditStyle, focused: bool) -> EditResponse {
        let mut resp = EditResponse::default();
        let l = self.layout(ui, style, r.w);
        // Horizontal scrolling keeps the caret visible in single-line fields.
        let (cx, cline) = if self.text.is_empty() { (0.0, 0) } else { l.caret_x(self.display_index(self.cursor)) };
        if !style.multiline {
            let vis = r.w - 2.0;
            if l.width <= vis {
                self.scroll_x = match style.align {
                    Align::Center => -(vis - l.width) * 0.5,
                    Align::Right => -(vis - l.width),
                    Align::Left => 0.0,
                };
            } else {
                if cx - self.scroll_x > vis {
                    self.scroll_x = cx - vis;
                }
                if cx - self.scroll_x < 0.0 {
                    self.scroll_x = cx;
                }
                self.scroll_x = self.scroll_x.clamp(0.0, (l.width - vis).max(0.0));
            }
        } else {
            self.scroll_x = 0.0;
        }
        let origin = pt(r.x - self.scroll_x, r.y);

        // Mouse.
        let hit = ui.interact(id, r.expand(2.0), Sense::DRAG);
        if hit.hovered {
            ui.set_cursor(CursorIcon::Text);
        }
        let index_at = |this: &Self, l: &gfx::TextLayout, p: Point| -> usize {
            let line = l.lines.iter().position(|li| p.y - origin.y < li.top + li.height).unwrap_or(l.lines.len().saturating_sub(1));
            let lx = l.lines.get(line).map(|li| li.x).unwrap_or(0.0);
            this.input_index(l.hit_index(p.x - origin.x - lx, line))
        };
        if hit.pressed {
            resp.clicked = true;
            let i = index_at(self, &l, ui.pointer());
            match hit.click_count {
                2 => {
                    let (a, b) = word_at(&self.text, i);
                    self.anchor = a;
                    self.cursor = b;
                }
                n if n >= 3 => self.select_all(),
                _ => self.move_to(i, ui.input.mods.shift),
            }
            self.dragging = hit.click_count == 1;
            self.last_activity = ui.time();
        }
        if hit.dragging && self.dragging {
            self.cursor = index_at(self, &l, ui.pointer());
        }
        if hit.drag_released {
            self.dragging = false;
        }

        ui.push_clip(r.expand(1.0), 0.0);
        // Selection.
        let (a, b) = self.selection();
        let (a, b) = (self.display_index(a), self.display_index(b));
        if a != b {
            let sel = if focused { style.selection } else { style.selection.with_alpha(style.selection.a * 0.5) };
            for (li, line) in l.lines.iter().enumerate() {
                if b < line.start || a > line.end {
                    continue;
                }
                let (x0, _) = if a <= line.start { (0.0, li) } else { l.caret_x(a) };
                let (x1, _) = if b >= line.end { (line.width, li) } else { l.caret_x(b) };
                let x0 = if a <= line.start { 0.0 } else { x0 };
                ui.fill(rect(origin.x + line.x + x0, origin.y + line.top, (x1 - x0).max(1.0), line.height), 2.0, sel);
            }
        }
        if !self.text.is_empty() {
            ui.text(&l, origin, style.color);
        }
        // Caret: solid while typing, then blinks (0.5 s on / 0.5 s off) like NSTextView.
        if focused && a == b {
            let t = ui.time() - self.last_activity;
            let on = t < 0.5 || ((t - 0.5) % 1.0) < 0.5;
            if on {
                let line = &l.lines[cline.min(l.lines.len().saturating_sub(1))];
                ui.fill(rect((origin.x + line.x + cx).round() - 0.5, origin.y + line.top + 1.0, 1.5, line.height - 2.0), 0.75, style.caret);
            }
            let next = if t < 0.5 { 0.5 - t } else { 0.5 - ((t - 0.5) % 0.5) };
            ui.redraw_in(next.max(0.016));
        }
        ui.pop_clip();
        resp
    }
}

fn text_clip(s: &str) -> Vec<(String, Vec<u8>)> {
    vec![("text/plain;charset=utf-8".into(), s.as_bytes().to_vec()), ("UTF8_STRING".into(), s.as_bytes().to_vec()), ("text/plain".into(), s.as_bytes().to_vec())]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        let s = "hello wide_world.txt";
        assert_eq!(next_word(s, 0), 5);
        assert_eq!(next_word(s, 5), 16);
        assert_eq!(prev_word(s, s.len()), 17);
        assert_eq!(word_at(s, 8), (6, 16));
    }

    #[test]
    fn masked_indices_and_history() {
        let mut edit = TextEdit::password();
        edit.insert("aλ🌍");
        for i in [0, 1, 3, 7] {
            assert_eq!(edit.input_index(edit.display_index(i)), i);
        }
        assert_eq!(edit.display_index(7), 9);
        assert!(!edit.undo());
        assert!(!format!("{edit:?}").contains("aλ"));
    }

    #[test]
    fn editing_and_undo() {
        let mut t = TextEdit::with_selection("report.pdf", 0, 6);
        t.insert("n");
        t.insert("o");
        assert_eq!(t.text, "no.pdf");
        t.undo();
        assert_eq!(t.text, "report.pdf");
        t.redo();
        assert_eq!(t.text, "no.pdf");
    }

    #[test]
    fn unicode_boundaries() {
        let mut t = TextEdit::new("aé😀");
        let p = prev_boundary(&t.text, t.text.len());
        assert_eq!(&t.text[p..], "😀");
        t.cursor = t.text.len();
        t.anchor = t.cursor;
        t.insert("x");
        assert_eq!(t.text, "aé😀x");
    }
}
