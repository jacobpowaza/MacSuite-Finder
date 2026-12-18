//! Column view: one column per folder level, a preview column for a selected file, horizontal
//! scrolling, per-column resize grips and keyboard navigation across columns.
//!
//! Column 0 is the tab's folder (and its selection); deeper columns are owned here and opened by
//! the browser when a folder is selected (`ColumnAction::Open`).

use std::path::PathBuf;

use gfx::{Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use platform::CursorIcon;
use ui::{Id, Scroller, Sense, Ui};

use super::{ViewAction, ViewCtx, item_click};
use crate::chrome::symbol;
use crate::icons::draw_entry_icon;
use crate::model::{Folder, Selection, format_size};

pub const COL_W: f32 = 245.0;
const ROW: f32 = 22.0;
const PREVIEW_W: f32 = 280.0;

pub struct Column {
    pub folder: Folder,
    pub sel: Selection,
    pub scroll: Scroller,
}

pub struct ColumnView {
    /// Columns after the first (the first is the tab's folder).
    pub cols: Vec<Column>,
    pub first_scroll: Scroller,
    pub hscroll: Scroller,
    pub widths: Vec<f32>,
    /// Column with keyboard focus (0 = the tab's folder).
    pub active: usize,
    resizing: Option<(usize, f32, f32)>,
    /// Scroll right to reveal the newest column on the next frame.
    reveal_last: bool,
}

pub enum ColumnAction {
    /// A folder at column `after` was selected: open `path` as column `after + 1`.
    Open { after: usize, path: PathBuf },
    /// Close columns deeper than `after`.
    Truncate { after: usize },
}

impl ColumnView {
    pub fn new() -> ColumnView {
        ColumnView { cols: Vec::new(), first_scroll: Scroller::new(), hscroll: Scroller::new(), widths: Vec::new(), active: 0, resizing: None, reveal_last: false }
    }

    pub fn reset(&mut self) {
        self.cols.clear();
        self.active = 0;
        self.first_scroll = Scroller::new();
        self.hscroll = Scroller::new();
    }

    fn width(&self, i: usize) -> f32 {
        self.widths.get(i).copied().unwrap_or(COL_W)
    }

    /// Install a loaded child column after `after`, dropping deeper ones.
    pub fn set_child(&mut self, after: usize, folder: Folder) {
        self.cols.truncate(after);
        self.cols.push(Column { folder, sel: Selection::default(), scroll: Scroller::new() });
        self.reveal_last = true;
    }

    pub fn truncate(&mut self, after: usize) {
        self.cols.truncate(after);
        if self.active > after {
            self.active = after;
        }
    }

    /// Path of the deepest open column (used for the window title).
    pub fn deepest(&self) -> Option<&PathBuf> {
        self.cols.last().map(|c| &c.folder.path)
    }

    pub fn folder_mut(&mut self, generation: u64) -> Option<&mut Column> {
        self.cols.iter_mut().find(|c| c.folder.generation == generation)
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut ViewCtx, show_hidden: bool, col_actions: &mut Vec<ColumnAction>) -> Vec<ViewAction> {
        let enabled_fn = ctx.enabled;
        let mut actions = Vec::new();
        let area = ctx.area;
        let top = ctx.top_inset;
        for c in &mut self.cols {
            c.folder.refresh_order(crate::model::SortKey::Name, true, show_hidden, false, false);
        }
        // Preview column when the deepest selection is a single file.
        let preview_entry = {
            let (f, s) = if self.cols.is_empty() { (ctx.folder, &*ctx.sel) } else { let c = self.cols.last().unwrap(); (&c.folder, &c.sel) };
            if s.len() == 1 { s.items.iter().next().and_then(|n| f.find(n)).map(|i| f.entries[i].clone()).filter(|e| !e.is_dir()) } else { None }
        };
        let n_cols = self.cols.len() + 1;
        let total_w: f32 = (0..n_cols).map(|i| self.width(i)).sum::<f32>() + if preview_entry.is_some() { PREVIEW_W } else { 0.0 };
        let hid = Id::new("col-hscroll");
        self.hscroll.update(ui, hid, area, Size::new(total_w.max(area.w), area.h));
        if self.reveal_last {
            self.reveal_last = false;
            let x = total_w - area.w;
            if x > self.hscroll.offset().x {
                self.hscroll.scroll_to_x(x, true);
            }
        }
        let hoff = self.hscroll.offset().x;

        ui.push_clip(area, 0.0);
        let t = ui.theme.clone();
        let font = FontSpec::regular(13.0);
        let mut x = area.x - hoff;
        for ci in 0..n_cols {
            let w = self.width(ci);
            let cr = rect(x, area.y, w, area.h);
            if cr.right() < area.x || cr.x > area.right() {
                x += w;
                continue;
            }
            let (folder, sel, scroll): (&Folder, &mut Selection, &mut Scroller) = if ci == 0 {
                (ctx.folder, &mut *ctx.sel, &mut self.first_scroll)
            } else {
                let c = &mut self.cols[ci - 1];
                (&c.folder, &mut c.sel, &mut c.scroll)
            };
            let n = folder.order.len();
            let content_h = top + 6.0 + n as f32 * ROW + 10.0;
            scroll.update(ui, Id::new(("col-scroll", ci)), cr, Size::new(w, content_h.max(cr.h)));
            let off = scroll.offset().y;
            let bg = ui.interact(Id::new(("col-bg", ci)), cr, Sense::CLICK);
            if bg.pressed {
                sel.clear();
                self.active = ci;
                col_actions.push(ColumnAction::Truncate { after: ci });
            }
            if bg.secondary {
                actions.push(ViewAction::Context(None, bg.press_pos));
            }
            let first = (((off - 6.0) / ROW).floor().max(0.0)) as usize;
            let vis = (cr.h / ROW).ceil() as usize + 2;
            let focused_col = ctx.focused && ci == self.active;
            for pos in first..(first + vis).min(n) {
                let e = folder.entry(folder.order[pos]);
                let y = top + 6.0 + pos as f32 * ROW - off;
                let row = rect(x + 6.0, y, w - 12.0, ROW);
                let selected = sel.contains(&e.name);
                let id = Id::new(("col-row", ci, &*e.name));
                let r = ui.interact(id, row, Sense::DRAG);
                if r.pressed || r.secondary {
                    self.active = ci;
                }
                {
                    let mut sub = ViewCtx { folder, sel: &mut *sel, focused: ctx.focused, area: cr, top_inset: top, cmd: ctx.cmd, shift: ctx.shift, rename: None, enabled: ctx.enabled, ring: None };
                    item_click(&mut sub, &e.name.clone(), &r, &mut actions);
                }
                if r.pressed && !ctx.cmd && !ctx.shift {
                    if e.is_dir() {
                        col_actions.push(ColumnAction::Open { after: ci, path: e.path.to_path_buf() });
                    } else {
                        col_actions.push(ColumnAction::Truncate { after: ci });
                    }
                }
                if selected || sel.contains(&e.name) {
                    let fill = if focused_col { t.selection } else { t.selection_unfocused };
                    ui.fill(row, 5.0, fill);
                }
                if ci == self.active && ctx.ring.as_deref() == Some(&*e.name) {
                    super::draw_ring(ui, row.inset(1.0), 5.0);
                }
                let sel_now = sel.contains(&e.name);
                let dim = if e.hidden { 0.5 } else { 1.0 } * if enabled_fn.is_none_or(|f| f(e)) { 1.0 } else { 0.4 };
                let git = folder.git.status(e);
                let col = if sel_now && focused_col { Color::WHITE } else if git == vcs::GitStatus::Ignored { t.secondary.mul_alpha(dim) } else { t.label.mul_alpha(dim) };
                let gutter = folder.git.gutter();
                draw_entry_icon(ui, e, rect(row.x + 6.0, y + 3.0, 16.0, 16.0), dim);
                let dots_w = super::tag_dots_width(e.tag_colors);
                let l = super::name_layout(ui, folder, e, font, TextOpts::single_line(row.w - 48.0 - dots_w - gutter, Truncate::Middle));
                ui.text(&l, pt(row.x + 28.0 + gutter, y + (ROW - l.height) * 0.5), col);
                let ring = if selected || sel.contains(&e.name) { if focused_col { t.selection } else { t.selection_unfocused } } else { t.window_bg };
                crate::archives::badge(ui, folder, e, rect(row.x + 6.0, y + 3.0, 16.0, 16.0));
                super::git_dot(ui, git, pt(row.x + 32.0, row.center().y), ring);
                super::draw_tag_dots(ui, e.tag_colors, row.x + 28.0 + gutter + l.width, y + ROW * 0.5, ring);
                if e.is_dir() {
                    symbol(ui, "chevron.right", pt(row.right() - 10.0, y + ROW * 0.5), 9.0, if sel_now && focused_col { Color::WHITE } else { t.secondary });
                }
            }
            // Column separator and resize grip.
            ui.fill(rect(x + w - 0.5, area.y + top, 0.5, area.h - top), 0.0, t.separator);
            let grip = rect(x + w - 4.0, area.y + top, 8.0, area.h - top);
            let gr = ui.interact(Id::new(("col-grip", ci)), grip, Sense::DRAG);
            if gr.hovered || gr.held {
                ui.set_cursor(CursorIcon::ColResize);
            }
            if gr.pressed {
                self.resizing = Some((ci, ui.pointer().x, w));
            }
            if gr.held
                && let Some((i, sx, sw)) = self.resizing
                && i == ci
            {
                let nw = (sw + ui.pointer().x - sx).clamp(120.0, 900.0);
                if self.widths.len() <= ci {
                    self.widths.resize(ci + 1, COL_W);
                }
                // Alt-drag resizes all columns (Finder: Option-drag).
                if ui.input.mods.alt {
                    self.widths.fill(nw);
                } else {
                    self.widths[ci] = nw;
                }
            }
            x += w;
        }
        if !ui.input.left_down {
            self.resizing = None;
        }
        if let Some(e) = preview_entry {
            let pr = rect(x, area.y + top, PREVIEW_W, area.h - top);
            draw_preview(ui, pr, &e);
        }
        ui.pop_clip();
        actions
    }

    /// Keyboard navigation; returns column actions. Up/Down move within the active column,
    /// Right enters the selected folder, Left returns to the parent column.
    pub fn arrow(&mut self, key: &platform::Key, folder0: &Folder, sel0: &mut Selection, actions: &mut Vec<ColumnAction>) -> Option<(usize, usize)> {
        use platform::Key;
        let ci = self.active.min(self.cols.len());
        match key {
            Key::Left => {
                if ci > 0 {
                    self.active = ci - 1;
                    // Keep the child column open but move focus.
                }
                None
            }
            Key::Right => {
                if ci < self.cols.len() {
                    let c = &mut self.cols[ci];
                    if let Some(&first) = c.folder.order.first() {
                        let name = c.folder.entry(first).name.clone();
                        let is_dir = c.folder.entry(first).is_dir();
                        let path = c.folder.entry(first).path.to_path_buf();
                        if c.sel.is_empty() {
                            c.sel.set_single(name);
                            self.active = ci + 1;
                            if is_dir {
                                actions.push(ColumnAction::Open { after: ci + 1, path });
                            }
                        } else {
                            self.active = ci + 1;
                        }
                    }
                }
                None
            }
            Key::Up | Key::Down => {
                let (f, s): (&Folder, &mut Selection) = if ci == 0 { (folder0, sel0) } else { let c = &mut self.cols[ci - 1]; (&c.folder, &mut c.sel) };
                let n = f.order.len();
                if n == 0 {
                    return None;
                }
                let cur = s.cursor.as_ref().and_then(|c| f.position(c));
                let next = match (cur, key) {
                    (None, _) => 0,
                    (Some(c), Key::Up) => c.saturating_sub(1),
                    (Some(c), _) => (c + 1).min(n - 1),
                };
                let e = f.entry(f.order[next]);
                s.set_single(e.name.clone());
                if e.is_dir() {
                    actions.push(ColumnAction::Open { after: ci, path: e.path.to_path_buf() });
                } else {
                    actions.push(ColumnAction::Truncate { after: ci });
                }
                Some((ci, next))
            }
            _ => None,
        }
    }

    /// Scroll the active column so row `pos` is visible.
    pub fn reveal(&mut self, ci: usize, pos: usize, top: f32) {
        let s = if ci == 0 { &mut self.first_scroll } else { match self.cols.get_mut(ci - 1) { Some(c) => &mut c.scroll, None => return } };
        s.ensure_visible(rect(0.0, top + 6.0 + pos as f32 * ROW, 10.0, ROW), top, 4.0, true);
    }
}

impl Default for ColumnView {
    fn default() -> Self {
        Self::new()
    }
}

/// Preview column: large icon, name, kind and size, then the dates.
pub fn draw_preview(ui: &mut Ui, r: Rect, e: &fsx::Entry) {
    let t = ui.theme.clone();
    let icon = 128.0f32.min(r.w - 48.0);
    let ir = rect(r.center().x - icon * 0.5, r.y + 24.0, icon, icon);
    if !crate::thumbs::draw_thumbnail(ui, e, ir) {
        draw_entry_icon(ui, e, ir, 1.0);
    }
    let mut y = ir.bottom() + 14.0;
    let name = ui.layout(&e.name, FontSpec::semibold(13.0), TextOpts { max_width: Some(r.w - 32.0), max_lines: 3, truncate: Truncate::Middle, align: gfx::Align::Center });
    ui.text(&name, pt(r.center().x - name.width * 0.5, y), t.label);
    y += name.height + 2.0;
    let sub = format!("{} – {}", e.kind_name(), format_size(e.size));
    let l = ui.layout(&sub, FontSpec::regular(11.0), TextOpts::single_line(r.w - 32.0, Truncate::End));
    ui.text(&l, pt(r.center().x - l.width * 0.5, y), t.secondary);
    y += l.height + 18.0;
    let h = ui.layout("Information", FontSpec::semibold(11.0), TextOpts::unbounded());
    ui.text(&h, pt(r.x + 16.0, y), t.label);
    y += h.height + 6.0;
    let rows: [(&str, String); 3] = [
        ("Created", e.created.map(crate::fmt::long_date).unwrap_or_else(|| "--".into())),
        ("Modified", crate::fmt::long_date(e.modified)),
        ("Last opened", crate::fmt::long_date(e.accessed)),
    ];
    for (k, v) in rows {
        ui.fill(rect(r.x + 16.0, y, r.w - 32.0, 0.5), 0.0, t.separator);
        y += 5.0;
        let kl = ui.layout(k, FontSpec::regular(11.0), TextOpts::unbounded());
        let vl = ui.layout(&v, FontSpec::regular(11.0), TextOpts::single_line(r.w - 32.0 - kl.width - 12.0, Truncate::End));
        ui.text(&kl, pt(r.x + 16.0, y), t.secondary);
        ui.text(&vl, pt(r.right() - 16.0 - vl.width, y), t.label);
        y += kl.height + 5.0;
    }
}
