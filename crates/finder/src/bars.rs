//! Tab bar (below the toolbar), path bar and status bar (bottom of the window).

use std::path::{Path, PathBuf};

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use ui::anim::Spring;
use ui::{Id, Sense, Ui};

use crate::chrome::{glass_capsule, symbol};

pub const TAB_BAR_H: f32 = 30.0;
/// Gap between the toolbar row and the tab bar.
pub const TAB_BAR_GAP: f32 = 4.0;
pub const PATH_BAR_H: f32 = 26.0;
pub const STATUS_BAR_H: f32 = 26.0;

pub enum TabBarAction {
    Select(usize),
    Close(usize),
    New,
}

/// Tabs as one glass capsule split into equal segments; the active tab is highlighted, hovered
/// tabs show a close button on their left like Finder.
pub fn tab_bar(ui: &mut Ui, area: Rect, titles: &[String], active: usize) -> Option<TabBarAction> {
    let t = ui.theme;
    let mut action = None;
    let add_w = 30.0;
    let bar = rect(area.x + 8.0, area.y, area.w - 16.0 - add_w - 8.0, TAB_BAR_H);
    glass_capsule(ui, bar, 0.0);
    let n = titles.len().max(1);
    let tw = bar.w / n as f32;
    let dark = ui.is_dark();
    let font = FontSpec::regular(12.0);
    for (i, title) in titles.iter().enumerate() {
        let r = rect(bar.x + i as f32 * tw, bar.y, tw, bar.h);
        let id = Id::new(("tab", i));
        let resp = ui.interact(id, r, Sense::CLICK);
        let hov = ui.anim_bool(id.with("hov"), resp.hovered, Spring::QUICK);
        if i == active {
            let sr = r.inset_xy(3.0, 3.0);
            let fill = if dark { Color::rgba(1.0, 1.0, 1.0, 0.16) } else { Color::rgba(1.0, 1.0, 1.0, 0.85) };
            ui.fill(sr, sr.h * 0.5, fill);
        } else if hov > 0.0 {
            let sr = r.inset_xy(3.0, 3.0);
            let fill = if dark { Color::rgba(1.0, 1.0, 1.0, 0.07 * hov) } else { Color::rgba(0.0, 0.0, 0.0, 0.05 * hov) };
            ui.fill(sr, sr.h * 0.5, fill);
        }
        if i > 0 && i != active && i != active + 1 {
            ui.fill(rect(r.x - 0.25, r.y + 8.0, 0.5, r.h - 16.0), 0.0, t.separator);
        }
        let col = if i == active { t.label } else { t.secondary };
        let l = ui.layout(title, if i == active { FontSpec::medium(12.0) } else { font }, TextOpts::single_line(tw - 48.0, Truncate::Middle));
        ui.text(&l, pt(r.center().x - l.width * 0.5, r.center().y - l.height * 0.5), col);
        if resp.hovered && titles.len() > 1 {
            let cr = rect(r.x + 8.0, r.center().y - 8.0, 16.0, 16.0);
            let c = ui.interact(id.with("close"), cr, Sense::CLICK);
            if c.hovered {
                ui.fill(cr, 4.0, if dark { Color::rgba(1.0, 1.0, 1.0, 0.12) } else { Color::rgba(0.0, 0.0, 0.0, 0.08) });
            }
            symbol(ui, "xmark", cr.center(), 9.0, t.secondary);
            if c.clicked {
                action = Some(TabBarAction::Close(i));
            }
        }
        if resp.middle {
            action = Some(TabBarAction::Close(i));
        } else if resp.pressed && action.is_none() {
            action = Some(TabBarAction::Select(i));
        }
    }
    let add = rect(bar.right() + 8.0, bar.y, add_w, TAB_BAR_H);
    let ar = ui.interact(Id::new("tab-add"), add, Sense::CLICK);
    glass_capsule(ui, add, if ar.held { 1.0 } else { 0.0 });
    symbol(ui, "plus", add.center(), 12.0, t.label);
    if ar.clicked {
        action = Some(TabBarAction::New);
    }
    action
}

