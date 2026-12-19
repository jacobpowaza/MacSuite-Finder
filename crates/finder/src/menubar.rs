//! A menu bar for desktops that have no global one: File Edit View Go Window Help, floating in its
//! own transparent surface just above the top-left corner of a Finder window, so Settings and the
//! other commands are reachable without knowing the keyboard shortcuts. Shells with their own app
//! menu (MacShell) show the same commands there, so the setting's "auto" leaves this off there.
//! When the window has no room above it (it touches the top of the screen) the compositor moves the
//! surface onto the window's top edge instead.

use gfx::{FontSpec, Rect, TextOpts, pt, rect};
use platform::{Gravity, Platform, PopupPlacement, WindowId};
use ui::menu::MenuItem;
use ui::{Gfx, Id, Sense, WindowRuntime};

use crate::commands::Cmd;
use crate::model::ViewMode;


/// True when a shell that draws its own application menu is running (Quickshell / MacShell).
pub fn global_menu_running() -> bool {
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    dir.flatten().any(|e| {
        let name = e.file_name();
        name.to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())) && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| matches!(c.trim(), "quickshell" | "qs"))
    })
}

fn a(title: &str, cmd: Cmd) -> MenuItem<Cmd> {
    MenuItem::action(title, cmd)
}

/// The menus, in order. `view` marks the current view style.
pub fn menus(view: ViewMode) -> Vec<(&'static str, Vec<MenuItem<Cmd>>)> {
    let sep = || MenuItem::Separator;
    let v = |t: &str, m: ViewMode| a(t, Cmd::SetView(m)).checked(view == m);
    vec![
        ("Finder", vec![a("Settings…", Cmd::ShowSettings), a("Check for Updates…", Cmd::CheckForUpdates), sep(), a("Empty Trash…", Cmd::EmptyTrash), sep(), a("Quit Finder", Cmd::Quit)]),
        ("File", vec![
            a("New Window", Cmd::NewWindow),
            a("New Tab", Cmd::NewTab),
            a("New Folder", Cmd::NewFolder),
            sep(),
            a("Get Info", Cmd::GetInfo),
            a("Rename", Cmd::Rename),
            a("Duplicate", Cmd::Duplicate),
            a("Make Alias", Cmd::MakeAlias),
            a("Quick Look", Cmd::QuickLook),
            a("Compress", Cmd::Compress),
            sep(),
            a("Move to Trash", Cmd::MoveToTrash),
            sep(),
            a("Close Tab", Cmd::CloseTab),
        ]),
        ("Edit", vec![
            a("Undo", Cmd::Undo),
            a("Redo", Cmd::Redo),
            sep(),
            a("Cut", Cmd::Cut),
            a("Copy", Cmd::Copy),
            a("Paste", Cmd::Paste),
            a("Select All", Cmd::SelectAll),
            sep(),
            a("Find", Cmd::Find),
        ]),
        ("View", vec![
            v("as Icons", ViewMode::Icons),
            v("as List", ViewMode::List),
            v("as Columns", ViewMode::Columns),
            v("as Gallery", ViewMode::Gallery),
            sep(),
            a("Show Hidden Files", Cmd::ToggleHidden),
            a("Show Tab Bar", Cmd::ToggleTabBar),
            a("Show Path Bar", Cmd::TogglePathBar),
            a("Show Status Bar", Cmd::ToggleStatusBar),
            sep(),
            a("Show View Options", Cmd::ShowViewOptions),
            a("Split View", Cmd::ToggleSplit),
            a("Terminal", Cmd::ToggleTerminal),
        ]),
        ("Go", vec![
            a("Back", Cmd::Back),
            a("Forward", Cmd::Forward),
            a("Enclosing Folder", Cmd::Enclosing),
            sep(),
            a("Home", Cmd::GoPlace("home")),
            a("Desktop", Cmd::GoPlace("desktop")),
            a("Documents", Cmd::GoPlace("documents")),
            a("Downloads", Cmd::GoPlace("downloads")),
            a("Applications", Cmd::GoPlace("applications")),
            sep(),
            a("Go to Folder…", Cmd::GoToFolder),
            a("Connect to Server…", Cmd::ConnectToServer),
        ]),
        ("Window", vec![a("Next Tab", Cmd::NextTab), a("Previous Tab", Cmd::PreviousTab), sep(), a("Merge All Windows", Cmd::MergeAllWindows)]),
        ("Help", vec![a("Search Commands…", Cmd::Palette)]),
    ]
}

