//! A menu bar inside the window for desktops that have no global one. It slides down when the
//! pointer touches the top edge of a Finder window (File Edit View Go Window Help), so Settings
//! and the other commands are reachable without knowing the keyboard shortcuts. Shells with their
//! own app menu (MacShell) show the same commands there and leave this off by default.

use ui::menu::MenuItem;

use crate::commands::Cmd;
use crate::model::ViewMode;

pub const H: f32 = 28.0;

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
        ("Finder", vec![a("Settings…", Cmd::ShowSettings), sep(), a("Empty Trash…", Cmd::EmptyTrash), sep(), a("Quit Finder", Cmd::Quit)]),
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