/// Components of `path` from the root, with display names (home shows the user name, root the
/// volume name).
pub fn path_components(path: &Path) -> Vec<(String, PathBuf)> {
    let mut v = Vec::new();
    let mut cur = Some(path);
    while let Some(p) = cur {
        v.push((crate::model::display_name(p), p.to_path_buf()));
        cur = p.parent();
    }
    v.reverse();
    v
}

/// Path bar: icon + name crumbs separated by chevrons; the last component is bold. Double click
/// a component to open it (single click selects it, as in Finder). Long paths collapse middle
/// components to their icons.
pub fn path_bar(ui: &mut Ui, r: Rect, path: &Path, archive: Option<&Path>) -> Option<PathBuf> {
    let t = ui.theme;
    let mut action = None;
    ui.fill(rect(r.x, r.y, r.w, 0.5), 0.0, t.separator);
    let comps = path_components(path);
    let font = FontSpec::regular(11.0);
    let bold = FontSpec::medium(11.0);
    let chev_w = 14.0;
    let icon_w = 18.0;
    // Width each crumb needs; if they don't fit, earlier ones shrink to icon-only.
    let widths: Vec<f32> = comps.iter().enumerate().map(|(i, (n, _))| icon_w + ui.measure(n, if i + 1 == comps.len() { bold } else { font }) + 4.0).collect();
    let avail = r.w - 20.0;
    let mut show_name = vec![true; comps.len()];
    let mut total: f32 = widths.iter().sum::<f32>() + chev_w * comps.len().saturating_sub(1) as f32;
    for i in 0..comps.len().saturating_sub(1) {
        if total <= avail {
            break;
        }
        show_name[i] = false;
        total -= widths[i] - icon_w;
    }
    let mut x = r.x + 10.0;
    let cy = r.center().y;
    for (i, (name, p)) in comps.iter().enumerate() {
        let last = i + 1 == comps.len();
        let w = if show_name[i] { widths[i] } else { icon_w };
        let w = w.min(r.right() - 10.0 - x).max(icon_w);
        let cr = rect(x - 2.0, r.y + 3.0, w + 4.0, r.h - 6.0);
        let resp = ui.interact(Id::new(("crumb", i)), cr, Sense::CLICK);
        if resp.hovered {
            let c = if t.is_dark() { Color::rgba(1.0, 1.0, 1.0, 0.08) } else { Color::rgba(0.0, 0.0, 0.0, 0.06) };
            ui.fill(cr, 5.0, c);
        }
        let icon = rect(x, cy - 7.0, 14.0, 14.0);
        if archive == Some(p.as_path()) {
            ui.svg(crate::icons::by_name("doc-archive", t.is_dark()), icon, 1.0);
        } else {
            crate::icons::draw_folder_icon(ui, p, icon);
        }
        if show_name[i] {
            let l = ui.layout(name, if last { bold } else { font }, TextOpts::single_line((w - icon_w).max(8.0), Truncate::Middle));
            ui.text(&l, pt(x + icon_w, cy - l.height * 0.5), if last { t.label } else { t.secondary });
        }
        if resp.pressed && resp.click_count >= 2 && !last {
            action = Some(p.clone());
        }
        x += w;
        if !last {
            symbol(ui, "chevron.right", pt(x + chev_w * 0.5, cy), 8.0, t.tertiary);
            x += chev_w;
        }
    }
    action
}

/// Status bar text: "12 items, 120.5 GB available" / "1 of 12 selected, …".
pub fn status_text(total: usize, selected: usize, free: Option<u64>) -> String {
    let items = if selected > 0 {
        format!("{selected} of {total} selected")
    } else if total == 1 {
        "1 item".to_string()
    } else {
        format!("{total} items")
    };
    match free {
        Some(b) => format!("{items}, {} available", crate::model::format_size(b)),
        None => items,
    }
}

