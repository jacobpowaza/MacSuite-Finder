//! The Settings window (SPEC "Settings window"): General, Tags, Sidebar and Advanced tabs bound
//! to `prefs::Settings`, plus Actions (custom context-menu items; not in Finder). Only settings
//! this app implements are shown; macOS-only ones (desktop icons, iCloud) are left out.

use gfx::{Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use ui::menu::MenuItem;
use ui::{Id, Scroller, Sense, TextEdit, Ui};

use crate::commands::Cmd;
use crate::prefs::Settings;
use crate::widgets;

pub const WIDTH: u32 = 377;
const TABS: [(&str, &str); 6] = [("General", "gearshape"), ("Tags", "tag"), ("Sidebar", "sidebar.left"), ("Actions", "bolt"), ("Keyboard", "keyboard"), ("Advanced", "gearshape.2")];
/// Tab item centers (SPEC: they fit their labels, so the spacing is uneven; Finder's four tabs
/// span 99–272 pt, the fifth keeps the same pitch).
const TAB_X: [f32; 6] = [35., 92., 149., 206., 269., 337.];
pub const TAB_ACTIONS: usize = 3;

/// Height of each tab's window.
pub fn height(tab: usize) -> u32 {
    match tab {
        0 => 714,
        1 => 362,
        2 if crate::airdrop::installed() => 748,
        2 => 720,
        TAB_ACTIONS => 826,
        4 => 590,
        _ => 392,
    }
}

pub struct SettingsWin {
    pub tab: usize,
    keyboard: crate::keymap::Editor,
    tags_scroll: Scroller,
    actions_scroll: Scroller,
    /// Extensions and other file managers' actions.
    quick_scroll: Scroller,
    /// Selected row of the actions table.
    sel: Option<usize>,
    /// Row the text fields hold, and the number of actions last frame (a new one is selected).
    bound: Option<usize>,
    last_len: usize,
    name: TextEdit,
    command: TextEdit,
    image: TextEdit,
    /// Focused text field: 0 name, 1 command, 2 image.
    focus: Option<u8>,
    /// A confirmation or result shown over the window.
    pub alert: Option<crate::alert::Alert<DefaultAsk>>,
}

/// What a Settings alert is about.
#[derive(Clone, Debug, PartialEq)]
pub enum DefaultAsk {
    Make,
    Restore,
    Info,
    /// Settings ▸ General ▸ Revert to Previous Version.
    Revert,
}

/// What Settings ▸ General ▸ Software Update needs to know about the updater.
pub struct UpdateView<'a> {
    /// Unix seconds of the last answered check (0: never).
    pub last_checked: u64,
    /// A check or install is running.
    pub busy: bool,
    /// The version "Revert to Previous Version" restores, when there is one.
    pub revert: Option<&'a str>,
    /// This installation updates itself (AppImage, user install), as opposed to showing
    /// instructions.
    pub self_updating: bool,
}

/// The confirmation before making this the default file manager (Settings and the startup
/// offer share the wording).
pub fn make_default_text(current: Option<&str>) -> (String, String) {
    let instead = current.filter(|c| *c != "Finder").map(|c| format!(" instead of in {c}")).unwrap_or_default();
    (
        "Make Finder your default file manager?".into(),
        format!("Folders opened from other apps, like “Show in Folder” in a browser, will open here{instead}. You can switch back in Settings ▸ General."),
    )
}

#[derive(Default)]
pub struct SettingsOut {
    pub menu: Option<(Vec<MenuItem<Cmd>>, Rect)>,
    /// A setting changed: save and apply.
    pub changed: bool,
    /// The tab changed: resize the window.
    pub resize: Option<u32>,
    /// Confirmed: make this the default file manager (true) or restore the previous one.
    pub default_fm: Option<bool>,
    /// Check Now was pressed.
    pub check_now: bool,
    /// Revert to Previous Version was confirmed.
    pub revert: bool,
}

/// Values the pop-up menus set (`Cmd::SetPref`).
pub fn apply_pref(s: &mut Settings, key: &str, value: &str) -> bool {
    match key {
        "new_window_target" => s.general.new_window_target = value.to_string(),
        "search_scope" => s.general.search_scope = value.to_string(),
        "menu_bar" if matches!(value, "auto" | "on" | "off") => s.general.menu_bar = value.to_string(),
        // Settings ▸ Actions: "<index>|<value>".
        "action_icon" | "action_show_for" => {
            let Some((i, v)) = value.split_once('|') else { return false };
            let Some(a) = i.parse::<usize>().ok().and_then(|i| s.actions.get_mut(i)) else { return false };
            if key == "action_icon" {
                a.icon = v.to_string();
            } else {
                a.show_for = v.to_string();
            }
        }
        "action_add" => {
            let mut a = match value.parse::<usize>().ok().and_then(|i| crate::actions::presets().into_iter().nth(i)) {
                Some((_, a)) => a,
                None => crate::prefs::CustomAction::default(),
            };
            a.show_in_menu = Some(s.new_action_inline());
            s.actions.push(a);
        }
        _ => return false,
    }
    true
}

fn row_checkbox(ui: &mut Ui, id: Id, x: f32, y: f32, label: &str, v: &mut bool, changed: &mut bool) {
    if widgets::checkbox(ui, id, x, y, label, *v, true) {
        *v = !*v;
        *changed = true;
    }
}

impl SettingsWin {
    pub fn new() -> SettingsWin {
        SettingsWin { keyboard: crate::keymap::Editor::new(), tab: 0, tags_scroll: Scroller::new(), actions_scroll: Scroller::new(), quick_scroll: Scroller::new(), sel: None, bound: None, last_len: usize::MAX, name: TextEdit::new(""), command: TextEdit::new(""), image: TextEdit::new(""), focus: None, alert: None }
    }

