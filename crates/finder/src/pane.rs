//! Panes and split view (DESIGN-POWER-FEATURES §2 "Split view", §6 "Filter as you type").
//!
//! A browser window holds window tabs; each window tab holds one or two [`Pane`]s:
//!
//! ```text
//! BrowserWindow
//!   pane:   Pane           the focused pane of the active window tab (all commands act on it)
//!   split:  Option<Split>  the active tab's second pane (`split.other`, unfocused) + divider
//!   others: Vec<WinTab>    the inactive window tabs, each { pane (its focused one), split }
//! ```
//!
//! Focus moves by swapping `pane` and `split.other` (and flipping `other_left`), so code that
//! works on "the current folder" only ever looks at `BrowserWindow::pane`. Work for the
//! unfocused pane (drawing it, loading a folder into it, routing a worker result to it) swaps
//! it into `pane` for the duration (`BrowserWindow::with_other`). Every pane has a stable
//! [`Pane::uid`] that salts the ui ids of everything drawn in it (`Ui::set_id_salt`), so two
//! panes showing the same folder never share hover, press, scroll or animation state, and the
//! state survives focus swaps.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ahash::AHashSet;
use gfx::{FontSpec, Rect, TextOpts, pt, rect};
use ui::{EditStyle, Id, Sense, TextEdit, Ui};

use crate::model::{Folder, History, Selection, SortKey, ViewMode};
use crate::sidebar::Place;
use crate::views::Rename;
use crate::views::column::ColumnView;
use crate::views::gallery::GalleryView;
use crate::views::icon::IconView;
use crate::views::list::ListView;

/// Minimum width of either pane while split (spec: 240 px).
pub const MIN_PANE_W: f32 = 240.0;
/// Width of the divider's grab zone around its 1 px hairline.
pub const DIVIDER_GRAB: f32 = 6.0;
/// Height of the filter bar under the toolbar.
pub const FILTER_H: f32 = 38.0;
/// Releasing the divider within this fraction of the centre snaps it to 50 %.
pub const CENTER_SNAP: f32 = 0.04;

static NEXT_UID: AtomicU64 = AtomicU64::new(1);

/// One file browser: a folder with its own history, view, selection, scroll, search and filter.
pub struct Pane {
    pub archive: Option<crate::archives::Archive>,
    pub show_git: bool,
    /// View Options ▸ "Calculate all sizes" (list view).
    pub calc_sizes: bool,
    /// The folder size service of this pane (created when first needed).
    pub sizes: Option<crate::dirsizes::PaneSizes>,
    /// Stable identity (salts ui ids; keys the app's per-pane search handles).
    pub uid: u64,
    pub place: Place,
    pub folder: Folder,
    pub history: History,
    pub view: ViewMode,
    pub sort: SortKey,
    pub ascending: bool,
    pub sel: Selection,
    pub icon: IconView,
    pub list: ListView,
    pub columns: ColumnView,
    pub gallery: GalleryView,
    /// Type-to-select buffer and the time of the last keystroke.
    pub type_buf: String,
    pub type_time: f64,
    /// Inline rename in progress.
    pub rename: Option<Rename>,
    /// A click on the name of the selected item starts a rename unless a second click follows.
    pub pending_rename: Option<(Arc<str>, f64)>,
    /// Bytes available on the folder's volume (computed off the UI thread).
    pub free_space: Option<u64>,
    /// Group By (None: not grouped).
    pub group: Option<SortKey>,
    /// Search in this pane (toolbar field, scope bar, results replace the folder).
    pub search: Option<crate::search_ui::SearchState>,
    /// Dropping this pane or changing its location cancels just this query.
    pub query: Option<search::QueryHandle>,
    /// View ▸ Filter Items.
    pub filter: Option<FilterBar>,
    /// Items to select when they show up in the listing (results of file operations).
    pub select_when_listed: Vec<PathBuf>,
    pub rename_when_listed: bool,
    /// Scroll this item into view on the next frame.
    pub reveal_pending: Option<Arc<str>>,
    /// Where the pane's content was drawn last frame (window coordinates; under the bars).
    pub rect: Rect,
    /// Top of the pane's content below the toolbar, scope bar, trash header and filter bar.
    pub top_inset: f32,
    /// Selection and scroll position restored from the last session, applied once the folder
    /// has finished listing (see `session.rs`).
    pub restore: Option<crate::session::PaneRestore>,
}

