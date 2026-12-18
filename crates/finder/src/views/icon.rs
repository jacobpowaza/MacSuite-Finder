//! Icon view: a virtualized grid (only visible rows are laid out and drawn).

use std::sync::Arc;

use ahash::AHashSet;
use gfx::{Align, Color, FontSpec, Point, Rect, Size, TextOpts, Truncate, pt, rect};
use ui::theme::metrics as m;
use ui::{Id, Scroller, Sense, Ui};

use super::{ViewAction, ViewCtx, draw_marquee, item_click, rect_between};
use crate::icons::draw_entry_icon;

pub struct IconView {
    pub scroll: Scroller,
    /// Marquee start in content coordinates and the selection it started from.
    marquee: Option<(Point, AHashSet<Arc<str>>)>,
    pub icon_size: f32,
    pub label_font: FontSpec,
    /// The pressed item was already the only selected item (a click on its name renames).
    press_was_sole_selection: bool,
    /// Extra space below the toolbar (tab bar).
    pub extra_top: f32,
    /// View Options ▸ Show icon preview: image files show their thumbnails.
    pub show_preview: bool,
}

/// Grid geometry for the current width.
pub struct Grid {
    pub cols: usize,
    pub x0: f32,
    pub y0: f32,
    pub col_w: f32,
    pub row_h: f32,
    /// Group By: (first position, count, first row) per group; each group starts a new row
    /// below a heading.
    pub groups: Vec<(usize, usize, usize)>,
}

impl Grid {
    /// Group index of display position `i`.
    fn group_of(&self, i: usize) -> usize {
        self.groups.partition_point(|g| g.0 <= i).saturating_sub(1)
    }

    pub fn cell(&self, i: usize) -> Rect {
        if self.groups.is_empty() {
            let (r, c) = (i / self.cols, i % self.cols);
            return rect(self.x0 + c as f32 * self.col_w, self.y0 + r as f32 * self.row_h, self.col_w, self.row_h);
        }
        let gi = self.group_of(i);
        let (start, _, first_row) = self.groups[gi];
        let local = i - start;
        let (r, c) = (first_row + local / self.cols, local % self.cols);
        let y = self.y0 + r as f32 * self.row_h + (gi + 1) as f32 * super::GROUP_HEADER;
        rect(self.x0 + c as f32 * self.col_w, y, self.col_w, self.row_h)
    }

    /// Total rows (groups start on a new row).
    pub fn rows(&self, n: usize) -> usize {
        match self.groups.last() {
            Some(&(_, len, first)) => first + len.div_ceil(self.cols),
            None => n.div_ceil(self.cols),
        }
    }

    /// Content height below `y0`.
    pub fn height(&self, n: usize) -> f32 {
        self.rows(n) as f32 * self.row_h + self.groups.len() as f32 * super::GROUP_HEADER
    }

    /// Display positions whose cells intersect content rows `y_lo..y_hi`.
    pub fn visible(&self, n: usize, y_lo: f32, y_hi: f32) -> Vec<usize> {
        let mut out = Vec::new();
        let ranges: Vec<(usize, usize, f32)> = if self.groups.is_empty() {
            vec![(0, n, self.y0)]
        } else {
            self.groups.iter().enumerate().map(|(gi, &(s, len, fr))| (s, len, self.y0 + fr as f32 * self.row_h + (gi + 1) as f32 * super::GROUP_HEADER)).collect()
        };
        for (start, len, top) in ranges {
            let rows = len.div_ceil(self.cols);
            if top > y_hi || top + rows as f32 * self.row_h < y_lo {
                continue;
            }
            let r0 = ((y_lo - top) / self.row_h).floor().max(0.0) as usize;
            let r1 = (((y_hi - top) / self.row_h).ceil().max(0.0) as usize + 1).min(rows);
            for r in r0..r1 {
                for c in 0..self.cols {
                    let local = r * self.cols + c;
                    if local < len {
                        out.push(start + local);
                    }
                }
            }
        }
        out
    }

    /// Headings: (title index, top y in content coordinates).
    pub fn header_tops(&self) -> Vec<f32> {
        self.groups.iter().enumerate().map(|(gi, &(_, _, fr))| self.y0 + fr as f32 * self.row_h + gi as f32 * super::GROUP_HEADER).collect()
    }

    /// The position whose cell is nearest `p` among the given row (Up/Down keyboard moves).
    pub fn nearest_in_row(&self, n: usize, from: usize, dir: i32) -> usize {
        let c = self.cell(from);
        let mut best: Option<(f32, f32, usize)> = None;
        for i in 0..n {
            let ci = self.cell(i);
            let dy = (ci.y - c.y) * dir as f32;
            if dy <= 0.5 {
                continue;
            }
            let dx = (ci.x - c.x).abs();
            if best.is_none_or(|(by, bx, _)| dy < by - 0.5 || (dy - by).abs() <= 0.5 && dx < bx) {
                best = Some((dy, dx, i));
            }
        }
        best.map(|b| b.2).unwrap_or(from)
    }
}

