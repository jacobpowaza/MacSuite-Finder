//! Content views (icon, list, column, gallery) and their shared interaction logic.

pub mod column;
pub mod gallery;
pub mod icon;
pub mod list;

use std::sync::Arc;

use gfx::{Align, Color, FontSpec, Point, Rect};
use ui::{EditResponse, EditStyle, Id, Response, TextEdit, Ui};

use crate::model::{Folder, Selection};

#[derive(Debug, Clone)]
pub enum ViewAction {
    /// Open items (double click / Cmd+O).
    Open(Vec<Arc<str>>),
    /// Context menu for the clicked item (or the folder background when `None`).
    Context(Option<Arc<str>>, Point),
    /// Begin dragging the selected items.
    Drag(Vec<Arc<str>>),
    /// Start inline rename (click on the name of an already selected item, after a delay).
    Rename(Arc<str>),
    /// Mouse interaction with the inline rename field.
    RenameField(EditResponse),
}

/// An inline rename in progress.
pub struct Rename {
    pub name: Arc<str>,
    pub edit: TextEdit,
}

impl Rename {
    /// Start renaming `name`; like Finder, the name without its extension is selected.
    pub fn new(name: Arc<str>, is_dir: bool) -> Rename {
        let end = if is_dir { name.len() } else { crate::model::stem_len(&name) };
        Rename { edit: TextEdit::with_selection(name.to_string(), 0, end), name }
    }

    pub fn style(ui: &Ui, font: FontSpec, multiline: bool) -> EditStyle {
        let t = &ui.theme;
        EditStyle { font, color: t.label, selection: t.accent.with_alpha(if t.is_dark() { 0.45 } else { 0.3 }), caret: t.label, align: if multiline { Align::Center } else { Align::Left }, multiline }
    }

    /// Draw the field background and the editor in `text_rect`.
    pub fn draw(&mut self, ui: &mut Ui, text_rect: Rect, font: FontSpec, multiline: bool) -> EditResponse {
        let style = Rename::style(ui, font, multiline);
        let bg = ui.theme.text_field_bg;
        let border = ui.theme.accent.with_alpha(0.55);
        let fr = text_rect.inset_xy(-3.0, -1.0);
        ui.fill(fr.expand(2.5), 6.0, border.with_alpha(0.35));
        ui.fill_bordered(fr, 4.0, bg, border, 1.0);
        self.edit.draw(ui, Id::new(("rename-field", &*self.name)), text_rect, &style, true)
    }
}

fn name_layout(ui: &mut Ui, folder: &Folder, e: &fsx::Entry, font: FontSpec, opts: gfx::TextOpts) -> Arc<gfx::TextLayout> {
    let label = folder.label(e);
    if let Some(query) = folder.filter() {
        let emphasis = crate::model::match_ranges(label, query);
        ui.res.text.layout_emphasized(label, font, opts, emphasis)
    } else {
        ui.layout(label, font, opts)
    }
}

pub struct ViewCtx<'a> {
    pub folder: &'a Folder,
    pub sel: &'a mut Selection,
    /// The content view has keyboard focus (selection drawn in accent instead of gray).
    pub focused: bool,
    /// Area the view occupies (window coordinates); content may scroll under `top_inset`.
    pub area: Rect,
    pub top_inset: f32,
    pub cmd: bool,
    pub shift: bool,
    pub rename: Option<&'a mut Rename>,
    /// Items that can't be chosen (Open panel filters) are drawn dimmed and not selectable.
    pub enabled: Option<&'a dyn Fn(&fsx::Entry) -> bool>,
    /// Vim mode's keyboard cursor when it has moved away from the selection: drawn as a focus
    /// ring around that item (see `BrowserWindow::vim_key`).
    pub ring: Option<Arc<str>>,
}

/// The keyboard cursor's focus ring (Vim mode), a stroke so the selection shows through.
pub fn draw_ring(ui: &mut Ui, r: Rect, radius: f32) {
    let c = ui.theme.accent;
    ui.fill_bordered(r, radius, Color::TRANSPARENT, c, 2.0);
}