impl Pane {
    pub fn new(place: Place) -> Pane {
        Pane {
            archive: None,
            show_git: true,
            calc_sizes: false,
            sizes: None,
            uid: NEXT_UID.fetch_add(1, Ordering::Relaxed),
            place,
            folder: Folder::new(PathBuf::new(), 0),
            history: History::default(),
            view: ViewMode::Icons,
            sort: SortKey::Name,
            ascending: true,
            sel: Selection::default(),
            icon: IconView::new(),
            list: ListView::new(),
            columns: ColumnView::new(),
            gallery: GalleryView::new(),
            type_buf: String::new(),
            type_time: 0.0,
            rename: None,
            pending_rename: None,
            free_space: None,
            group: None,
            search: None,
            query: None,
            filter: None,
            select_when_listed: Vec::new(),
            rename_when_listed: false,
            reveal_pending: None,
            rect: Rect::default(),
            top_inset: 0.0,
            restore: None,
        }
    }

    pub fn showing_airdrop(&self) -> bool {
        self.place == Place::AirDrop && !self.search.as_ref().is_some_and(|s| s.sent_any())
    }

    pub fn title(&self) -> String {
        crate::browser::place_title(&self.place, &self.folder.path)
    }

    pub fn start_rename(&mut self, name: Arc<str>) {
        if self.archive.is_some() { return; }
        let Some(i) = self.folder.find(&name) else { return };
        let is_dir = self.folder.entries[i].is_dir();
        self.sel.set_single(name.clone());
        self.rename = Some(Rename::new(name, is_dir));
    }

    /// Select the items waiting in `select_when_listed` once all of them are listed.
    pub fn apply_pending_selection(&mut self) {
        if self.select_when_listed.is_empty() {
            return;
        }
        let folder = self.folder.path.clone();
        let mine = |p: &&PathBuf| p.parent() == Some(folder.as_path());
        let names: Vec<Arc<str>> = self.select_when_listed.iter().filter(mine).filter_map(|p| p.file_name()).filter_map(|n| self.folder.find(&n.to_string_lossy()).map(|i| self.folder.entries[i].name.clone())).collect();
        let wanted = self.select_when_listed.iter().filter(mine).count();
        if wanted == 0 {
            self.select_when_listed.clear();
            return;
        }
        if names.len() < wanted {
            return; // wait for the directory events
        }
        self.sel.clear();
        for n in &names {
            self.sel.items.insert(n.clone());
        }
        self.sel.anchor = names.first().cloned();
        if let Some(n) = names.first() {
            self.reveal_pending = Some(n.clone());
        }
        if self.rename_when_listed && names.len() == 1 {
            self.start_rename(names[0].clone());
        }
        self.select_when_listed.clear();
        self.rename_when_listed = false;
    }

    /// Scroll an item into view (in the rect the pane was last drawn in).
    pub fn reveal(&mut self, name: &str) {
        let Some(pos) = self.folder.position(name) else { return };
        let area = self.rect;
        match self.view {
            ViewMode::List => self.list.reveal(area, pos, &self.folder.groups, true),
            ViewMode::Columns => self.columns.reveal(0, pos, self.top_inset),
            _ => self.icon.reveal(area, pos, &self.folder.groups, self.top_inset, true),
        }
    }

    pub fn active_column(&self) -> usize {
        if self.view == ViewMode::Columns { self.columns.active.min(self.columns.cols.len()) } else { 0 }
    }

    pub fn active_items(&self) -> (&Folder, &Selection) {
        let col = self.active_column();
        if col == 0 { (&self.folder, &self.sel) } else {
            let c = &self.columns.cols[col - 1];
            (&c.folder, &c.sel)
        }
    }