/// Surface height (a 22 pt capsule with a little air above it).
pub const BAR_H: f32 = 26.0;
const PAD_X: f32 = 10.0;
const GAP: f32 = 4.0;
const FONT_SIZE: f32 = 13.0;

pub struct BarSurface {
    pub rt: WindowRuntime,
    pub owner: WindowId,
    pub w: f32,
    regions_set: bool,
}

/// Where each title sits: (title, x, width).
fn title_spans(g: &mut Gfx, view: ViewMode) -> (Vec<(&'static str, f32, f32)>, f32) {
    let mut x = 8.0;
    let mut v = Vec::new();
    for (i, (t, _)) in menus(view).into_iter().enumerate() {
        let font = if i == 0 { FontSpec::bold(FONT_SIZE) } else { FontSpec::regular(FONT_SIZE) };
        let w = g.res.text.measure(t, font) + PAD_X * 2.0;
        v.push((t, x, w));
        x += w + GAP;
    }
    (v, x - GAP + 8.0)
}

/// Open the bar surface above `owner`'s top-left corner.
pub fn create(p: &mut Platform, g: &mut Gfx, owner: WindowId, view: ViewMode) -> Option<BarSurface> {
    let (_, w) = title_spans(g, view);
    let pl = PopupPlacement { anchor: (0.0, 0.0, 1.0, 1.0), size: (w.ceil() as u32, BAR_H as u32), gravity: Gravity::Above, offset: (12, 0), grab: false, margin: 0 };
    let id = p.create_popup(owner, &pl)?;
    Some(BarSurface { rt: WindowRuntime::new(id), owner, w, regions_set: false })
}

impl BarSurface {
    /// Draw a frame. Returns the title index that was clicked and its rectangle (in this surface).
    pub fn frame(&mut self, p: &mut Platform, g: &mut Gfx, theme: &ui::Theme, view: ViewMode) -> Option<(usize, Rect)> {
        let id = self.rt.id;
        let capsule = rect(0.0, 2.0, self.w, BAR_H - 4.0);
        if !self.regions_set && self.rt.configured {
            self.regions_set = true;
            p.set_blur_region(id, &ui::rounded_region(capsule, capsule.h * 0.5));
        }
        let (spans, _) = title_spans(g, view);
        let mut clicked = None;
        let reqs = self.rt.frame(p, g, theme, |ui| {
            ui.scene.clear = gfx::Color::TRANSPARENT;
            let t = ui.theme.clone();
            let style = t.glass_sidebar();
            ui.glass(capsule, capsule.h * 0.5, &style);
            let base = if ui.is_dark() { gfx::Color::rgba(0.14, 0.14, 0.15, 0.55) } else { gfx::Color::rgba(0.97, 0.97, 0.98, 0.6) };
            ui.fill(capsule, capsule.h * 0.5, base);
            for (i, (title, x, w)) in spans.iter().enumerate() {
                let font = if i == 0 { FontSpec::bold(FONT_SIZE) } else { FontSpec::regular(FONT_SIZE) };
                let r = rect(*x, capsule.y + 2.0, *w, capsule.h - 4.0);
                let resp = ui.interact(Id::new(("menubar", i)), r, Sense::CLICK);
                if resp.hovered {
                    ui.fill(r, r.h * 0.5, t.label.mul_alpha(0.12));
                }
                let l = ui.layout(title, font, TextOpts::unbounded());
                ui.text(&l, pt(r.x + PAD_X, r.center().y - l.height * 0.5), t.label);
                if resp.clicked {
                    clicked = Some((i, r));
                }
            }
        });
        let _ = reqs;
        clicked
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_and_quit_are_in_the_finder_menu_and_view_is_marked() {
        let m = menus(ViewMode::List);
        let titles: Vec<_> = m.iter().map(|(t, _)| *t).collect();
        assert_eq!(titles, ["Finder", "File", "Edit", "View", "Go", "Window", "Help"]);
        assert!(m[0].1.iter().any(|i| matches!(i, MenuItem::Action { cmd: Cmd::ShowSettings, .. })));
        assert!(m[0].1.iter().any(|i| matches!(i, MenuItem::Action { cmd: Cmd::Quit, .. })));
        assert!(m[3].1.iter().any(|i| matches!(i, MenuItem::Action { cmd: Cmd::SetView(ViewMode::List), checked: true, .. })));
    }
}
