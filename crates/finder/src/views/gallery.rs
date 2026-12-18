//! Gallery view (SPEC "Gallery view", "Gallery inspector pane"): a large preview of the selected
//! item, a strip of thumbnails along the bottom, and an inspector pane on the right.

use std::sync::Arc;

use gfx::{Align, Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use ui::{Id, Scroller, Sense, Ui};

use super::{ViewAction, ViewCtx, item_click};
use crate::fmt::long_date;
use crate::model::format_size;
use crate::icons::draw_entry_icon;

/// Inspector pane width.
pub const INSPECTOR_W: f32 = 239.0;
/// Thumbnail strip: 59 pt pitch, 48 pt icon canvas, 54 pt selection.
const PITCH: f32 = 59.0;
const THUMB: f32 = 48.0;
const SEL: f32 = 54.0;
/// Strip row center above the window bottom.
const STRIP_CENTER_FROM_BOTTOM: f32 = 31.75;

pub struct GalleryView {
    pub strip: Scroller,
    details: Scroller,
    strip_width: f32,
    /// The selection the strip last scrolled to (scroll only when it changes).
    revealed: Option<Arc<str>>,
    /// Inspector "Show More".
    pub show_more: bool,
    pub show_inspector: bool,
}

/// What the inspector asks the window to do.
pub enum GalleryAction {
    EditTags,
    /// "More…": the item's actions, anchored at a window point.
    More(gfx::Point),
}

impl GalleryView {
    pub fn new() -> GalleryView {
        GalleryView { strip: Scroller::horizontal(), details: Scroller::new(), strip_width: 0.0, revealed: None, show_more: false, show_inspector: true }
    }

    pub fn ui(&mut self, ui: &mut Ui, ctx: &mut ViewCtx, win_w: f32, win_h: f32) -> (Vec<ViewAction>, Option<GalleryAction>) {
        let mut actions = Vec::new();
        let mut gaction = None;
        let t = ui.theme.clone();
        let n = ctx.folder.order.len();
        let inspector = rect(win_w - INSPECTOR_W, 0.0, INSPECTOR_W, win_h);
        // A compact gallery keeps the preview and strip, with a caption in
        // place of the inspector. Restore the inspector as soon as it fits.
        let show_details = self.show_inspector && ctx.area.w >= INSPECTOR_W + 240.0 && win_h - ctx.top_inset >= 210.0;
        let area = if show_details { Rect::from_ltrb(ctx.area.x, ctx.area.y, inspector.x, ctx.area.bottom()) } else { ctx.area };

        // Like Finder, the gallery always shows something: select the first item.
        if ctx.sel.is_empty() && n > 0 {
            let first = ctx.folder.entry(ctx.folder.order[0]).name.clone();
            ctx.sel.set_single(first);
        }
        let current = ctx.sel.cursor.clone().filter(|c| ctx.sel.contains(c)).or_else(|| {
            ctx.folder.order.iter().map(|&i| ctx.folder.entry(i)).find(|e| ctx.sel.contains(&e.name)).map(|e| e.name.clone())
        });
        let cur_pos = current.as_ref().and_then(|c| ctx.folder.position(c));

        // Background: clicks clear, right-click is the folder menu.
        let bg = ui.interact(Id::new("gallery-bg"), area, Sense::CLICK);
        if bg.secondary {
            actions.push(ViewAction::Context(None, bg.press_pos));
        }

        // Hairline under the toolbar (not drawn in icon view).
        ui.fill(rect(area.x, ctx.top_inset - 5.0, area.w, 1.0), 0.0, if t.is_dark() { Color::rgb8(0x3A, 0x3F, 0x40) } else { t.separator });

        // Preview.
        let strip_cy = win_h - STRIP_CENTER_FROM_BOTTOM;
        let strip_top = strip_cy - SEL * 0.5 - 8.0;
        if let Some(pos) = cur_pos {
            let e = ctx.folder.entry(ctx.folder.order[pos]);
            let top = if show_details { 96.0f32.max(ctx.top_inset + 20.0) } else { ctx.top_inset + 8.0 };
            if !show_details {
                let caption = super::name_layout(ui, ctx.folder, e, FontSpec::regular(12.0), TextOpts::single_line((area.w - 32.0).max(1.0), Truncate::Middle));
                ui.text(&caption, pt(area.center().x - caption.width * 0.5, strip_top - caption.height), t.label);
            }
            let avail_h = (strip_top - 24.0 - top).max(40.0);
            let size = 384.0f32.min(avail_h).min(area.w - 60.0).max(32.0);
            let pr = rect(area.center().x - size * 0.5, top + (avail_h - size) * 0.5, size, size);
            let presp = ui.interact(Id::new(("gallery-preview", &*e.name)), pr, Sense::DRAG);
            if presp.secondary {
                actions.push(ViewAction::Context(Some(e.name.clone()), presp.press_pos));
            }
            if presp.clicked && presp.click_count >= 2 {
                actions.push(ViewAction::Open(vec![e.name.clone()]));
            }
            if presp.drag_started {
                actions.push(ViewAction::Drag(vec![e.name.clone()]));
            }
            if !crate::thumbs::draw_thumbnail_ex(ui, e, pr.inset(size * 0.06), false) {
                draw_entry_icon(ui, e, pr, 1.0);
            }
        }

        // Thumbnail strip (scrolls horizontally).
        let strip = rect(area.x, strip_cy - SEL * 0.5 - 4.0, area.w, SEL + 8.0);
        let content_w = n as f32 * PITCH + 16.0;
        let sid = Id::new("gallery-strip");
        self.strip.update(ui, sid, strip, Size::new(content_w.max(strip.w), strip.h));
        if current != self.revealed || self.strip_width != strip.w {
            if current != self.revealed {
                self.details.scroll_to_y(0.0, false);
            }
            self.strip_width = strip.w;
            if let Some(pos) = cur_pos {
                let x = 8.0 + pos as f32 * PITCH;
                self.strip.ensure_visible(rect(x - 8.0, 0.0, PITCH + 16.0, 1.0), 0.0, 0.0, self.revealed.is_some());
            }
            self.revealed = current.clone();
        }
        let off = self.strip.offset().x;
        ui.push_clip(strip, 0.0);
        let first = ((off - 8.0) / PITCH).floor().max(0.0) as usize;
        let last = (((off + strip.w) / PITCH).ceil() as usize + 1).min(n);
        for pos in first..last {
            let e = ctx.folder.entry(ctx.folder.order[pos]);
            let cx = strip.x + 8.0 + pos as f32 * PITCH + PITCH * 0.5 - off;
            let cell = rect(cx - SEL * 0.5, strip_cy - SEL * 0.5, SEL, SEL);
            let r = ui.interact(Id::new(("gthumb", &*e.name)), cell, Sense::DRAG);
            item_click(ctx, &e.name.clone(), &r, &mut actions);
            if ctx.sel.contains(&e.name) {
                let fill = if t.is_dark() { Color::rgb8(0x5C, 0x5E, 0x60) } else { Color::rgba(0.0, 0.0, 0.0, 0.10) };
                ui.fill(cell, 6.5, fill);
            }
            if ctx.ring.as_deref() == Some(&*e.name) {
                super::draw_ring(ui, cell.inset(1.0), 6.5);
            }
            let ir = rect(cx - THUMB * 0.5, strip_cy - THUMB * 0.5, THUMB, THUMB);
            if !crate::thumbs::draw_thumbnail(ui, e, ir.inset(4.5)) {
                draw_entry_icon(ui, e, ir, if e.hidden { 0.5 } else { 1.0 });
            }
            crate::archives::badge(ui, ctx.folder, e, ir);
        }
        ui.pop_clip();

        // Inspector.
        if show_details {
            let entry = cur_pos.map(|p| ctx.folder.entry(ctx.folder.order[p]));
            gaction = self.inspector(ui, inspector, entry, ctx.sel.len(), ctx.top_inset, entry.map(|e| ctx.folder.label(e)).unwrap_or_default());
        }
        (actions, gaction)
    }

    fn inspector(&mut self, ui: &mut Ui, r: Rect, e: Option<&fsx::Entry>, count: usize, top_inset: f32, label: &str) -> Option<GalleryAction> {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let fill = if dark { Color::rgb8(0x1E, 0x22, 0x24) } else { Color::rgb8(0xF2, 0xF2, 0xF4) };
        ui.fill(r, [0.0, ui::theme::metrics::WINDOW_RADIUS, ui::theme::metrics::WINDOW_RADIUS, 0.0], fill);
        ui.fill(rect(r.x, r.y, 1.0, r.h), 0.0, if dark { Color::rgb8(0x46, 0x4A, 0x4B) } else { t.separator });
        ui.interact(Id::new("gallery-inspector"), r, Sense::BLOCK);
        let mut action = None;
        let e = e?;
        let x = r.x + 10.0;
        let w = r.w - 20.0;

        // Header: icon, name, kind and size.
        let rows = 1 + usize::from(e.created.is_some()) + if self.show_more { 1 + usize::from(!e.is_dir()) + usize::from(e.path.parent().is_some()) } else { 0 };
        let viewport = rect(r.x, top_inset, r.w, (r.h - top_inset - 69.0).max(1.0));
        let details_id = Id::new("gallery-details");
        self.details.update(ui, details_id, viewport, Size::new(w, (202.0 + rows as f32 * 23.0).max(viewport.h)));
        ui.push_clip(viewport, 0.0);
        let ir = rect(x, top_inset + 16.0 - self.details.offset().y, 48.0, 48.0);
        if !crate::thumbs::draw_thumbnail(ui, e, ir.inset(4.5)) {
            draw_entry_icon(ui, e, ir, 1.0);
        }
        let tx = ir.right() + 8.0;
        let title = if count > 1 { format!("{count} items") } else { label.to_string() };
        let name = ui.layout(&title, FontSpec::bold(15.0), TextOpts { max_width: Some(r.right() - 10.0 - tx), max_lines: 2, truncate: Truncate::Middle, align: Align::Left });
        let sub = if e.is_dir() { e.kind_name() } else { format!("{} - {}", e.kind_name(), format_size(e.size)) };
        let subl = ui.layout(&sub, FontSpec::regular(13.0), TextOpts::single_line(r.right() - 10.0 - tx, Truncate::End));
        let block = name.height + 2.0 + subl.height;
        let by = ir.center().y - block * 0.5;
        ui.text(&name, pt(tx, by), t.label);
        ui.text(&subl, pt(tx, by + name.height + 2.0), t.secondary);
        let mut y = ir.bottom().max(by + block) + 18.0;

        // Information.
        let h = ui.layout("Information", FontSpec::bold(13.0), TextOpts::unbounded());
        ui.text(&h, pt(x, y), t.label);
        let more = ui.layout(if self.show_more { "Show Less" } else { "Show More" }, FontSpec::regular(11.0), TextOpts::unbounded());
        let mr = rect(x + w - more.width, y + h.height - more.height, more.width, more.height);
        let mresp = ui.interact(Id::new("gallery-more"), mr.expand(3.0), Sense::CLICK);
        ui.text(&more, mr.origin(), if mresp.held { t.accent.mul_alpha(0.7) } else { t.accent });
        if mresp.clicked {
            self.show_more = !self.show_more;
        }
        y += h.height + 6.0;
        let mut rows: Vec<(&str, String)> = Vec::new();
        if let Some(c) = e.created {
            rows.push(("Created", long_date(c)));
        }
        rows.push(("Modified", long_date(e.modified)));
        if self.show_more {
            rows.push(("Last opened", long_date(e.accessed)));
            if !e.is_dir() {
                rows.push(("Size", format!("{} ({} bytes)", format_size(e.size), crate::fmt::grouped(e.size))));
            }
            if let Some(parent) = e.path.parent() {
                rows.push(("Where", parent.to_string_lossy().into_owned()));
            }
        }
        for (label, value) in rows {
            let l = ui.layout(label, FontSpec::regular(11.0), TextOpts::unbounded());
            let v = ui.layout(&value, FontSpec::medium(11.0), TextOpts { max_width: Some(w - l.width - 12.0), max_lines: 1, truncate: Truncate::Middle, align: Align::Right });
            ui.text(&l, pt(x, y + 11.5 - l.height * 0.5), t.secondary);
            ui.text(&v, pt(x + w - v.width, y + 11.5 - v.height * 0.5), t.label);
            y += 23.0;
            ui.fill(rect(x, y - 0.5, w, 1.0), 0.0, if dark { Color::rgb8(0x25, 0x2A, 0x2B) } else { t.separator });
        }
        y += 14.0;

        // Tags.
        let th = ui.layout("Tags", FontSpec::bold(13.0), TextOpts::unbounded());
        ui.text(&th, pt(x, y), t.label);
        y += th.height + 6.0;
        let field = rect(x, y, w, 33.0);
        let fresp = ui.interact(Id::new("gallery-tags"), field, Sense::CLICK);
        ui.fill(field, 8.0, if dark { Color::rgb8(0x25, 0x2A, 0x2B) } else { t.window_bg });
        let tags = fsx::TagColor::ALL.iter().enumerate().filter(|(i, _)| e.tag_colors & (1 << i) != 0).map(|(_, c)| c.name()).collect::<Vec<_>>();
        if tags.is_empty() {
            let ph = ui.layout("Add Tags…", FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&ph, pt(field.x + 8.0, field.center().y - ph.height * 0.5), t.tertiary);
        } else {
            super::draw_tag_dots(ui, e.tag_colors, field.x + 4.0, field.center().y, ui.theme.window_bg);
            let l = ui.layout(&tags.join(", "), FontSpec::regular(13.0), TextOpts::single_line(w - 30.0 - super::tag_dots_width(e.tag_colors), Truncate::End));
            ui.text(&l, pt(field.x + 10.0 + super::tag_dots_width(e.tag_colors), field.center().y - l.height * 0.5), t.label);
        }
        if fresp.clicked {
            action = Some(GalleryAction::EditTags);
        }

        ui.pop_clip();
        self.details.scrollbars(ui, details_id, (0.0, 0.0));

        // Footer: "More…".
        let footer = rect(r.x + 1.0, r.bottom() - 69.0, r.w - 1.0, 69.0);
        ui.fill(footer, [0.0, 0.0, ui::theme::metrics::WINDOW_RADIUS, 0.0], if dark { Color::rgb8(0x25, 0x2A, 0x2B) } else { t.window_bg });
        let br = rect(footer.center().x - 30.0, footer.y + 12.0, 60.0, 42.0);
        let bresp = ui.interact(Id::new("gallery-more-btn"), br, Sense::CLICK);
        let col = if bresp.held { t.label } else { t.secondary };
        crate::chrome::symbol(ui, "ellipsis.circle", pt(br.center().x, br.y + 11.0), 15.0, col);
        let ml = ui.layout("More…", FontSpec::regular(11.0), TextOpts::unbounded());
        ui.text(&ml, pt(br.center().x - ml.width * 0.5, br.y + 24.0), col);
        if bresp.clicked {
            action = Some(GalleryAction::More(pt(br.center().x, br.y)));
        }
        action
    }
}

impl Default for GalleryView {
    fn default() -> Self {
        Self::new()
    }
}