    pub fn active_selection(&mut self) -> &mut Selection {
        let col = self.active_column();
        if col == 0 { &mut self.sel } else { &mut self.columns.cols[col - 1].sel }
    }

    pub fn toggle_filter(&mut self) {
        match self.filter.as_mut() {
            Some(f) if !f.closing && f.focused => {
                f.closing = true;
                f.focused = false;
            }
            Some(f) if !f.closing => {
                f.focused = true;
                f.edit.select_all();
            }
            _ => self.filter = Some(FilterBar::new(self.active_column(), self.active_items().1)),
        }
    }

    /// Refresh the filter before drawing. A column change must release the previous column's
    /// filter even if it is currently offscreen.
    pub fn refresh_filter(&mut self, hidden: bool, folders_first: bool) {
        let active = self.active_column();
        let Some(f) = self.filter.as_mut() else { return };
        if f.col != active {
            f.closing = true;
            f.focused = false;
        }
        let (folder, selection, sort, asc, first) = if f.col == 0 {
            (&mut self.folder, &mut self.sel, self.sort, self.ascending, folders_first && self.sort == SortKey::Name)
        } else if let Some(c) = self.columns.cols.get_mut(f.col - 1) {
            (&mut c.folder, &mut c.sel, SortKey::Name, true, false)
        } else { return };
        let prev = folder.revision;
        folder.set_filter(f.text());
        folder.refresh_order(sort, asc, hidden, first, false);
        if prev != folder.revision {
            f.restore_selection(folder, selection);
        }
    }

    /// Where a file operation can put items dropped or copied into this pane (None for search
    /// results, virtual places and the Trash).
    pub fn dest_folder(&self) -> Option<PathBuf> {
        if self.archive.is_some() { return None; }
        if self.search.as_ref().is_some_and(|s| s.sent_any()) || crate::browser::is_virtual_place(&self.place) || self.place == Place::Trash {
            return None;
        }
        Some(self.active_items().0.path.clone())
    }
}

/// A window tab that isn't the active one.
pub struct WinTab {
    pub pane: Pane,
    pub split: Option<Split>,
}

/// The second pane of a window tab and the divider between the two.
pub struct Split {
    /// The pane that doesn't have focus.
    pub other: Box<Pane>,
    /// The unfocused pane is the left one (focus moved to the right pane).
    pub other_left: bool,
    /// Resting divider position: the left pane's share of the content width.
    pub ratio: f32,
    /// Sliding out (removed when the animation finishes).
    pub closing: bool,
    /// The divider is being dragged.
    pub drag: Option<DividerDrag>,
}

impl Split {
    pub fn new(other: Pane) -> Split {
        Split { other: Box::new(other), other_left: false, ratio: 0.5, closing: false, drag: None }
    }
}

/// Divider drag in progress: pointer offset from the hairline and recent (time, x) samples for
/// the release velocity.
pub struct DividerDrag {
    pub grab: f32,
    pub samples: Vec<(f64, f32)>,
}

impl DividerDrag {
    pub fn push(&mut self, t: f64, x: f32) {
        self.samples.push((t, x));
        // Keep the last 100 ms (and at least two samples).
        while self.samples.len() > 2 && t - self.samples[0].0 > 0.1 {
            self.samples.remove(0);
        }
    }

    /// Pointer velocity in px/s over the recent samples.
    pub fn velocity(&self) -> f32 {
        match (self.samples.first(), self.samples.last()) {
            (Some(a), Some(b)) if b.0 - a.0 > 1e-3 => (b.1 - a.1) / (b.0 - a.0) as f32,
            _ => 0.0,
        }
    }
}

/// The filter field of a pane (View ▸ Filter Items).
pub struct FilterBar {
    pub edit: TextEdit,
    /// The field owns the keyboard.
    pub focused: bool,
    /// Sliding up (removed when the animation finishes).
    pub closing: bool,
    /// The column it filters in column view (0 = the pane's folder).
    pub col: usize,
    /// The selection to restore as the filter loosens, and the selection the filter last set
    /// (when they differ the user changed the selection, which becomes the new base).
    pub base_sel: AHashSet<Arc<str>>,
    pub applied_sel: AHashSet<Arc<str>>,
}

