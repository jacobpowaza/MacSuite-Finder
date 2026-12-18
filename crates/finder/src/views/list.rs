//! List view: sortable columns, alternating rows, virtualized.

use std::sync::Arc;

use ahash::AHashSet;
use gfx::{Align, Color, FontSpec, Point, Rect, Size, TextOpts, Truncate, pt, rect};
use platform::CursorIcon;
use ui::theme::metrics as m;
use ui::{Id, Scroller, Sense, Ui};

use super::{ViewAction, ViewCtx, draw_marquee, item_click, rect_between};
use crate::chrome::symbol;
use crate::fmt::list_date;
use crate::icons::draw_entry_icon;
use crate::model::{DirSize, SortKey, format_size};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Column {
    pub key: SortKey,
    pub width: f32,
    pub right_align: bool,
}

pub struct ListView {
    pub scroll: Scroller,
    pub columns: Vec<Column>,
    marquee: Option<(Point, AHashSet<Arc<str>>)>,
    resizing: Option<(usize, f32, f32)>,
    pub columns_changed: bool,
    press_was_sole_selection: bool,
    pub extra_top: f32,
    /// Show calculated folder sizes (View Options ▸ "Calculate all sizes").
    pub calc_sizes: bool,
    /// Display positions of the rows on screen in the last frame (first, end).
    pub visible: (usize, usize),
}

/// How long a calculated folder size takes to cross-fade in over its "—" placeholder.
const SIZE_FADE: f32 = 0.2;

/// Header top (below the floating toolbar) and height.
pub const HEADER_TOP: f32 = 52.0;
const ROW: f32 = m::LIST_ROW;
/// Rows inset from the view's left edge (sidebar edge).
const ROW_INSET: f32 = 10.5;
const NAME_X: f32 = 48.0;

pub enum ListAction {
    Sort(SortKey),
}

impl ListView {
    pub fn new() -> ListView {
        ListView {
            scroll: Scroller::new(),
            columns: vec![
                Column { key: SortKey::Name, width: 0.0, right_align: false },
                Column { key: SortKey::DateModified, width: 200.0, right_align: false },
                Column { key: SortKey::Size, width: 84.0, right_align: true },
                Column { key: SortKey::Kind, width: 160.0, right_align: false },
            ],
            marquee: None,
            resizing: None,
            columns_changed: false,
            press_was_sole_selection: false,
            extra_top: 0.0,
            calc_sizes: false,
            visible: (0, 0),
        }
    }

    pub fn column_settings(&self) -> Vec<(SortKey, f32)> {
        self.columns.iter().map(|c| (c.key, c.width)).collect()
    }

    pub fn restore_columns(&mut self, saved: &[(SortKey, f32)]) {
        self.resizing = None;
        self.columns = Self::new().columns;
        if saved.is_empty() { return; }
        self.columns.truncate(1);
        for &(key, width) in saved {
            if width.is_finite() && !self.columns.iter().any(|c| c.key == key) {
                self.columns.push(Column { key, width: width.clamp(50.0, 600.0), right_align: key == SortKey::Size });
            }
        }
    }

    /// Content y of the row at display position `pos`.
    pub fn row_y(&self, groups: &[crate::model::Group], pos: usize) -> f32 {
        self.rows_top() + super::RowLayout { groups, row: ROW }.y_of(pos)
    }

    /// Scroll by `dy` at once (keeps a re-sorted row in place).
    pub fn shift(&mut self, dy: f32) {
        let y = self.scroll.y.pos + dy;
        self.scroll.scroll_to_y(y, false);
    }

    fn rows_top(&self) -> f32 {
        HEADER_TOP + self.extra_top + m::LIST_HEADER
    }

    pub fn reveal(&mut self, area: Rect, pos: usize, groups: &[crate::model::Group], animated: bool) {
        let _ = area;
        let y = self.rows_top() + super::RowLayout { groups, row: ROW }.y_of(pos);
        self.scroll.ensure_visible(rect(0.0, y, 10.0, ROW), self.rows_top(), 4.0, animated);
    }