/// Status bar; in icon view it carries the icon size slider on the right. Returns a new icon
/// size when the slider moved, and whether the "N GB available" text was clicked (`usage`: it
/// is clickable, File ▸ Show Disk Usage).
pub fn status_bar(ui: &mut Ui, r: Rect, text: &str, icon_size: Option<f32>, git: Option<&str>, usage: bool) -> (Option<f32>, bool) {
    let t = ui.theme;
    ui.fill(rect(r.x, r.y, r.w, 0.5), 0.0, t.separator);
    let font = FontSpec::regular(11.0);
    let left = r.x + 12.0;
    let slider = icon_size.is_some() && r.w >= 330.0;
    let mut right = r.right() - if slider { 144.0 } else { 14.0 };
    if let Some(summary) = git {
        let branch = ui.layout(summary, font, TextOpts::single_line(((right - left) * 0.48 - 16.0).max(1.0), Truncate::Middle));
        let x = right - branch.width;
        symbol(ui, "branch", pt(x - 10.0, r.center().y), 13.0, t.secondary);
        ui.text(&branch, pt(x, r.center().y - branch.height * 0.5), t.secondary);
        right = x - 28.0;
    }
    let l = ui.layout(text, font, TextOpts::single_line((right - left).max(1.0), Truncate::End));
    let x = (r.center().x - l.width * 0.5).min(right - l.width).max(left);
    let mut clicked = false;
    let mut color = t.secondary;
    // "…, 120.5 GB available": that part is a link to Disk Usage.
    if usage
        && text.ends_with(" available")
        && let Some(i) = text.rfind(", ")
    {
        let full = ui.measure(text, font);
        if full <= l.width + 0.5 {
            let before = ui.measure(&text[..i + 2], font);
            let hit = rect(x + before - 3.0, r.y + 3.0, full - before + 6.0, r.h - 6.0);
            let resp = ui.interact(Id::new("status-free"), hit, Sense::CLICK);
            if resp.hovered {
                ui.set_cursor(platform::CursorIcon::Pointer);
                color = t.label;
            }
            clicked = resp.clicked;
        }
    }
    if color != t.secondary && let Some(i) = text.rfind(", ") {
        // Hovered link: the free-space part darkens.
        let head = ui.layout(&text[..i + 2], font, TextOpts::unbounded());
        let tail = ui.layout(&text[i + 2..], font, TextOpts::unbounded());
        ui.text(&head, pt(x, r.center().y - head.height * 0.5), t.secondary);
        ui.text(&tail, pt(x + head.width, r.center().y - tail.height * 0.5), color);
    } else {
        ui.text(&l, pt(x, r.center().y - l.height * 0.5), t.secondary);
    }
    if !slider { return (None, clicked); }
    let Some(size) = icon_size else { return (None, clicked) };
    let sw = 96.0;
    let track = rect(r.right() - 16.0 - sw, r.center().y - 1.5, sw, 3.0);
    ui.fill(track, 1.5, t.quaternary);
    symbol(ui, "photo", pt(track.x - 12.0, r.center().y), 8.0, t.secondary);
    symbol(ui, "photo", pt(track.right() + 11.0, r.center().y), 12.0, t.secondary);
    let frac = ((size - 16.0) / (512.0 - 16.0)).clamp(0.0, 1.0).sqrt();
    let kx = track.x + frac * track.w;
    let knob = rect(kx - 7.0, r.center().y - 7.0, 14.0, 14.0);
    let resp = ui.interact(Id::new("icon-size-slider"), track.inset_xy(-8.0, -8.0), Sense::DRAG);
    let pointer_x = ui.pointer().x;
    ui.shadow(knob, 7.0, pt(0.0, 1.0), 2.0, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.3));
    let kc = if t.is_dark() { Color::hex(0xCFCFCF) } else { Color::WHITE };
    ui.fill(knob, 7.0, kc);
    if resp.held {
        let nt = ((pointer_x - track.x) / track.w).clamp(0.0, 1.0);
        // Square curve: fine control at small sizes. Snap to multiples of 4 pt.
        let v = 16.0 + nt * nt * (512.0 - 16.0);
        return (Some((v / 4.0).round() * 4.0), clicked);
    }
    (None, clicked)
}