impl FilterBar {
    pub fn new(col: usize, sel: &Selection) -> FilterBar {
        FilterBar { edit: TextEdit::new(String::new()), focused: true, closing: false, col, base_sel: sel.items.clone(), applied_sel: sel.items.clone() }
    }

    pub fn text(&self) -> &str {
        if self.closing { "" } else { &self.edit.text }
    }
    /// Suppress hidden selections while the filter is active, restoring them as it loosens
    /// unless the user explicitly chose a different selection.
    fn restore_selection(&mut self, folder: &Folder, selection: &mut Selection) {
        if self.applied_sel != selection.items {
            self.base_sel.clone_from(&selection.items);
        }
        if !self.base_sel.is_empty() {
            selection.items.clear();
            let mut first = None;
            for &i in &folder.order {
                let name = &folder.entry(i).name;
                if self.base_sel.contains(name) {
                    selection.items.insert(name.clone());
                    first.get_or_insert_with(|| name.clone());
                }
            }
            if selection.cursor.as_ref().is_none_or(|n| !selection.contains(n)) { selection.cursor = first.clone(); }
            if selection.anchor.as_ref().is_none_or(|n| !selection.contains(n)) { selection.anchor = first; }
        }
        self.applied_sel.clone_from(&selection.items);
    }

    pub fn draw(&mut self, ui: &mut Ui, r: Rect) {
        let t = ui.theme.clone();
        ui.block(r);
        let field = rect(r.x + 10.0, r.y + 5.0, r.w - 20.0, 26.0);
        let cy = field.center().y;
        let line = if self.focused { t.accent.with_alpha(0.62) } else { t.separator };
        ui.fill_bordered(field, 13.0, t.control_fill, line, if self.focused { 2.0 } else { 0.5 });
        crate::chrome::symbol(ui, "line.3.horizontal.decrease", pt(field.x + 15.0, cy), 13.0, t.secondary);
        let tr = rect(field.x + 29.0, cy - 10.0, (field.w - 56.0).max(1.0), 20.0);
        if self.edit.text.is_empty() {
            let l = ui.layout("Filter Items", FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(tr.x, cy - l.height * 0.5), t.secondary);
        }
        let style = EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
        if self.edit.draw(ui, Id::new("filter-field"), tr, &style, self.focused).clicked {
            self.focused = true;
        }
        let close = ui.interact(Id::new("filter-close"), rect(field.right() - 25.0, cy - 11.0, 22.0, 22.0), Sense::CLICK);
        crate::chrome::symbol(ui, "xmark.circle.fill", close.rect.center(), 14.0, if close.hovered { t.label } else { t.secondary });
        if close.clicked {
            self.closing = true;
            self.focused = false;
            ui.redraw_in(0.0);
        }
    }

}

/// Where the panes go in a content area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitLayout {
    /// The focused pane.
    pub focused: Rect,
    /// The unfocused pane at its full width (part of it may lie outside the area while it
    /// slides in or out; draw it clipped to the area).
    pub other: Rect,
    /// x of the divider hairline.
    pub divider: f32,
}

/// Lay out a split `area` with the divider at `ratio` (left pane's share) and the unfocused
/// pane `presence` of the way in (0 = hidden at its edge, 1 = fully in). The unfocused pane
/// slides from the trailing edge when it's the right one, from the leading edge when it's the
/// left one; the focused pane takes whatever is left.
pub fn split_layout(area: Rect, ratio: f32, presence: f32, other_left: bool) -> SplitLayout {
    let w = area.w;
    let wl = (w * ratio).round();
    let wr = w - wl;
    let p = presence.clamp(0.0, 1.0);
    if other_left {
        let shown = wl * p;
        let other = rect(area.x - wl + shown, area.y, wl, area.h);
        let focused = rect(area.x + shown, area.y, w - shown, area.h);
        SplitLayout { focused, other, divider: area.x + shown }
    } else {
        let shown = wr * p;
        let focused = rect(area.x, area.y, w - shown, area.h);
        let other = rect(area.right() - shown, area.y, wr, area.h);
        SplitLayout { focused, other, divider: area.right() - shown }
    }
}