    /// Widths with the Name column taking the remaining space.
    fn layout_columns(&self, area: Rect) -> Vec<(Column, f32, f32)> {
        // Keep whole columns in a compact pane. Never mutate saved widths on resize.
        let mut count = self.columns.len();
        let mut fixed: f32 = self.columns.iter().skip(1).map(|c| c.width).sum();
        while count > 1 && fixed + 140.0 > area.w - 2.0 * ROW_INSET {
            count -= 1;
            fixed -= self.columns[count].width;
        }
        let left = area.x + ROW_INSET;
        let right = area.right() - ROW_INSET;
        let name_w = (right - left - fixed).max(0.0);
        let mut x = left;
        let mut out = Vec::new();
        for (i, c) in self.columns.iter().take(count).enumerate() {
            let w = if i == 0 { name_w } else { c.width };
            out.push((*c, x, w));
            x += w;
        }
        out
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut ViewCtx, sort: SortKey, ascending: bool) -> (Vec<ViewAction>, Option<ListAction>) {
        let mut actions = Vec::new();
        let mut list_action = None;
        let area = ctx.area;
        self.extra_top = ctx.top_inset - m::TOOLBAR_HEIGHT;
        let n = ctx.folder.order.len();
        let top = self.rows_top();
        let rl = super::RowLayout { groups: &ctx.folder.groups, row: ROW };
        let grouped = !ctx.folder.groups.is_empty();
        let content_h = top + rl.height(n) + 12.0;
        let sid = Id::new("list-scroll");
        self.scroll.update(ui, sid, area, Size::new(area.w, content_h.max(area.h)));
        let off = self.scroll.offset().y;
        let cols = self.layout_columns(area);
        let t = ui.theme.clone();
        let font = FontSpec::regular(13.0);

        let bg = ui.interact(Id::new("list-bg"), area, Sense::DRAG);
        if bg.pressed && !ctx.cmd && !ctx.shift {
            ctx.sel.clear();
        }
        if bg.secondary {
            ctx.sel.clear();
            actions.push(ViewAction::Context(None, bg.press_pos));
        }
        if bg.drag_started {
            self.marquee = Some((pt(bg.press_pos.x, bg.press_pos.y + off), if ctx.cmd || ctx.shift { ctx.sel.items.clone() } else { AHashSet::new() }));
        }

        ui.push_clip(area, 0.0);
        let sel_fill = if ctx.focused { t.selection } else { t.selection_unfocused };
        let sel_text = if ctx.focused { Color::WHITE } else { t.label };
        let row_left = area.x + ROW_INSET;
        let row_w = area.w - ROW_INSET * 2.0;

        // Alternating background bands extend past the last item to fill the view.
        let first = (((off + ctx.top_inset - top) / ROW).floor().max(0.0)) as usize;
        let visible_rows = (area.h / ROW).ceil() as usize + 2;
        if !grouped {
            for i in first..first + visible_rows {
                let y = top + i as f32 * ROW - off;
                if i % 2 == 1 {
                    ui.fill(rect(row_left, y, row_w, ROW), 6.0, t.alt_row);
                }
            }
        }
        // Grouped: bands restart in each group and stop at its last item; headings above.
        let (first, visible_rows) = if grouped {
            let lo = rl.pos_at(off + ctx.top_inset - top, n);
            let hi = (rl.pos_at(off + area.h - top, n) + 2).max(lo);
            (lo, hi - lo)
        } else {
            (first, visible_rows)
        };
        for g in ctx.folder.groups.iter() {
            let hy = top + rl.y_of(g.start) - super::GROUP_HEADER - off;
            if hy + super::GROUP_HEADER < area.y || hy > area.bottom() {
                continue;
            }
            super::draw_group_header(ui, &g.title, row_left, hy, row_w);
        }

        let marquee_rect = self.marquee.as_ref().map(|(s, _)| rect_between(*s, pt(ui.input.pointer.x, ui.input.pointer.y + off)));
        if let (Some(mr), Some((_, base))) = (marquee_rect, self.marquee.as_ref()) {
            let mut items = base.clone();
            let lo = rl.pos_at(mr.y - top, n);
            let hi = rl.pos_at(mr.bottom() - top, n) + 1;
            for pos in lo..hi.min(n) {
                let ry = top + rl.y_of(pos);
                if ry + ROW <= mr.y || ry >= mr.bottom() {
                    continue;
                }
                let name = ctx.folder.entry(ctx.folder.order[pos]).name.clone();
                if base.contains(&name) && ctx.cmd {
                    items.remove(&name);
                } else {
                    items.insert(name);
                }
            }
            ctx.sel.items = items;
        }

        self.visible = (first.min(n), (first + visible_rows).min(n));
        for pos in first..(first + visible_rows).min(n) {
            let e = ctx.folder.entry(ctx.folder.order[pos]);
            let y = top + rl.y_of(pos) - off;
            let row = rect(row_left, y, row_w, ROW);
            let parity = match ctx.folder.groups.get(rl_group(&ctx.folder.groups, pos)) {
                Some(g) if grouped => (pos - g.start) % 2,
                _ => pos % 2,
            };
            if grouped && parity == 1 {
                ui.fill(row, 6.0, t.alt_row);
            }
            let selected = ctx.sel.contains(&e.name);
            let id = Id::new(("row", &*e.name));
            let r = ui.interact(id, row, Sense::DRAG);
            if r.pressed {
                self.press_was_sole_selection = selected && ctx.sel.len() == 1;
            }
            item_click(ctx, &e.name.clone(), &r, &mut actions);
            let tx = area.x + NAME_X + ctx.folder.git.gutter();
            let name_end = cols.first().map(|(_, x, w)| x + w).unwrap_or(row.right());
            if r.clicked && r.click_count == 1 && self.press_was_sole_selection && !ctx.cmd && !ctx.shift {
                let tw = ui.measure(ctx.folder.label(e), font);
                let name_rect = rect(tx - 2.0, y, (tw + 4.0).min(name_end - tx), ROW);
                if name_rect.contains(r.press_pos) {
                    actions.push(ViewAction::Rename(e.name.clone()));
                }
            }
            let renaming = ctx.rename.as_ref().is_some_and(|rn| rn.name == e.name);
            if selected {
                // Adjacent selected rows merge into one rounded block.
                let starts_group = grouped && ctx.folder.groups.iter().any(|g| g.start == pos);
                let ends_group = grouped && ctx.folder.groups.iter().any(|g| g.start + g.len == pos + 1);
                let prev_sel = !starts_group && pos > 0 && ctx.sel.contains(&ctx.folder.entry(ctx.folder.order[pos - 1]).name);
                let next_sel = !ends_group && pos + 1 < n && ctx.sel.contains(&ctx.folder.entry(ctx.folder.order[pos + 1]).name);
                let rt = if prev_sel { 0.0 } else { 6.0 };
                let rb = if next_sel { 0.0 } else { 6.0 };
                ui.fill(row, [rt, rt, rb, rb], sel_fill);
            }
            if ctx.ring.as_deref() == Some(&*e.name) {
                super::draw_ring(ui, row.inset(1.0), 6.0);
            }
            let row_bg = if parity == 1 { t.window_bg.lerp(t.alt_row.with_alpha(1.0), t.alt_row.a) } else { t.window_bg };
            let dim = if e.hidden { 0.5 } else { 1.0 } * if ctx.is_enabled(e) { 1.0 } else { 0.4 };
            let git = ctx.folder.git.status(e);
            let text_col = if selected { sel_text } else if git == vcs::GitStatus::Ignored { t.secondary.mul_alpha(dim) } else { t.label.mul_alpha(dim) };
            let sec_col = if selected { sel_text.mul_alpha(0.85) } else { t.secondary.mul_alpha(dim) };
            for (c, x, w) in &cols {
                let (s, colr) = match c.key {
                    SortKey::Name => {
                        let ix = area.x + NAME_X - 6.0 - 16.0;
                        draw_entry_icon(ui, e, rect(ix, y + 2.0, 16.0, 16.0), dim);
                        crate::archives::badge(ui, ctx.folder, e, rect(ix, y + 2.0, 16.0, 16.0));
                        super::git_dot(ui, git, pt(tx - 8.0, row.center().y), if selected { sel_fill } else { row_bg });
                        if renaming && let Some(rn) = ctx.rename.as_deref_mut() {
                            let tr = rect(tx, y + 2.0, (x + w - tx - 8.0).max(40.0), ROW - 4.0);
                            let er = rn.draw(ui, tr, font, false);
                            actions.push(ViewAction::RenameField(er));
                            continue;
                        }
                        let dots_w = super::tag_dots_width(e.tag_colors);
                        let l = super::name_layout(ui, ctx.folder, e, font, TextOpts::single_line((x + w - tx - 8.0 - dots_w).max(10.0), Truncate::Middle));
                        ui.text(&l, pt(tx, y + (ROW - l.height) * 0.5), text_col);
                        super::draw_tag_dots(ui, e.tag_colors, tx + l.width, y + ROW * 0.5, if selected { sel_fill } else { row_bg });
                        continue;
                    }
                    SortKey::DateModified => (list_date(e.modified), sec_col),
                    SortKey::DateCreated => (e.created.map(list_date).unwrap_or_else(|| "--".into()), sec_col),
                    SortKey::DateLastOpened => (list_date(e.accessed), sec_col),
                    SortKey::DateAdded => (list_date(e.changed), sec_col),
                    SortKey::Size if e.is_dir() && self.calc_sizes => {
                        // A quiet "—" until the size arrives, then the value cross-fades in.
                        let (value, a) = match ctx.folder.dir_sizes.get(&e.name) {
                            Some(DirSize::Bytes { bytes, at }) => (Some(format_size(*bytes)), at.map(|t| (t.elapsed().as_secs_f32() / SIZE_FADE).min(1.0)).unwrap_or(1.0)),
                            Some(DirSize::None) => (Some("--".to_string()), 1.0),
                            None => (None, 0.0),
                        };
                        if a < 1.0 {
                            let quiet = if selected { sel_text.mul_alpha(0.6) } else { t.tertiary.mul_alpha(dim) };
                            right_cell(ui, "—", font, *x, *w, y, quiet.mul_alpha(1.0 - a));
                            if value.is_some() {
                                ui.animate_continuously();
                            }
                        }
                        if let Some(v) = value {
                            right_cell(ui, &v, font, *x, *w, y, sec_col.mul_alpha(a));
                        }
                        continue;
                    }
                    SortKey::Size => (if e.is_dir() { "--".into() } else { format_size(e.size) }, sec_col),
                    SortKey::Kind => (e.kind_name(), sec_col),
                    SortKey::Tags => {
                        super::draw_tag_dots(ui, e.tag_colors, *x + 4.0, y + ROW * 0.5, if selected { sel_fill } else { row_bg });
                        continue;
                    }
                };
                let opts = TextOpts { max_width: Some((w - 16.0).max(10.0)), max_lines: 1, truncate: Truncate::End, align: if c.right_align { Align::Right } else { Align::Left } };
                let l = ui.layout(&s, font, opts);
                let tx = if c.right_align { x + w - 10.0 - l.width } else { x + 8.0 };
                ui.text(&l, pt(tx, y + (ROW - l.height) * 0.5), colr);
            }
        }
        if let Some(mr) = marquee_rect {
            draw_marquee(ui, mr.offset(0.0, -off));
            let p = ui.input.pointer;
            let edge = 20.0;
            let dy = if p.y < area.y + top + edge { -((area.y + top + edge - p.y) * 0.5) } else if p.y > area.bottom() - edge { (p.y - (area.bottom() - edge)) * 0.5 } else { 0.0 };
            if dy != 0.0 {
                let y = self.scroll.y.pos + dy;
                self.scroll.scroll_to_y(y, false);
                ui.animate_continuously();
            }
        }
        if self.marquee.is_some() && !ui.input.left_down {
            self.marquee = None;
        }
        ui.pop_clip();

        // Column header (stays pinned below the toolbar; rows scroll under it).
        let hy = HEADER_TOP + self.extra_top;
        let header = rect(area.x, hy, area.w, m::LIST_HEADER);
        ui.fill(header, 0.0, t.window_bg);
        let hfont = FontSpec::medium(11.0);
        for (i, (c, x, w)) in cols.iter().enumerate() {
            let hr = rect(*x, hy, *w, m::LIST_HEADER);
            let hid = Id::new(("hdr", i));
            let r = ui.interact(hid, hr, Sense::CLICK);
            let sorted = c.key == sort;
            let col = if sorted { t.label } else { t.secondary };
            let l = ui.layout(c.key.title(), hfont, TextOpts::single_line(w - 24.0, Truncate::End));
            let tx = if c.right_align { x + w - 10.0 - l.width - if sorted { 14.0 } else { 0.0 } } else if i == 0 { area.x + NAME_X - 22.0 } else { x + 8.0 };
            ui.text(&l, pt(tx, hy + (m::LIST_HEADER - l.height) * 0.5), col);
            if sorted {
                let chev = if ascending { "chevron.up" } else { "chevron.down" };
                symbol(ui, chev, pt(x + w - 12.0, hy + m::LIST_HEADER * 0.5), 9.0, t.secondary);
            }
            if i > 0 {
                ui.fill(rect(*x, hy + 7.0, 1.0, m::LIST_HEADER - 14.0), 0.0, t.separator);
            }
            if r.clicked {
                list_action = Some(ListAction::Sort(c.key));
            }
            // Column resize handle at the right edge of fixed columns.
            if i > 0 {
                let handle = rect(*x - 3.0, hy, 6.0, m::LIST_HEADER);
                let hr2 = ui.interact(hid.with("resize"), handle, Sense::DRAG);
                if hr2.hovered || hr2.held {
                    ui.set_cursor(CursorIcon::ColResize);
                }
                if hr2.pressed {
                    self.resizing = Some((i, ui.input.pointer.x, c.width));
                }
                if hr2.held
                    && let Some((ci, sx, sw)) = self.resizing
                    && ci == i
                {
                    // Dragging the left edge of column i changes its width inversely.
                    let d = ui.input.pointer.x - sx;
                    let max_width = (area.w - 2.0 * ROW_INSET - 140.0 - cols.iter().skip(1).filter(|(c, _, _)| c.key != self.columns[i].key).map(|(_, _, w)| *w).sum::<f32>()).clamp(50.0, 600.0);
                    let width = (sw - d).clamp(50.0, max_width);
                    self.columns_changed |= self.columns[i].width != width;
                    self.columns[i].width = width;
                }
            }
        }
        if !ui.input.left_down {
            self.resizing = None;
        }
        ui.fill(rect(area.x, hy + m::LIST_HEADER - 1.0, area.w, 1.0), 0.0, t.separator);
        (actions, list_action)
    }
}

/// A right-aligned cell (the Size column).
fn right_cell(ui: &mut Ui, s: &str, font: FontSpec, x: f32, w: f32, y: f32, color: Color) {
    let opts = TextOpts { max_width: Some((w - 16.0).max(10.0)), max_lines: 1, truncate: Truncate::End, align: Align::Right };
    let l = ui.layout(s, font, opts);
    ui.text(&l, pt(x + w - 10.0 - l.width, y + (ROW - l.height) * 0.5), color);
}

/// Index of the group holding display position `pos`.
fn rl_group(groups: &[crate::model::Group], pos: usize) -> usize {
    groups.partition_point(|g| g.start <= pos).saturating_sub(1)
}

impl Default for ListView {
    fn default() -> Self {
        Self::new()
    }
}