    pub fn ui(&mut self, ui: &mut Ui, focused: bool, s: &mut Settings, upd: &UpdateView) -> SettingsOut {
        let mut out = SettingsOut::default();
        widgets::utility_frame(ui, "Settings", focused, 32.0);
        self.tab_bar(ui, &mut out);
        match self.tab {
            0 => self.general(ui, s, &mut out, upd),
            1 => self.tags(ui, s, &mut out),
            2 => self.sidebar(ui, s, &mut out),
            TAB_ACTIONS => self.actions(ui, s, &mut out),
            4 => out.changed = self.keyboard.draw(ui, &mut s.general),
            _ => self.advanced(ui, s, &mut out),
        }
        if let Some(al) = self.alert.as_mut() {
            let win = rect(0.0, 0.0, ui.size.w, ui.size.h);
            if let Some(ans) = al.ui(ui, win) {
                self.alert = None;
                match ans.kind {
                    DefaultAsk::Make if ans.button == 1 => out.default_fm = Some(true),
                    DefaultAsk::Restore if ans.button == 1 => out.default_fm = Some(false),
                    DefaultAsk::Revert if ans.button == 1 => out.revert = true,
                    _ => {}
                }
            }
        }
        out
    }

    fn tab_bar(&mut self, ui: &mut Ui, out: &mut SettingsOut) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        for (i, (label, sym)) in TABS.iter().enumerate() {
            let pill = rect(TAB_X[i] - 27.5, 32.0, 55.0, 48.0);
            let r = ui.interact(Id::new(("settings-tab", i)), pill, Sense::CLICK);
            let sel = self.tab == i;
            if sel {
                let (fill, rim) = if dark { (Color::rgb8(0x27, 0x2C, 0x2E), Color::rgb8(0x48, 0x4D, 0x4E)) } else { (Color::rgba(0.0, 0.0, 0.0, 0.06), Color::rgba(0.0, 0.0, 0.0, 0.10)) };
                ui.fill_bordered(pill, 10.0, fill, rim, 1.0);
            } else if r.held {
                ui.fill(pill, 10.0, t.control_fill.mul_alpha(0.6));
            }
            let col = if sel { t.accent } else { t.secondary };
            crate::chrome::symbol(ui, sym, pt(TAB_X[i], 48.5), 20.0, col);
            let l = ui.layout(label, FontSpec::regular(11.0), TextOpts::unbounded());
            ui.text(&l, pt(TAB_X[i] - l.width * 0.5, 71.5 - l.first_baseline()), col);
            if r.clicked && !sel {
                self.tab = i;
                out.resize = Some(height(i));
            }
        }
    }

    fn general(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut, upd: &UpdateView) {
        let id = Id::new("settings-general");
        let x = 30.0;
        let mut y = 104.0;
        widgets::section_label(ui, x, y, "New windows show:");
        y += 24.0;
        let target = s.general.new_window_target.clone();
        let home = crate::model::home_dir().and_then(|h| h.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "Home".into());
        let (label, sym) = match target.as_str() {
            "recents" => ("Recents".to_string(), "clock"),
            "desktop" => ("Desktop".to_string(), "desktopcomputer"),
            "documents" => ("Documents".to_string(), "doc.text"),
            "home" => (home.clone(), "house"),
            p => (crate::model::display_name(std::path::Path::new(p)), "folder"),
        };
        if let Some(r) = widgets::popup(ui, id.with("target"), rect(48.0, y, 284.0, 24.0), &label, Some(sym)) {
            let opts = [("recents", "Recents".to_string()), ("home", home), ("desktop", "Desktop".to_string()), ("documents", "Documents".to_string())];
            let items = opts.into_iter().map(|(k, l)| MenuItem::action(l, Cmd::SetPref("new_window_target", k.to_string())).checked(target == k)).collect();
            out.menu = Some((items, r));
        }
        y += 40.0;
        row_checkbox(ui, id.with("tabs"), x, y, "Open folders in tabs instead of new windows", &mut s.general.open_folders_in_tabs, &mut out.changed);
        for (name, label, value) in [
            ("reopen", "Reopen windows when launching", &mut s.general.reopen_windows),
            ("archives", "Open archives as folders", &mut s.general.open_archives),
            ("follow", "Follow Folder in the terminal", &mut s.general.follow_folder),
        ] {
            y += 26.0;
            row_checkbox(ui, id.with(name), x, y, label, value, &mut out.changed);
        }
        y += 39.0;
        widgets::section_label(ui, x, y, "Menu bar above windows:");
        y += 22.0;
        let bar_modes = [("auto", "Automatic (not with MacShell)"), ("on", "Always"), ("off", "Never")];
        let bar_cur = bar_modes.iter().find(|(k, _)| *k == s.general.menu_bar).map(|m| m.1).unwrap_or(bar_modes[0].1);
        if let Some(r) = widgets::popup(ui, id.with("menubar"), rect(48.0, y, 284.0, 24.0), bar_cur, None) {
            let items = bar_modes.iter().map(|(k, l)| MenuItem::action(*l, Cmd::SetPref("menu_bar", k.to_string())).checked(s.general.menu_bar == *k)).collect();
            out.menu = Some((items, r));
        }
        y += 39.0;
        // Default file manager (not in Finder: macOS has no choice to make).
        widgets::section_label(ui, x, y, "Default file manager:");
        y += 22.0;
        let st = crate::defaultfm::status();
        let (text, button, enabled) = match &st {
            None => ("Checking…".to_string(), "Make Default…".to_string(), false),
            Some(st) if !st.installed => ("Install the package to make Finder the default file manager.".to_string(), "Make Default…".to_string(), false),
            Some(st) if st.is_default => ("Finder opens folders from other apps.".to_string(), format!("Restore {}…", st.previous.clone().unwrap_or_else(|| "System Default".into())), true),
            Some(st) => (format!("Folders from other apps open in {}.", st.current.clone().unwrap_or_else(|| "the system’s choice".into())), "Make Default…".to_string(), true),
        };
        let h = widgets::help_text(ui, x + 18.0, y, 300.0, &text);
        y += h + 10.0;
        let bl = ui.layout(&button, FontSpec::regular(13.0), TextOpts::unbounded());
        let br = rect(x + 18.0, y, (bl.width + 28.0).max(120.0), 24.0);
        let mut below = br.bottom() + 15.0;
        if let Some(hints) = CAPABILITIES.get() {
            below += widgets::help_text(ui, x, below, 323., hints) + 8.0;
        }
        if widgets::button(ui, id.with("default-fm"), br, &button, false, enabled && self.alert.is_none())
            && let Some(st) = st
        {
            self.alert = Some(if st.is_default {
                let prev = st.previous.clone().unwrap_or_else(|| "the system’s default file manager".into());
                crate::alert::Alert::new(DefaultAsk::Restore, format!("Use {prev} as the default file manager again?"), "Folders opened from other apps will open there again. “Show in Folder” stops opening Finder.").buttons(&["Cancel", "Restore"], Some(1), Some(0))
            } else {
                let (title, msg) = make_default_text(st.current.as_deref());
                crate::alert::Alert::new(DefaultAsk::Make, title, msg).buttons(&["Cancel", "Make Default"], Some(1), Some(0))
            });
        }
        self.software_update(ui, s, out, upd, x, below + 18.0);
    }

    /// Settings ▸ General ▸ Software Update: the automatic check is on by default, so it is shown
    /// here plainly, with what it does, Check Now, and when it last ran.
    fn software_update(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut, upd: &UpdateView, x: f32, mut y: f32) {
        let id = Id::new("settings-updates");
        let t = ui.theme.clone();
        ui.fill(rect(x, y - 10.0, 317.0, 0.5), 0.0, t.separator);
        widgets::section_label(ui, x, y, "Software Update:");
        y += 24.0;
        row_checkbox(ui, id.with("auto"), x + 18.0, y, "Automatically check for updates", &mut s.updates.auto_check, &mut out.changed);
        y += 22.0;
        let h = widgets::help_text(ui, x + 36.0, y, 290.0, "Once a day at most, a little after Finder starts, Finder asks GitHub whether a newer release exists. Nothing else is sent. The first check happens a day after you first used Finder.");
        y += h + 10.0;
        row_checkbox(ui, id.with("pre"), x + 18.0, y, "Include pre-releases", &mut s.updates.include_prereleases, &mut out.changed);
        y += 32.0;
        if widgets::button(ui, id.with("now"), rect(x + 18.0, y, 100.0, 24.0), "Check Now", false, !upd.busy && self.alert.is_none()) {
            out.check_now = true;
        }
        let text = crate::updates::last_checked_text(upd.last_checked, update::http::now_secs());
        let l = ui.layout(&text, FontSpec::regular(11.0), TextOpts::unbounded());
        ui.text(&l, pt(x + 130.0, y + 12.0 - l.height * 0.5), t.secondary);
        y += 34.0;
        if !upd.self_updating {
            widgets::help_text(ui, x + 18.0, y, 300.0, "This copy of Finder was installed by a package manager or another means that Finder doesn’t change. It shows you what to do when an update is available.");
        } else if let Some(prev) = upd.revert {
            let label = "Revert to Previous Version…";
            let bw = ui.layout(label, FontSpec::regular(13.0), TextOpts::unbounded()).width + 28.0;
            if widgets::button(ui, id.with("revert"), rect(x + 18.0, y, bw, 24.0), label, false, !upd.busy && self.alert.is_none()) {
                let what = if prev == "previous" { "the version you had before the last update".to_string() } else { format!("Finder {prev}") };
                self.alert = Some(crate::alert::Alert::new(DefaultAsk::Revert, "Go back to the previous version?", format!("Finder will switch back to {what}. Your settings and files are not touched. Restart Finder afterwards to use it.")).buttons(&["Cancel", "Revert"], Some(1), Some(0)));
            }
        }
    }

    fn tags(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let id = Id::new("settings-tags");
        let x = 20.0;
        let y = 100.0;
        widgets::section_label(ui, x + 9.0, y, "Show these tags in the sidebar:");
        let table = rect(x, y + 24.0, 337.0, 7.0 * 20.0 + 2.0);
        ui.fill_bordered(table, 0.0, if dark { Color::rgb8(0x24, 0x28, 0x2A) } else { Color::WHITE }, if dark { Color::rgb8(0x35, 0x3A, 0x3B) } else { t.separator }, 1.0);
        self.tags_scroll.update(ui, id.with("scroll"), table, Size::new(table.w, table.h));
        let colors = t.tag_colors();
        for (i, c) in fsx::TagColor::ALL.iter().enumerate() {
            let row = rect(table.x + 1.0, table.y + 1.0 + i as f32 * 20.0, table.w - 2.0, 20.0);
            if i % 2 == 1 {
                ui.fill(row, 0.0, if dark { Color::rgb8(0x2F, 0x32, 0x33) } else { Color::rgba(0.0, 0.0, 0.0, 0.035) });
            }
            ui.fill(rect(row.x + 15.0 - 1.0, row.center().y - 6.0, 12.0, 12.0), 6.0, colors[i]);
            let l = ui.layout(c.name(), FontSpec::regular(13.0), TextOpts::single_line(row.w - 80.0, Truncate::End));
            ui.text(&l, pt(row.x + 36.0, row.center().y - l.height * 0.5), t.label);
            let shown = !s.sidebar.hidden_tags.iter().any(|h| h == c.name());
            if widgets::checkbox_ex(ui, id.with(("show", i)), row.right() - 22.0 - 14.0, row.y + 1.0, 14.0, "", if shown { 1 } else { 0 }, true) {
                if shown {
                    s.sidebar.hidden_tags.push(c.name().to_string());
                } else {
                    s.sidebar.hidden_tags.retain(|h| h != c.name());
                }
                out.changed = true;
            }
        }
        let mut yy = table.bottom() + 18.0;
        let h = widgets::help_text(ui, x + 9.0, yy, 320.0, "Tags appear in the sidebar, in the File menu and in the context menu of items. Use “Tags…” on an item to add your own.");
        yy += h + 14.0;
        row_checkbox(ui, id.with("section"), x + 9.0, yy, "Show the Tags section in the sidebar", &mut s.sidebar.tags, &mut out.changed);
    }

    #[allow(clippy::vec_init_then_push)]
    fn sidebar(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let id = Id::new("settings-sidebar");
        let x = 20.0;
        widgets::section_label(ui, x + 9.0, 100.0, "Show these items in the sidebar:");
        let bx = rect(x, 124.0, 337.0, ui.size.h - 124.0 - 20.0);
        ui.fill_bordered(bx, 8.0, if dark { Color::rgb8(0x1C, 0x20, 0x24) } else { Color::WHITE }, if dark { Color::rgb8(0x35, 0x3A, 0x3B) } else { t.separator }, 1.0);
        let home = crate::model::home_dir().and_then(|h| h.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "Home".into());
        let sb = &mut s.sidebar;
        let mut rows: Vec<(Option<&str>, &str, String, &mut bool)> = Vec::new();
        rows.push((None, "clock", "Recents".into(), &mut sb.recents));
        rows.push((None, "person.2", "Shared".into(), &mut sb.shared));
        rows.push((Some("Favorites"), "applications", "Applications".into(), &mut sb.applications));
        rows.push((None, "desktopcomputer", "Desktop".into(), &mut sb.desktop));
        rows.push((None, "doc.text", "Documents".into(), &mut sb.documents));
        rows.push((None, "arrow.down.circle", "Downloads".into(), &mut sb.downloads));
        rows.push((None, "film", "Movies".into(), &mut sb.movies));
        rows.push((None, "music.note", "Music".into(), &mut sb.music));
        rows.push((None, "photo", "Pictures".into(), &mut sb.pictures));
        rows.push((Some("Locations"), "house", home, &mut sb.home));
        rows.push((None, "internaldrive", "Hard disks".into(), &mut sb.hard_disks));
        rows.push((None, "externaldrive", "External disks".into(), &mut sb.external_disks));
        rows.push((None, "opticaldisc", "CDs, DVDs, and Blu-ray discs".into(), &mut sb.optical_media));
        if crate::airdrop::installed() {
            rows.push((None, "airdrop", "AirDrop".into(), &mut sb.airdrop));
        }
        rows.push((None, "network", "Connected servers".into(), &mut sb.servers));
        rows.push((None, "network", "Network".into(), &mut sb.network));
        rows.push((None, "trash", "Trash".into(), &mut sb.trash));
        rows.push((Some("Tags"), "tag", "Recent Tags".into(), &mut sb.tags));
        let mut y = bx.y + 8.0;
        for (i, (header, sym, label, v)) in rows.into_iter().enumerate() {
            if let Some(h) = header {
                let l = ui.layout(h, FontSpec::bold(11.0), TextOpts::unbounded());
                ui.text(&l, pt(bx.x + 21.0, y + 27.0 - 8.0 - l.height), t.secondary);
                y += 27.0;
            }
            let cy = y + 14.0;
            if widgets::checkbox_ex(ui, id.with(("cb", i)), bx.x + 21.0, cy - 9.0, 14.0, "", if *v { 1 } else { 0 }, true) {
                *v = !*v;
                out.changed = true;
            }
            crate::chrome::symbol(ui, sym, pt(bx.x + 21.0 + 14.0 + 5.0 + 6.0, cy), 12.0, t.accent);
            let l = ui.layout(&label, FontSpec::regular(13.0), TextOpts::single_line(bx.right() - 57.0 - bx.x - 12.0, Truncate::End));
            ui.text(&l, pt(bx.x + 57.0, cy - l.height * 0.5), t.label);
            y += 28.0;
        }
    }

    fn actions(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let id = Id::new("settings-actions");
        let x = 20.0;
        // A new action (+ menu) is selected; a removed one drops the selection.
        if s.actions.len() > self.last_len && self.last_len != usize::MAX {
            self.sel = Some(s.actions.len() - 1);
            self.focus = Some(0);
        }
        self.last_len = s.actions.len();
        if self.sel.is_some_and(|i| i >= s.actions.len()) {
            self.sel = None;
        }
        if self.bound != self.sel {
            self.bound = self.sel;
            let a = self.sel.and_then(|i| s.actions.get(i)).cloned().unwrap_or_default();
            self.name.set_text(if self.sel.is_some() { a.name } else { String::new() });
            self.command.set_text(a.command);
            self.image.set_text(if is_image_icon(&a.icon) { a.icon } else { String::new() });
            if self.focus == Some(0) {
                self.name.select_all();
            }
        }

        section_header(ui, x + 9.0, 98.0, "My Actions");
        const ROW: f32 = 24.0;
        let table = rect(x, 120.0, 337.0, 5.0 * ROW + 2.0);
        ui.fill_bordered(table, 0.0, if dark { Color::rgb8(0x24, 0x28, 0x2A) } else { Color::WHITE }, if dark { Color::rgb8(0x35, 0x3A, 0x3B) } else { t.separator }, 1.0);
        let content_h = s.actions.len() as f32 * ROW;
        self.actions_scroll.update(ui, id.with("scroll"), table.inset(1.0), Size::new(table.w - 2.0, content_h.max(table.h - 2.0)));
        let off = self.actions_scroll.offset().y;
        ui.push_clip(table.inset(1.0), 0.0);
        if s.actions.is_empty() {
            let l = ui.layout("No actions. Click + to add one.", FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(table.center().x - l.width * 0.5, table.center().y - l.height * 0.5), t.tertiary);
        }
        let mut toggled = None;
        for (i, a) in s.actions.iter().enumerate() {
            let row = rect(table.x + 1.0, table.y + 1.0 + i as f32 * ROW - off, table.w - 2.0, ROW);
            if !ui.is_visible(&row) {
                continue;
            }
            let selected = self.sel == Some(i);
            let r = ui.interact(id.with(("row", i)), row, Sense::CLICK);
            if selected {
                ui.fill(row, 0.0, t.accent);
            } else if i % 2 == 1 {
                ui.fill(row, 0.0, if dark { Color::rgb8(0x2F, 0x32, 0x33) } else { Color::rgba(0.0, 0.0, 0.0, 0.035) });
            }
            if r.pressed {
                self.sel = Some(i);
                self.focus = None;
            }
            if widgets::checkbox_ex(ui, id.with(("on", i)), row.x + 10.0, row.y + 3.0, 14.0, "", if a.enabled { 1 } else { 0 }, true) {
                toggled = Some(i);
            }
            if selected {
                // Keep the box visible on the accent-colored row.
                ui.stroke(rect(row.x + 10.0, row.y + 5.0, 14.0, 14.0).inset(-0.5), 4.0, Color::WHITE.mul_alpha(0.9), 1.0);
            }
            let fg = if selected { Color::WHITE } else { t.label };
            draw_action_icon(ui, &a.icon, pt(row.x + 44.0, row.center().y), 16.0, fg);
            let rhs = crate::actions::SHOW_FOR.iter().find(|(k, _)| *k == a.show_for).map(|(_, l)| *l).unwrap_or("");
            let rl = ui.layout(rhs, FontSpec::regular(11.0), TextOpts::unbounded());
            ui.text(&rl, pt(row.right() - 10.0 - rl.width, row.center().y - rl.height * 0.5), if selected { Color::rgba(1.0, 1.0, 1.0, 0.8) } else { t.secondary });
            let name = if a.name.trim().is_empty() { "Untitled" } else { a.name.as_str() };
            let l = ui.layout(name, FontSpec::regular(13.0), TextOpts::single_line(row.w - 72.0 - rl.width - 16.0, Truncate::End));
            ui.text(&l, pt(row.x + 60.0, row.center().y - l.height * 0.5), if a.enabled { fg } else { fg.mul_alpha(0.5) });
        }
        ui.pop_clip();
        if let Some(i) = toggled {
            s.actions[i].enabled = !s.actions[i].enabled;
            out.changed = true;
        }

        // + − ▲ ▼ under the table.
        let by = table.bottom() + 6.0;
        let bar = [("plus", true), ("minus", self.sel.is_some()), ("chevron.up", self.sel.is_some_and(|i| i > 0)), ("chevron.down", self.sel.is_some_and(|i| i + 1 < s.actions.len()))];
        for (k, (sym, enabled)) in bar.iter().enumerate() {
            let br = rect(table.x + k as f32 * 30.0, by, 26.0, 22.0);
            let r = ui.interact(id.with(("bar", k)), br, if *enabled { Sense::CLICK } else { Sense::BLOCK });
            ui.fill(br, 6.0, if r.held { t.control_fill_pressed } else { t.control_fill });
            crate::chrome::symbol(ui, sym, br.center(), 11.0, if *enabled { t.label } else { t.tertiary });
            if !*enabled {
                continue;
            }
            match k {
                0 if r.pressed => {
                    let mut items = vec![MenuItem::action("New Action", Cmd::SetPref("action_add", "new".into())).with_symbol("plus"), MenuItem::Separator, MenuItem::Header("Ready-made".into())];
                    for (pi, (label, a)) in crate::actions::presets().into_iter().enumerate() {
                        let mut m = MenuItem::action(label, Cmd::SetPref("action_add", pi.to_string()));
                        if let Some(sym) = a.icon.strip_prefix("symbol:") {
                            m = m.with_symbol(crate::actions::SYMBOLS.iter().find(|s| **s == sym).copied().unwrap_or("bolt"));
                        } else if let Some(f) = crate::actions::icon_file(&a.icon) {
                            m = m.with_image(crate::thumbs::request_icon(&f, Some(ui.res))).with_symbol("bolt");
                        }
                        items.push(m);
                    }
                    out.menu = Some((items, br));
                }
                1 if r.clicked => {
                    if let Some(i) = self.sel {
                        s.actions.remove(i);
                        self.sel = if s.actions.is_empty() { None } else { Some(i.min(s.actions.len() - 1)) };
                        self.last_len = s.actions.len();
                        out.changed = true;
                    }
                }
                2 | 3 if r.clicked => {
                    if let Some(i) = self.sel {
                        let j = if k == 2 { i - 1 } else { i + 1 };
                        s.actions.swap(i, j);
                        self.sel = Some(j);
                        self.bound = Some(j);
                        out.changed = true;
                    }
                }
                _ => {}
            }
        }

        // Editor for the selected action.
        let lx = x + 72.0;
        let fx = x + 80.0;
        let fw = table.right() - fx;
        let mut y = by + 36.0;
        self.other_sources(ui, s, out, 576.0);
        let label = |ui: &mut Ui, y: f32, s: &str, enabled: bool| {
            let l = ui.layout(s, FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(lx - l.width, y + 12.0 - l.height * 0.5), if enabled { t.label } else { t.tertiary });
        };
        let Some(i) = self.sel else {
            // No selection: the editor stays in place, disabled (as macOS settings do).
            for name in ["Name:", "Icon:", "Image:", "Command:", "Show for:"] {
                label(ui, y, name, false);
                ui.fill(rect(fx, y, fw, 24.0), 6.0, t.control_fill.mul_alpha(0.5));
                y += 34.0;
            }
            widgets::checkbox(ui, id.with("term-off"), fx, y + 3.0, "Run in a terminal window", false, false);
            y += 26.0;
            widgets::checkbox(ui, id.with("inline-off"), fx, y + 3.0, "Show in menu", false, false);
            y += 30.0;
            widgets::help_text(ui, x + 9.0, y, 320.0, "Select an action to edit it. Up to three actions marked “Show in menu” appear directly in the context menu; the others are in its Quick Actions submenu.");
            return;
        };
        let keys_ok = self.focus.is_some();
        // Name.
        label(ui, y, "Name:", true);
        let r = widgets::text_field(ui, id.with("name"), rect(fx, y, fw, 24.0), &mut self.name, self.focus == Some(0), "Open in …");
        if r.clicked {
            self.focus = Some(0);
        }
        y += 34.0;
        // Icon.
        label(ui, y, "Icon:", true);
        let icon = s.actions[i].icon.clone();
        let (icon_label, icon_sym) = icon_label(&icon);
        let pr = rect(fx, y, fw, 24.0);
        let opened = widgets::popup(ui, id.with("icon"), pr, &icon_label, None);
        draw_action_icon(ui, &icon, pt(pr.x + 17.0, pr.center().y), 15.0, t.label);
        let _ = icon_sym;
        if let Some(r) = opened {
            out.menu = Some((icon_menu(i, &icon, ui.res), r));
        }
        y += 34.0;
        // Image path (when the icon is an image file).
        let image_mode = is_image_icon(&icon);
        if image_mode && self.focus != Some(2) && self.image.text != icon {
            // Just switched to an image file (Icon ▸ Image File…): edit its path.
            self.image.set_text(icon.clone());
            self.focus = Some(2);
        }
        label(ui, y, "Image:", image_mode);
        if image_mode {
            let r = widgets::text_field(ui, id.with("image"), rect(fx, y, fw, 24.0), &mut self.image, self.focus == Some(2), "~/Pictures/icon.png");
            if r.clicked {
                self.focus = Some(2);
            }
        } else {
            ui.fill(rect(fx, y, fw, 24.0), 6.0, t.control_fill.mul_alpha(0.5));
        }
        y += 34.0;
        // Command.
        label(ui, y, "Command:", true);
        let r = widgets::text_field(ui, id.with("command"), rect(fx, y, fw, 24.0), &mut self.command, self.focus == Some(1), if s.actions[i].terminal { "Leave empty for a shell" } else { "code %F" });
        if r.clicked {
            self.focus = Some(1);
        }
        y += 34.0;
        // Show for.
        label(ui, y, "Show for:", true);
        let cur = crate::actions::SHOW_FOR.iter().find(|(k, _)| *k == s.actions[i].show_for).map(|(_, l)| *l).unwrap_or(crate::actions::SHOW_FOR[0].1);
        if let Some(r) = widgets::popup(ui, id.with("show"), rect(fx, y, fw, 24.0), cur, None) {
            let items = crate::actions::SHOW_FOR.iter().map(|(k, l)| MenuItem::action(*l, Cmd::SetPref("action_show_for", format!("{i}|{k}"))).checked(s.actions[i].show_for == *k)).collect();
            out.menu = Some((items, r));
        }
        y += 34.0;
        row_checkbox(ui, id.with("term"), fx, y + 3.0, "Run in a terminal window", &mut s.actions[i].terminal, &mut out.changed);
        y += 26.0;
        let mut inline = s.actions[i].inline();
        let before = inline;
        row_checkbox(ui, id.with("inline"), fx, y + 3.0, "Show in menu", &mut inline, &mut out.changed);
        if inline != before {
            s.actions[i].show_in_menu = Some(inline);
        }
        y += 30.0;
        widgets::help_text(ui, x + 9.0, y, 320.0, "In the command, %F is the selected items, %f the first one, %d the current folder and %n the selected names. They are passed as separate values, never pasted into the command. Commands run in the current folder.");

        // Keyboard: the focused field edits; Tab moves between fields.
        if keys_ok {
            let fields: Vec<u8> = if image_mode { vec![0, 2, 1] } else { vec![0, 1] };
            let f = self.focus.unwrap_or(0);
            let edit = match f {
                0 => &mut self.name,
                1 => &mut self.command,
                _ => &mut self.image,
            };
            let before = edit.text.clone();
            let r = edit.handle_keys(ui);
            if let Some(fwd) = r.tab {
                let pos = fields.iter().position(|x| *x == f).unwrap_or(0);
                let n = fields.len();
                self.focus = Some(fields[if fwd { (pos + 1) % n } else { (pos + n - 1) % n }]);
            }
            if r.submitted || r.cancelled {
                self.focus = None;
            }
            if edit.text != before {
                let a = &mut s.actions[i];
                match f {
                    0 => a.name = edit.text.clone(),
                    1 => a.command = edit.text.clone(),
                    _ => a.icon = edit.text.clone(),
                }
                out.changed = true;
            }
        }
    }

    /// Settings ▸ Actions ▸ Extensions and From Other File Managers: every discovered action with
    /// its switch, a switch per source, and the items that were skipped (quiet secondary text).
    fn other_sources(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut, top: f32) {
        let t = ui.theme.clone();
        let dark = t.is_dark();
        let id = Id::new("settings-quick");
        let x = 20.0;
        let rows = quick_rows(&crate::quick::snapshot());
        const ROW: f32 = 22.0;
        let bx = rect(x, top, 337.0, ui.size.h - top - 36.0);
        ui.fill_bordered(bx, 0.0, if dark { Color::rgb8(0x24, 0x28, 0x2A) } else { Color::WHITE }, if dark { Color::rgb8(0x35, 0x3A, 0x3B) } else { t.separator }, 1.0);
        self.quick_scroll.update(ui, id.with("scroll"), bx.inset(1.0), Size::new(bx.w - 2.0, (rows.len() as f32 * ROW + 6.0).max(bx.h - 2.0)));
        let off = self.quick_scroll.offset().y;
        ui.push_clip(bx.inset(1.0), 0.0);
        let mut toggle: Option<String> = None;
        for (i, row) in rows.iter().enumerate() {
            let r = rect(bx.x + 1.0, bx.y + 3.0 + i as f32 * ROW - off, bx.w - 2.0, ROW);
            if !ui.is_visible(&r) {
                continue;
            }
            let cy = r.center().y;
            match row {
                QuickRow::Header(h) => {
                    let l = ui.layout(h, FontSpec::bold(11.0), TextOpts::unbounded());
                    ui.text(&l, pt(r.x + 9.0, cy - l.height * 0.5 + 2.0), t.secondary);
                }
                QuickRow::Note(n) => {
                    let l = ui.layout(n, FontSpec::regular(11.0), TextOpts::single_line(r.w - 30.0, Truncate::End));
                    ui.text(&l, pt(r.x + 18.0, cy - l.height * 0.5), t.tertiary);
                }
                QuickRow::Problem(p) => {
                    let l = ui.layout(p, FontSpec::regular(11.0), TextOpts::single_line(r.w - 46.0, Truncate::End));
                    crate::chrome::symbol(ui, "exclamationmark.triangle", pt(r.x + 26.0, cy), 10.0, t.tertiary);
                    ui.text(&l, pt(r.x + 36.0, cy - l.height * 0.5), t.tertiary);
                }
                QuickRow::Source { key, title, detail } => {
                    let on = s.quick_actions.is_on(key);
                    let l = ui.layout(title, FontSpec::medium(13.0), TextOpts::single_line(r.w - 150.0, Truncate::End));
                    ui.text(&l, pt(r.x + 18.0, cy - l.height * 0.5), if on { t.label } else { t.secondary });
                    let dl = ui.layout(detail, FontSpec::regular(11.0), TextOpts::single_line(110.0, Truncate::End));
                    ui.text(&dl, pt(r.right() - 46.0 - dl.width, cy - dl.height * 0.5), t.secondary);
                    if widgets::mini_switch(ui, id.with(("src", key.as_str())), r.right() - 36.0, cy - 7.5, on, true) {
                        toggle = Some(key.clone());
                    }
                }
                QuickRow::Action { key, title, detail, source } => {
                    let src_on = source.as_ref().is_none_or(|k| s.quick_actions.is_on(k));
                    let on = s.quick_actions.is_on(key);
                    if widgets::checkbox_ex(ui, id.with(("act", key.as_str())), r.x + 30.0, cy - 9.0, 14.0, "", if on { 1 } else { 0 }, src_on) {
                        toggle = Some(key.clone());
                    }
                    let dl = ui.layout(detail, FontSpec::regular(11.0), TextOpts::single_line(120.0, Truncate::Start));
                    ui.text(&dl, pt(r.right() - 12.0 - dl.width, cy - dl.height * 0.5), t.tertiary);
                    let l = ui.layout(title, FontSpec::regular(13.0), TextOpts::single_line(r.w - 62.0 - dl.width - 12.0, Truncate::End));
                    ui.text(&l, pt(r.x + 52.0, cy - l.height * 0.5), if on && src_on { t.label } else { t.label.mul_alpha(0.45) });
                }
            }
        }
        ui.pop_clip();
        if let Some(k) = toggle {
            let on = s.quick_actions.is_on(&k);
            s.quick_actions.set(&k, !on);
            out.changed = true;
        }
        widgets::help_text(ui, x + 9.0, bx.bottom() + 8.0, 320.0, "Actions you installed for Nautilus, Thunar or Dolphin work here too. Nothing runs until you choose it.");
    }

    fn advanced(&mut self, ui: &mut Ui, s: &mut Settings, out: &mut SettingsOut) {
        let id = Id::new("settings-advanced");
        let x = 28.0;
        let mut y = 106.5;
        let g = &mut s.general;
        row_checkbox(ui, id.with(0), x, y, "Show all filename extensions", &mut g.show_all_extensions, &mut out.changed);
        y += 26.0;
        row_checkbox(ui, id.with(1), x, y, "Show warning before changing an extension", &mut g.warn_before_changing_extension, &mut out.changed);
        y += 26.0;
        row_checkbox(ui, id.with(2), x, y, "Show warning before emptying the Trash", &mut g.warn_before_emptying_trash, &mut out.changed);
        y += 26.0;
        row_checkbox(ui, id.with(3), x, y, "Remove items from the Trash after 30 days", &mut g.remove_trash_after_30_days, &mut out.changed);
        y += 26.0;
        row_checkbox(ui, id.with(4), x, y, "Play sound effects", &mut s.sounds.enabled, &mut out.changed);
        y += 36.0;
        let g = &mut s.general;
        widgets::section_label(ui, x + 1.0, y, "Keep folders on top:");
        y += 24.0;
        row_checkbox(ui, id.with(5), 50.0, y, "In windows when sorting by name", &mut g.folders_on_top, &mut out.changed);
        y += 36.0;
        widgets::section_label(ui, x + 1.0, y, "When performing a search:");
        y += 24.0;
        let scopes = [("mac", "Search This Computer"), ("current", "Search the Current Folder"), ("previous", "Use the Previous Search Scope")];
        let cur = scopes.iter().find(|(k, _)| *k == g.search_scope).map(|s| s.1).unwrap_or(scopes[1].1);
        if let Some(r) = widgets::popup(ui, id.with("scope"), rect(50.5, y, 239.0, 24.0), cur, None) {
            let items = scopes.iter().map(|(k, l)| MenuItem::action(*l, Cmd::SetPref("search_scope", k.to_string())).checked(g.search_scope == *k)).collect();
            out.menu = Some((items, r));
        }
    }
}