/// Smallest and largest divider ratio that keep both panes at least [`MIN_PANE_W`] wide (both
/// 0.5 when the area is too narrow for two minimum panes).
pub fn ratio_bounds(w: f32) -> (f32, f32) {
    let m = (MIN_PANE_W / w.max(1.0)).min(0.5);
    (m, 1.0 - m)
}

/// The ratio shown while dragging the divider to `x` (px from the area's left): 1:1 inside
/// the bounds, rubber-banded past them.
pub fn drag_ratio(x: f32, w: f32) -> f32 {
    let (lo, hi) = ratio_bounds(w);
    let (lo_x, hi_x) = (lo * w, hi * w);
    let shown = if x < lo_x {
        lo_x + ui::scroll::rubber_band(x - lo_x, MIN_PANE_W)
    } else if x > hi_x {
        hi_x + ui::scroll::rubber_band(x - hi_x, MIN_PANE_W)
    } else {
        x
    };
    shown / w.max(1.0)
}

/// Where the divider settles after a release at `x` (px from the area's left) moving at
/// `velocity` px/s: the momentum-projected landing point, snapped to the centre when that is
/// within 4 % of it, clamped so both panes keep their minimum width.
pub fn release_ratio(x: f32, velocity: f32, w: f32) -> f32 {
    let w = w.max(1.0);
    let projected = (x + crate::motion::project(velocity)) / w;
    let (lo, hi) = ratio_bounds(w);
    if (projected - 0.5).abs() <= CENTER_SNAP { 0.5 } else { projected.clamp(lo, hi) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_slides_from_the_trailing_edge() {
        let area = rect(200.0, 0.0, 800.0, 600.0);
        let open = split_layout(area, 0.5, 1.0, false);
        assert_eq!(open.focused, rect(200.0, 0.0, 400.0, 600.0));
        assert_eq!(open.other, rect(600.0, 0.0, 400.0, 600.0));
        assert_eq!(open.divider, 600.0);
        let hidden = split_layout(area, 0.5, 0.0, false);
        assert_eq!(hidden.focused, area);
        assert_eq!(hidden.other.x, area.right());
        let half = split_layout(area, 0.5, 0.5, false);
        assert_eq!(half.focused.w, 600.0);
        assert_eq!(half.other.x, 800.0);
    }

    #[test]
    fn layout_with_focus_on_the_right() {
        let area = rect(0.0, 0.0, 1000.0, 600.0);
        let l = split_layout(area, 0.3, 1.0, true);
        assert_eq!(l.other, rect(0.0, 0.0, 300.0, 600.0));
        assert_eq!(l.focused, rect(300.0, 0.0, 700.0, 600.0));
        let gone = split_layout(area, 0.3, 0.0, true);
        assert_eq!(gone.focused, area);
        assert_eq!(gone.other.right(), 0.0);
    }

    #[test]
    fn divider_release() {
        // Within 4 % of the centre (after projection) snaps to it.
        assert_eq!(release_ratio(520.0, 0.0, 1000.0), 0.5);
        assert_eq!(release_ratio(400.0, 200.0, 1000.0), 0.5); // 400 + ~100 projected
        // Elsewhere it lands at the projected point, inside the bounds.
        assert!((release_ratio(300.0, 0.0, 1000.0) - 0.3).abs() < 1e-6);
        assert_eq!(release_ratio(700.0, 5000.0, 1000.0), 0.76);
        assert_eq!(release_ratio(100.0, -100.0, 1000.0), 0.24);
        // Too narrow for two minimum panes: centre.
        assert_eq!(ratio_bounds(400.0), (0.5, 0.5));
    }

    #[test]
    fn drag_rubber_bands_past_the_minimum() {
        let w = 1000.0;
        assert!((drag_ratio(500.0, w) - 0.5).abs() < 1e-6);
        let past = drag_ratio(100.0, w);
        assert!(past < 0.24 && past > 0.10, "{past}");
        assert!(drag_ratio(0.0, w) > drag_ratio(-500.0, w));
    }
}