impl ViewCtx<'_> {
    pub fn is_enabled(&self, e: &fsx::Entry) -> bool {
        self.enabled.is_none_or(|f| f(e))
    }
}

/// Where dragged items would land.
#[derive(Clone, Debug, PartialEq)]
pub enum DropDest {
    AirDrop(Option<String>),
    Terminal,
    Folder(std::path::PathBuf),
    Trash,
    /// The sidebar's Favorites section: dropped folders are added to it.
    Favorites,
}

/// A place items can be dropped on this frame: its rect, destination and whether it is a
/// sidebar row.
pub type DropZone = (Rect, DropDest, bool);

thread_local! {
    static DROP_ZONES: std::cell::RefCell<Vec<DropZone>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Register a drop target drawn this frame (folders in views, sidebar places).
pub fn record_drop_zone(r: Rect, dest: DropDest, sidebar: bool) {
    DROP_ZONES.with(|z| z.borrow_mut().push((r, dest, sidebar)));
}

/// The drop targets registered since the last call.
pub fn take_drop_zones() -> Vec<DropZone> {
    DROP_ZONES.with(|z| std::mem::take(&mut *z.borrow_mut()))
}

/// Standard Finder click semantics on an item.
pub fn item_click(ctx: &mut ViewCtx, name: &Arc<str>, r: &Response, actions: &mut Vec<ViewAction>) {
    if ctx.enabled.is_none()
        && let Some(i) = ctx.folder.find(name)
        && ctx.folder.entries[i].is_dir()
    {
        record_drop_zone(r.rect, DropDest::Folder(ctx.folder.entries[i].path.to_path_buf()), false);
    }
    if ctx.enabled.is_some() && ctx.folder.find(name).is_some_and(|i| !ctx.is_enabled(&ctx.folder.entries[i])) {
        // Disabled in an Open panel: a press only clears the selection.
        if r.pressed && !ctx.cmd && !ctx.shift {
            ctx.sel.clear();
        }
        return;
    }
    if r.pressed {
        if ctx.cmd {
            ctx.sel.toggle(name.clone());
        } else if ctx.shift {
            ctx.sel.extend_to(ctx.folder, name.clone(), true);
        } else if !ctx.sel.contains(name) {
            ctx.sel.set_single(name.clone());
        } else {
            ctx.sel.cursor = Some(name.clone());
        }
        if r.click_count >= 2 && !ctx.cmd && !ctx.shift {
            let mut names: Vec<Arc<str>> = ctx.sel.items.iter().cloned().collect();
            if names.is_empty() {
                names.push(name.clone());
            }
            actions.push(ViewAction::Open(names));
        }
    }
    if r.clicked && !ctx.cmd && !ctx.shift && ctx.sel.len() > 1 && r.click_count == 1 {
        ctx.sel.set_single(name.clone());
    }
    if r.drag_started {
        let names: Vec<Arc<str>> = ctx.sel.items.iter().cloned().collect();
        actions.push(ViewAction::Drag(names));
    }
    if r.secondary {
        if !ctx.sel.contains(name) {
            ctx.sel.set_single(name.clone());
        }
        actions.push(ViewAction::Context(Some(name.clone()), r.press_pos));
    }
}

/// Marquee (rubber band) selection rectangle style.
/// Height of a group heading (Group By) above its items.
pub const GROUP_HEADER: f32 = 34.0;

/// Draw a group heading: bold title over a hairline.
pub fn draw_group_header(ui: &mut Ui, title: &str, x: f32, y: f32, w: f32) {
    let t = ui.theme.clone();
    let l = ui.layout(title, gfx::FontSpec::bold(13.0), gfx::TextOpts::single_line(w - 16.0, gfx::Truncate::End));
    ui.text(&l, gfx::pt(x + 8.0, y + GROUP_HEADER - 10.0 - l.height), t.label);
    ui.fill(gfx::rect(x + 8.0, y + GROUP_HEADER - 4.5, w - 16.0, 1.0), 0.0, t.separator);
}

/// Vertical layout of list rows with group headings: rows of `row` height, each group
/// preceded by a heading. Without groups it is a plain sequence of rows.
pub struct RowLayout<'a> {
    pub groups: &'a [crate::model::Group],
    pub row: f32,
}

