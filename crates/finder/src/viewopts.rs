//! View ▸ Show View Options (⌘J): a small utility window with the view options of the front
//! browser window's folder. Only options this app implements are shown.

use gfx::{FontSpec, Rect, TextOpts, Truncate, pt, rect};
use ui::{Id, Ui};
use ui::menu::MenuItem;

use crate::browser::BrowserWindow;
use crate::commands::Cmd;
use crate::model::{SortKey, ViewMode};
use crate::views::list::Column;
use crate::widgets;

pub const WIDTH: u32 = 265;
pub const HEIGHT: u32 = 488;

/// What the window asks the app to do after a frame.
#[derive(Default)]
pub struct ViewOptsOut {
    /// Open a pop-up menu (commands go to the target window).
    pub menu: Option<(Vec<MenuItem<Cmd>>, Rect)>,
    /// "Use as Defaults": save the target's view options as the defaults for new folders.
    pub use_as_defaults: bool,
    /// The target window changed and needs a redraw.
    pub changed: bool,
}

const SORT_KEYS: [SortKey; 8] = [SortKey::Name, SortKey::Kind, SortKey::DateLastOpened, SortKey::DateAdded, SortKey::DateModified, SortKey::DateCreated, SortKey::Size, SortKey::Tags];

/// Optional list columns in Finder's order, with their default widths.
const LIST_COLUMNS: [(SortKey, f32, bool); 7] = [
    (SortKey::DateModified, 200.0, false),
    (SortKey::DateCreated, 200.0, false),
    (SortKey::DateLastOpened, 200.0, false),
    (SortKey::DateAdded, 200.0, false),
    (SortKey::Size, 84.0, true),
    (SortKey::Kind, 160.0, false),
    (SortKey::Tags, 90.0, false),
];

fn view_word(v: ViewMode) -> &'static str {
    match v {
        ViewMode::Icons => "icon",
        ViewMode::List => "list",
        ViewMode::Columns => "column",
        ViewMode::Gallery => "gallery",
    }
}

/// A label right-aligned to `x` followed by a pop-up button.
fn labeled_popup(ui: &mut Ui, id: Id, label: &str, x: f32, y: f32, w: f32, value: &str) -> Option<Rect> {
    let t = ui.theme.clone();
    let l = ui.layout(label, FontSpec::regular(13.0), TextOpts::unbounded());
    ui.text(&l, pt(x - 8.0 - l.width, y + 12.0 - l.height * 0.5), t.label);
    widgets::popup(ui, id, rect(x, y, w, 24.0), value, None)
}

fn separator(ui: &mut Ui, y: f32) {
    let t = ui.theme.clone();
    let w = ui.size.w;
    ui.fill(rect(20.0, y, w - 40.0, 1.0), 0.0, t.separator);
}