/// A bold 13 pt section title (Settings ▸ Actions).
fn section_header(ui: &mut Ui, x: f32, y: f32, s: &str) {
    let t = ui.theme.clone();
    let l = ui.layout(s, FontSpec::bold(13.0), TextOpts::unbounded());
    ui.text(&l, pt(x, y), t.label);
}

/// A row of the Extensions / From Other File Managers list.
#[derive(Debug, PartialEq)]
enum QuickRow {
    Header(&'static str),
    /// Quiet text: nothing found, still looking.
    Note(String),
    /// A switch for a whole source (`key` is its `prefs::QuickActionPrefs` key).
    Source { key: String, title: String, detail: String },
    /// One action with its switch; `source` is the key of the switch above it.
    Action { key: String, title: String, detail: String, source: Option<String> },
    /// A skipped file or action, with the reason.
    Problem(String),
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {one}s") }
}

fn problem_text(p: &ext::Problem) -> String {
    let what = p.item.clone().or_else(|| p.path.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
    // Parser errors can run over several lines; the first says what is wrong.
    let reason = p.reason.lines().next().unwrap_or_default().trim();
    if what.is_empty() { reason.to_string() } else { format!("“{what}”: {reason}") }
}

/// The rows for the current Quick Actions snapshot.
fn quick_rows(snap: &crate::quick::Snapshot) -> Vec<QuickRow> {
    let reg = &snap.reg;
    let mut rows = vec![QuickRow::Header("Extensions")];
    let push_source = |rows: &mut Vec<QuickRow>, src: &ext::Source, title: String| {
        let key = crate::quick::source_key(src);
        let acts: Vec<&ext::Action> = reg.actions().filter(|a| a.source == *src).collect();
        let probs: Vec<&ext::Problem> = reg.problems().filter(|p| p.source == *src).collect();
        if let Some(k) = &key {
            rows.push(QuickRow::Source { key: k.clone(), title, detail: plural(acts.len(), "action") });
        }
        for a in acts {
            rows.push(QuickRow::Action { key: a.id.clone(), title: a.name.clone(), detail: a.submenu.join(" ▸ "), source: key.clone() });
        }
        for p in probs {
            rows.push(QuickRow::Problem(problem_text(p)));
        }
    };
    if !snap.scanned {
        rows.push(QuickRow::Note("Looking for actions…".into()));
        return rows;
    }
    let mut ext_ids: Vec<(String, String)> = reg.extensions().iter().map(|e| (e.id.clone(), if e.version.is_empty() { e.name.clone() } else { format!("{} {}", e.name, e.version) })).collect();
    // Extensions whose manifest failed to load are listed by their folder name.
    for p in reg.problems() {
        if let ext::Source::Extension(id) = &p.source
            && !ext_ids.iter().any(|(i, _)| i == id)
        {
            ext_ids.push((id.clone(), id.clone()));
        }
    }
    if ext_ids.is_empty() {
        rows.push(QuickRow::Note("No extensions installed.".into()));
    }
    for (id, title) in ext_ids {
        push_source(&mut rows, &ext::Source::Extension(id), title);
    }
    rows.push(QuickRow::Header("From Other File Managers"));
    let mut any = false;
    for (src, title) in [(ext::Source::Nautilus, "Nautilus scripts"), (ext::Source::Thunar, "Thunar custom actions"), (ext::Source::Dolphin, "Dolphin service menus")] {
        if reg.actions().any(|a| a.source == src) || reg.problems().any(|p| p.source == src) {
            any = true;
            push_source(&mut rows, &src, title.into());
        }
    }
    if !any {
        rows.push(QuickRow::Note("No Nautilus scripts, Thunar actions or Dolphin service menus.".into()));
    }
    rows
}

/// An icon spec that is an image file path (not empty, a symbol or an application).
fn is_image_icon(icon: &str) -> bool {
    !icon.is_empty() && !icon.starts_with("symbol:") && !icon.starts_with("app:")
}

/// Popup label for an icon spec (the icon itself is drawn at its left).
fn icon_label(icon: &str) -> (String, Option<&'static str>) {
    let pad = "      ";
    if icon.is_empty() {
        return ("None".into(), None);
    }
    if let Some(s) = icon.strip_prefix("symbol:") {
        return (format!("{pad}Symbol: {}", pretty_symbol(s)), None);
    }
    if let Some(id) = icon.strip_prefix("app:") {
        let name = crate::appdb::get().and_then(|db| db.app(id).map(|a| a.name.clone())).unwrap_or_else(|| id.trim_end_matches(".desktop").to_string());
        return (format!("{pad}{name}"), None);
    }
    let file = std::path::Path::new(icon).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| icon.to_string());
    (format!("{pad}{file}"), None)
}

fn pretty_symbol(s: &str) -> String {
    match s {
        "chevron.left.forwardslash.chevron.right" => "Code".into(),
        "square.and.arrow.up" => "Share".into(),
        "lock.fill" => "Lock".into(),
        "doc.text" => "Document".into(),
        "music.note" => "Music".into(),
        other => {
            let mut c = other.chars();
            c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
        }
    }
}

/// Draw an action icon: a symbol tinted `color`, or an application / image file in color.
pub fn draw_action_icon(ui: &mut Ui, icon: &str, center: gfx::Point, size: f32, color: Color) {
    if let Some(s) = icon.strip_prefix("symbol:") {
        crate::chrome::symbol(ui, s, center, size, color);
    } else if let Some(f) = crate::actions::icon_file(icon) {
        let key = crate::thumbs::request_icon(&f, Some(ui.res));
        let r = rect(center.x - size * 0.5, center.y - size * 0.5, size, size);
        if ui.p.image_fit(key, r, 0.0, 1.0).is_none() {
            crate::chrome::symbol(ui, "bolt", center, size * 0.9, color.mul_alpha(0.4));
        }
    }
}

/// The Icon pop-up: none, symbols, applications (in alphabetical groups), an image file.
fn icon_menu(i: usize, cur: &str, res: &gfx::Resources) -> Vec<MenuItem<Cmd>> {
    let set = |v: String| Cmd::SetPref("action_icon", format!("{i}|{v}"));
    let mut items = vec![MenuItem::action("None", set(String::new())).checked(cur.is_empty()), MenuItem::Separator, MenuItem::Header("Symbols".into())];
    for sym in crate::actions::SYMBOLS {
        let v = format!("symbol:{sym}");
        items.push(MenuItem::action(pretty_symbol(sym), set(v.clone())).with_symbol(sym).checked(cur == v));
    }
    items.push(MenuItem::Separator);
    let apps: Vec<(String, String, std::path::PathBuf)> = crate::appdb::get().map(|db| db.applications_folder().into_iter().map(|a| (a.id, a.name, a.path)).collect()).unwrap_or_default();
    if apps.is_empty() {
        items.push(MenuItem::action("Application Icon", Cmd::SetPref("", String::new())).enabled(false));
    } else {
        // Groups of at most 20 so no menu is taller than the screen.
        let mut groups = Vec::new();
        for chunk in apps.chunks(20) {
            let first = chunk.first().map(|a| a.1.chars().next().unwrap_or('?').to_ascii_uppercase()).unwrap_or('?');
            let last = chunk.last().map(|a| a.1.chars().next().unwrap_or('?').to_ascii_uppercase()).unwrap_or('?');
            let title = if first == last { format!("{first}") } else { format!("{first} – {last}") };
            let sub = chunk
                .iter()
                .map(|(id, name, path)| {
                    let v = format!("app:{id}");
                    MenuItem::action(name.clone(), set(v.clone())).with_image(crate::thumbs::request_icon(path, Some(res))).with_symbol("applications").checked(cur == v)
                })
                .collect();
            groups.push(MenuItem::Submenu { title, symbol: None, enabled: true, items: sub });
        }
        items.push(MenuItem::Submenu { title: "Application Icon".into(), symbol: Some("applications"), enabled: true, items: groups });
    }
    let file_v = if is_image_icon(cur) { cur.to_string() } else { "~/".into() };
    items.push(MenuItem::action("Image File…", set(file_v)).with_symbol("photo").checked(is_image_icon(cur)));
    items
}

impl Default for SettingsWin {
    fn default() -> Self {
        Self::new()
    }
}

static CAPABILITIES: std::sync::OnceLock<String> = std::sync::OnceLock::new();

pub fn probe_capabilities(waker: platform::Waker) {
    if CAPABILITIES.get().is_some() { return; }
    let _ = std::thread::Builder::new().name("settings-tools".into()).spawn(move || {
        let mut missing = Vec::new();
        if !elevate::available() { missing.push("Authentication needs polkit and the Finder helper."); }
        if desktop::xdg::find_executable("gio").is_none() { missing.push("Servers and phones need GIO and GVfs."); }
        if desktop::xdg::find_executable("git").is_none() { missing.push("File status badges need Git."); }
        let _ = CAPABILITIES.set(missing.join("\n"));
        waker.send(crate::browser::AppMsg::SettingsTools);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_prefs_apply() {
        let mut s = Settings::default();
        assert!(apply_pref(&mut s, "search_scope", "mac"));
        assert_eq!(s.general.search_scope, "mac");
        assert!(apply_pref(&mut s, "new_window_target", "desktop"));
        assert_eq!(s.general.new_window_target, "desktop");
        assert!(!apply_pref(&mut s, "nope", "x"));
    }
}