const LABEL_W: f32 = 90.0;
/// First icon center: 96 pt below the window top, 62.5 pt right of the sidebar.
const FIRST_CENTER_Y: f32 = 96.0;
const FIRST_CENTER_X: f32 = 62.5;

impl IconView {
    pub fn new() -> IconView {
        IconView { scroll: Scroller::new(), marquee: None, icon_size: m::ICON_SIZE, label_font: FontSpec::regular(12.0), press_was_sole_selection: false, extra_top: 0.0, show_preview: true }
    }

    pub fn grid(&self, area: Rect, groups: &[crate::model::Group]) -> Grid {
        // 114 × 116 pt cells at the default 64 pt icon size (SPEC), growing with the icons.
        let col_w = (m::ICON_VIEW_COL + self.icon_size - m::ICON_SIZE).max(84.0);
        let row_h = (m::ICON_VIEW_ROW + self.icon_size - m::ICON_SIZE).max(70.0) + (self.label_font.size - 12.0).max(0.0) * 2.0;
        let x0 = area.x + FIRST_CENTER_X - col_w * 0.5;
        let usable = area.w - (x0 - area.x) * 2.0;
        let cols = ((usable / col_w).floor() as usize).max(1);
        // Cell top such that the icon center lands at FIRST_CENTER_Y for the first row.
        let y0 = FIRST_CENTER_Y + self.extra_top - self.icon_size * 0.5 - 4.0;
        let mut gs = Vec::with_capacity(groups.len());
        let mut row = 0;
        for g in groups {
            gs.push((g.start, g.len, row));
            row += g.len.div_ceil(cols);
        }
        Grid { cols, x0, y0, col_w, row_h, groups: gs }
    }

    fn icon_rect(&self, cell: Rect) -> Rect {
        let s = self.icon_size;
        rect(cell.center().x - s * 0.5, cell.y + 4.0, s, s)
    }