pub fn ui(ui: &mut Ui, focused: bool, target: Option<&mut BrowserWindow>) -> ViewOptsOut {
    let mut out = ViewOptsOut::default();
    let title = target.as_ref().map(|w| w.pane.title()).unwrap_or_else(|| "View Options".into());
    widgets::utility_frame(ui, &title, focused, 52.0);
    let Some(w) = target else {
        let t = ui.theme.clone();
        let ww = ui.size.w;
        let l = ui.layout("No Finder window is open.", FontSpec::regular(13.0), TextOpts::single_line(ww - 40.0, Truncate::End));
        ui.text(&l, pt(20.0, 70.0), t.secondary);
        return out;
    };
    let id = Id::new("viewopts");
    let view = w.pane.view;
    let x = 20.0;
    let mut y = 52.0;

    // Per-folder flags (real folders only).
    if let Some((always, browse)) = w.folder_flags() {
        let word = view_word(view);
        if widgets::checkbox(ui, id.with("always"), x, y, &format!("Always open in {word} view"), always, true) {
            w.set_folder_flags(!always, browse);
        }
        y += 24.0;
        if widgets::checkbox(ui, id.with("browse"), x, y, &format!("Browse in {word} view"), browse, true) {
            w.set_folder_flags(always, !browse);
        }
        y += 32.0;
        separator(ui, y - 8.0);
    }

    // Group By / Sort By.
    let px = 112.0;
    let pw = ui.size.w - px - 20.0;
    if view != ViewMode::Columns {
        let g = w.pane.group.map(|k| k.title()).unwrap_or("None");
        if let Some(r) = labeled_popup(ui, id.with("group"), "Group By:", px, y, pw, g) {
            let mut items = vec![MenuItem::action("None", Cmd::GroupBy(None)).checked(w.pane.group.is_none())];
            items.extend(SORT_KEYS.iter().map(|k| MenuItem::action(k.title(), Cmd::GroupBy(Some(*k))).checked(w.pane.group == Some(*k))));
            out.menu = Some((items, r));
        }
        y += 32.0;
    }
    if let Some(r) = labeled_popup(ui, id.with("sort"), "Sort By:", px, y, pw, w.pane.sort.title()) {
        let items = SORT_KEYS.iter().map(|k| MenuItem::action(k.title(), Cmd::SortBy(Some(*k))).checked(w.pane.sort == *k)).collect();
        out.menu = Some((items, r));
    }
    y += 40.0;
    separator(ui, y - 8.0);

    let t = ui.theme.clone();
    match view {
        ViewMode::Icons => {
            // Icon size slider with small and large icon marks.
            let s = w.pane.icon.icon_size.round();
            let l = ui.layout(&format!("Icon size: {s:.0} × {s:.0}"), FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(x, y), t.label);
            y += 24.0;
            crate::chrome::symbol(ui, "doc", pt(x + 5.0, y + 10.0), 9.0, t.secondary);
            let ww = ui.size.w;
            crate::chrome::symbol(ui, "doc", pt(ww - 28.0, y + 10.0), 17.0, t.secondary);
            if let Some(v) = widgets::slider(ui, id.with("size"), rect(x + 18.0, y, ww - x * 2.0 - 44.0, 20.0), w.pane.icon.icon_size, 16.0, 512.0) {
                w.pane.icon.icon_size = (v / 4.0).round() * 4.0;
                w.view_dirty = true;
                out.changed = true;
            }
            y += 36.0;
            separator(ui, y - 8.0);
            let ts = w.pane.icon.label_font.size.round() as u8;
            if let Some(r) = labeled_popup(ui, id.with("text"), "Text size:", px, y, 70.0, &ts.to_string()) {
                let items = (10u8..=16).map(|n| MenuItem::action(n.to_string(), Cmd::TextSize(n)).checked(n == ts)).collect();
                out.menu = Some((items, r));
            }
            y += 36.0;
            if widgets::checkbox(ui, id.with("preview"), x, y, "Show icon preview", w.pane.icon.show_preview, true) {
                w.pane.icon.show_preview = !w.pane.icon.show_preview;
                out.changed = true;
            }
            y += 30.0;
        }
        ViewMode::List => {
            let l = ui.layout("Show Columns:", FontSpec::bold(13.0), TextOpts::unbounded());
            ui.text(&l, pt(x, y), t.label);
            y += 24.0;
            for (k, width, right) in LIST_COLUMNS {
                let on = w.pane.list.columns.iter().any(|c| c.key == k);
                if widgets::checkbox(ui, id.with(("col", k.title())), x + 16.0, y, k.title(), on, true) {
                    toggle_column(&mut w.pane.list.columns, k, width, right);
                    out.changed = true;
                }
                y += 22.0;
            }
            y += 10.0;
            // Folder sizes fill in on a background worker (DESIGN-POWER-FEATURES §4).
            if widgets::checkbox(ui, id.with("sizes"), x, y, "Calculate all sizes", w.pane.calc_sizes, true) {
                w.pane.calc_sizes = !w.pane.calc_sizes;
                out.changed = true;
            }
            y += 28.0;
        }
        _ => {}
    }
    if w.git_available && w.pane.dest_folder().is_some()
        && widgets::checkbox(ui, id.with("git"), x, y, "Show Git status", w.pane.show_git, true) {
        w.pane.show_git = !w.pane.show_git;
        out.changed = true;
    }
    if out.changed {
        w.remember_view();
    }

    // "Use as Defaults" sits at the bottom.
    let bw = 120.0;
    let (ww, wh) = (ui.size.w, ui.size.h);
    let br = rect(ww * 0.5 - bw * 0.5, wh - 44.0, bw, 26.0);
    if widgets::button(ui, id.with("defaults"), br, "Use as Defaults", false, true) {
        out.use_as_defaults = true;
    }
    out
}

/// Show or hide a list column, keeping Finder's column order.
fn toggle_column(cols: &mut Vec<Column>, key: SortKey, width: f32, right_align: bool) {
    if let Some(i) = cols.iter().position(|c| c.key == key) {
        cols.remove(i);
        return;
    }
    let rank = |k: SortKey| LIST_COLUMNS.iter().position(|c| c.0 == k).map(|i| i + 1).unwrap_or(0);
    let at = cols.iter().position(|c| rank(c.key) > rank(key)).unwrap_or(cols.len());
    cols.insert(at, Column { key, width, right_align });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_keep_finder_order() {
        let mut cols = vec![Column { key: SortKey::Name, width: 0.0, right_align: false }, Column { key: SortKey::Size, width: 84.0, right_align: true }];
        toggle_column(&mut cols, SortKey::Tags, 90.0, false);
        toggle_column(&mut cols, SortKey::DateCreated, 200.0, false);
        let keys: Vec<_> = cols.iter().map(|c| c.key).collect();
        assert_eq!(keys, vec![SortKey::Name, SortKey::DateCreated, SortKey::Size, SortKey::Tags]);
        toggle_column(&mut cols, SortKey::Size, 84.0, true);
        assert_eq!(cols.len(), 3);
    }
}