impl RowLayout<'_> {
    /// Number of groups whose heading comes before display position `pos`.
    fn headers_before(&self, pos: usize) -> usize {
        self.groups.partition_point(|g| g.start <= pos)
    }

    /// Top of the row of `pos` (relative to the first row's top).
    pub fn y_of(&self, pos: usize) -> f32 {
        pos as f32 * self.row + self.headers_before(pos) as f32 * GROUP_HEADER
    }

    /// Total height of `n` rows.
    pub fn height(&self, n: usize) -> f32 {
        n as f32 * self.row + self.groups.len() as f32 * GROUP_HEADER
    }

    /// The display position at offset `y` (clamped to 0..=n), rounding down.
    pub fn pos_at(&self, y: f32, n: usize) -> usize {
        if self.groups.is_empty() {
            return ((y / self.row).floor().max(0.0) as usize).min(n);
        }
        let mut acc = 0.0;
        for g in self.groups {
            acc += GROUP_HEADER;
            let end = acc + g.len as f32 * self.row;
            if y < end {
                return g.start + (((y - acc) / self.row).floor().max(0.0) as usize).min(g.len);
            }
            acc = end;
        }
        n
    }
}

/// Width taken by the tag dots of `mask` (0 when untagged).
pub fn tag_dots_width(mask: u8) -> f32 {
    let n = mask.count_ones() as f32;
    if n == 0.0 { 0.0 } else { 4.0 + 8.0 + (n - 1.0) * 5.0 }
}

/// Finder's overlapping tag dots after an item's name: 8 pt circles, 5 pt apart, each ringed
/// in `ring` (the background) so the overlap reads. Starts 4 pt right of `x`.
pub fn draw_tag_dots(ui: &mut Ui, mask: u8, x: f32, cy: f32, ring: gfx::Color) {
    if mask == 0 {
        return;
    }
    let colors = ui.theme.tag_colors();
    let mut cx = x + 4.0;
    for (i, c) in colors.iter().enumerate().take(8) {
        if mask & (1 << i) == 0 {
            continue;
        }
        ui.fill(gfx::rect(cx - 1.0, cy - 5.0, 10.0, 10.0), 5.0, ring);
        ui.fill(gfx::rect(cx, cy - 4.0, 8.0, 8.0), 4.0, *c);
        cx += 5.0;
    }
}

pub fn draw_marquee(ui: &mut Ui, r: Rect) {
    let dark = ui.is_dark();
    let fill = if dark { Color::rgba(1.0, 1.0, 1.0, 0.12) } else { Color::rgba(0.0, 0.0, 0.0, 0.10) };
    let border = if dark { Color::rgba(1.0, 1.0, 1.0, 0.45) } else { Color::rgba(0.0, 0.0, 0.0, 0.35) };
    ui.fill_bordered(r, 0.0, fill, border, 1.0);
}

/// Normalised rectangle between two points.
pub fn rect_between(a: Point, b: Point) -> Rect {
    Rect::from_ltrb(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
}

fn git_dot(ui: &mut Ui, status: vcs::GitStatus, center: Point, ring: Color) {
    use vcs::GitStatus::*;
    let sys = ui.theme.sys;
    let color = match status {
        Modified | Deleted => sys.orange,
        Added | Untracked => sys.green,
        Renamed => sys.blue,
        Conflicted => sys.red,
        Ignored | Clean => return,
    };
    ui.fill(gfx::rect(center.x - 4.5, center.y - 4.5, 9.0, 9.0), 4.5, ring);
    ui.fill(gfx::rect(center.x - 3.5, center.y - 3.5, 7.0, 7.0), 3.5, color);
}