    /// Scroll so the item at display position `pos` is visible.
    pub fn reveal(&mut self, area: Rect, pos: usize, groups: &[crate::model::Group], top_inset: f32, animated: bool) {
        let g = self.grid(area, groups);
        let c = g.cell(pos);
        self.scroll.ensure_visible(rect(c.x - area.x, c.y, c.w, c.h), top_inset, 8.0, animated);
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut ViewCtx) -> Vec<ViewAction> {
        let mut actions = Vec::new();
        let area = ctx.area;
        self.extra_top = ctx.top_inset - m::TOOLBAR_HEIGHT;
        let g = self.grid(area, &ctx.folder.groups);
        let n = ctx.folder.order.len();
        let content_h = g.y0 + g.height(n) + 20.0;
        let sid = Id::new("icon-scroll");
        self.scroll.update(ui, sid, area, Size::new(area.w, content_h.max(area.h)));
        let off = self.scroll.offset().y;

        // Background: clicks clear the selection, drags draw a marquee.
        let bg = ui.interact(Id::new("icon-bg"), area, Sense::DRAG);
        let to_content = |p: Point| pt(p.x, p.y + off);
        if bg.pressed && !ctx.cmd && !ctx.shift {
            ctx.sel.clear();
        }
        if bg.secondary {
            ctx.sel.clear();
            actions.push(ViewAction::Context(None, bg.press_pos));
        }
        if bg.drag_started {
            self.marquee = Some((to_content(bg.press_pos), if ctx.cmd || ctx.shift { ctx.sel.items.clone() } else { AHashSet::new() }));
        }

        ui.push_clip(area, 0.0);
        let t = ui.theme.clone();
        let sel_fill = if ctx.focused { t.selection } else { t.selection_unfocused };
        let sel_text = if ctx.focused { Color::WHITE } else { t.label };
        let icon_back = if t.is_dark() { Color::rgba(1.0, 1.0, 1.0, 0.10) } else { Color::rgba(0.0, 0.0, 0.0, 0.08) };

        let marquee_rect = self.marquee.as_ref().map(|(start, _)| rect_between(*start, to_content(ui.input.pointer)));
        if let (Some(mr), Some((_, base))) = (marquee_rect, self.marquee.as_ref()) {
            // Recompute marquee selection over all items (cheap: pure arithmetic per item).
            let mut items = base.clone();
            for pos in 0..n {
                let cell = g.cell(pos);
                let ir = self.icon_rect(cell);
                let lr = rect(cell.center().x - LABEL_W * 0.5, ir.bottom() + 4.0, LABEL_W, 30.0);
                if ir.intersects(&mr) || lr.intersects(&mr) {
                    let name = ctx.folder.entry(ctx.folder.order[pos]).name.clone();
                    if base.contains(&name) && ctx.cmd {
                        items.remove(&name);
                    } else {
                        items.insert(name);
                    }
                }
            }
            ctx.sel.items = items;
        }

        for (gi, hy) in g.header_tops().into_iter().enumerate() {
            let y = hy - off;
            if y + super::GROUP_HEADER >= area.y && y <= area.bottom() {
                let w = g.cols as f32 * g.col_w;
                super::draw_group_header(ui, &ctx.folder.groups[gi].title, g.x0, y, w);
            }
        }
        for pos in g.visible(n, off, off + area.h) {
            {
                let idx = ctx.folder.order[pos];
                let e = ctx.folder.entry(idx);
                let mut cell = g.cell(pos);
                cell.y -= off;
                let ir = self.icon_rect(cell);
                let selected = ctx.sel.contains(&e.name);
                let dots_w = super::tag_dots_width(e.tag_colors);
                let lopts = TextOpts { max_width: Some(LABEL_W - dots_w), max_lines: 2, truncate: Truncate::Middle, align: Align::Center };
                let layout = super::name_layout(ui, ctx.folder, e, self.label_font.with_line_height(16.0), lopts);
                // Tag dots follow the label's last line; the label and dots center together.
                let last_w = layout.lines.last().map(|l| l.width).unwrap_or(layout.width);
                let lx = cell.center().x - layout.width * 0.5 - if layout.lines.len() <= 1 { dots_w * 0.5 } else { 0.0 };
                let ly = ir.bottom() + 5.0;
                let label_rect = rect(lx - 4.0, ly - 1.0, layout.width + 8.0 + if layout.lines.len() <= 1 { dots_w } else { 0.0 }, layout.height + 2.0);
                let id = Id::new(("icon", &*e.name));
                let hit = ir.union(&label_rect);
                let renaming = ctx.rename.as_ref().is_some_and(|rn| rn.name == e.name);
                let r = ui.interact(id, if renaming { ir } else { hit }, Sense::DRAG);
                if r.pressed {
                    self.press_was_sole_selection = selected && ctx.sel.len() == 1;
                }
                item_click(ctx, &e.name.clone(), &r, &mut actions);
                if r.clicked && r.click_count == 1 && self.press_was_sole_selection && label_rect.contains(r.press_pos) && !ctx.cmd && !ctx.shift {
                    actions.push(ViewAction::Rename(e.name.clone()));
                }

                if selected {
                    ui.fill(ir.inset(-4.0), 6.0, icon_back);
                }
                if ctx.ring.as_deref() == Some(&*e.name) {
                    super::draw_ring(ui, ir.inset(-4.0), 6.0);
                }
                let dim = if e.hidden { 0.5 } else { 1.0 } * if ctx.is_enabled(e) { 1.0 } else { 0.4 };
                if !(self.show_preview && self.icon_size >= 32.0 && dim >= 1.0 && crate::thumbs::draw_thumbnail(ui, e, ir.inset(self.icon_size * 0.06))) {
                    draw_entry_icon(ui, e, ir, dim);
                }
                let git = ctx.folder.git.status(e);
                crate::archives::badge(ui, ctx.folder, e, ir);
                super::git_dot(ui, git, pt(ir.x + 4.0, ir.bottom() - 4.0), t.window_bg);
                if renaming && let Some(rn) = ctx.rename.as_deref_mut() {
                    let font = self.label_font.with_line_height(16.0);
                    let style = super::Rename::style(ui, font, true);
                    // The field hugs the text and wraps once it reaches the cell width.
                    let tw = ui.measure(if rn.edit.text.is_empty() { " " } else { &rn.edit.text }, font);
                    let w = (tw + 4.0).clamp(24.0, LABEL_W + 22.0);
                    let (_, th) = rn.edit.measure(ui, &style, w);
                    let tr = rect(cell.center().x - w * 0.5, ly, w, th);
                    let er = rn.draw(ui, tr, font, true);
                    actions.push(ViewAction::RenameField(er));
                    continue;
                }
                if selected {
                    ui.fill(label_rect, 4.0, sel_fill);
                }
                let col = if selected { sel_text } else if git == vcs::GitStatus::Ignored { t.secondary.mul_alpha(dim) } else { t.label.mul_alpha(dim) };
                ui.text(&layout, pt(lx, ly), col);
                if e.tag_colors != 0 {
                    let line_x = lx + (layout.width - last_w) * 0.5 + last_w;
                    let cy = ly + layout.height - 8.0;
                    super::draw_tag_dots(ui, e.tag_colors, line_x, cy, if selected { sel_fill } else { t.window_bg });
                }
            }
        }
        if let Some(mr) = marquee_rect {
            draw_marquee(ui, mr.offset(0.0, -off));
            // Auto-scroll when dragging the marquee past the edges.
            let p = ui.input.pointer;
            let edge = 24.0;
            let dy = if p.y < area.y + ctx.top_inset + edge { -((area.y + ctx.top_inset + edge - p.y) * 0.5) } else if p.y > area.bottom() - edge { (p.y - (area.bottom() - edge)) * 0.5 } else { 0.0 };
            if dy != 0.0 {
                let y = self.scroll.y.pos + dy;
                self.scroll.scroll_to_y(y, false);
                ui.animate_continuously();
            }
        }
        if !bg.held && self.marquee.is_some() && !ui.input.left_down {
            self.marquee = None;
        }
        ui.pop_clip();
        actions
    }
}

impl Default for IconView {
    fn default() -> Self {
        Self::new()
    }
}
