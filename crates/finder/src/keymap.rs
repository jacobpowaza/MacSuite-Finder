//! One command catalog for key dispatch, menu hints, palette and the Keyboard editor.
//! Overrides replace every alias of a command. An empty string explicitly unbinds it.
use crate::{
    commands::Cmd,
    model::{SortKey, ViewMode},
    prefs,
};
use platform::Key;
use std::{cell::RefCell, collections::BTreeMap};
use ui::{
    KeyPress,
    menu::{MenuItem, Shortcut},
};

pub struct Entry {
    pub group: &'static str,
    pub id: &'static str,
    pub title: &'static str,
    pub cmd: Cmd,
    defaults: &'static str,
}

impl Entry {
    fn available(&self, airdrop: bool) -> bool {
        airdrop || !matches!(self.id, "go-airdrop" | "share-airdrop")
    }
}

macro_rules! catalog {
    ($($group:literal { $($id:literal, $title:literal, $cmd:expr, $keys:literal;)* })*) => {
        pub const COMMANDS: &[Entry] = &[$($(Entry {group:$group, id:$id,title:$title,cmd:$cmd,defaults:$keys},)*)*];
    }
}
use Cmd::*;
catalog! {
"File" {
"new-window","New Window",NewWindow,"Cmd+N";
"new-tab","New Tab",NewTab,"Cmd+T";
"close-tab","Close Tab or Window",CloseTab,"Cmd+W";
"new-folder","New Folder",NewFolder,"Cmd+Shift+N";
"new-selection","New Folder with Selection",NewFolderWithSelection,"";
"open","Open",Open,"Cmd+O|Cmd+Down";
"open-tab","Open in New Tab",OpenInNewTab,"";
"open-window","Open in New Window",OpenInNewWindow,"";
"rename","Rename",Rename,"Return";
"get-info","Get Info",GetInfo,"Cmd+I";
"disk-usage","Show Disk Usage",ShowDiskUsage,"Cmd+Alt+U";
"quick-look","Quick Look",QuickLook,"Space|Cmd+Y";
"duplicate","Duplicate",Duplicate,"Cmd+D";
"make-alias","Make Alias",MakeAlias,"Cmd+L";
"add-sidebar","Add to Sidebar",AddToSidebar,"Ctrl+Super+T";
"compress","Compress",Compress,"";
"expand-archive","Expand",ExpandArchive,"";
"extract-archive","Extract",ExtractArchive,"";
"share-airdrop","Share via AirDrop…",Share(crate::commands::ShareTarget::AirDrop),"";
"tags","Tags…",EditTags,"";
"trash","Move to Trash",MoveToTrash,"Cmd+Backspace|Cmd+Delete";
"put-back","Put Back",PutBack,"";
"delete-now","Delete Immediately…",DeleteImmediately,"Cmd+Alt+Backspace|Cmd+Alt+Delete";
"empty-trash","Empty Trash…",EmptyTrash,"Cmd+Shift+Backspace|Cmd+Shift+Delete";
}
"Edit" {
"undo","Undo",Undo,"Cmd+Z";
"redo","Redo",Redo,"Cmd+Shift+Z";
"copy","Copy",Copy,"Cmd+C";
"copy-path","Copy as Pathname",CopyAsPathname,"Cmd+Alt+C";
"cut","Cut",Cut,"Cmd+X";
"paste","Paste",Paste,"Cmd+V";
"paste-move","Move Item Here",PasteMove,"Cmd+Alt+V";
"select-all","Select All",SelectAll,"Cmd+A";
"find","Find",Find,"Cmd+F";
"copy-pane","Copy to Other Pane",CopyToOtherPane,"";
"move-pane","Move to Other Pane",MoveToOtherPane,"";
}
"View" {
"view-icons","View as Icons",SetView(ViewMode::Icons),"Cmd+1";
"view-list","View as List",SetView(ViewMode::List),"Cmd+2";
"view-columns","View as Columns",SetView(ViewMode::Columns),"Cmd+3";
"view-gallery","View as Gallery",SetView(ViewMode::Gallery),"Cmd+4";
"sort-name","Sort by Name",SortBy(Some(SortKey::Name)),"";
"sort-modified","Sort by Date Modified",SortBy(Some(SortKey::DateModified)),"";
"sort-kind","Sort by Kind",SortBy(Some(SortKey::Kind)),"";
"sort-size","Sort by Size",SortBy(Some(SortKey::Size)),"";
"split","Show Split View",ToggleSplit,"Cmd+Alt+S|F3";
"focus-pane","Focus Other Pane",FocusOtherPane,"F6";
"focus-left","Focus Left Pane",FocusLeft,"Cmd+Alt+Left";
"focus-right","Focus Right Pane",FocusRight,"Cmd+Alt+Right";
"filter","Filter Items",FilterItems,"Cmd+Alt+F";
"toggle-terminal","Show Terminal",ToggleTerminal,"Ctrl+`";
"toggle-path-bar","Show or Hide Path Bar",TogglePathBar,"Cmd+Alt+P";
"toggle-status-bar","Show or Hide Status Bar",ToggleStatusBar,"Cmd+/";
"toggle-tab-bar","Show or Hide Tab Bar",ToggleTabBar,"Cmd+Shift+T";
"toggle-hidden","Show or Hide Hidden Files",ToggleHidden,"Cmd+Shift+.";
"view-options","Show View Options",ShowViewOptions,"Cmd+J";
}
"Go" {
"back","Back",Back,"Cmd+[";
"forward","Forward",Forward,"Cmd+]";
"enclosing","Enclosing Folder",Enclosing,"Cmd+Up";
"reveal","Show in Enclosing Folder",ShowInEnclosingFolder,"";
"go-home","Home",GoPlace("home"),"Cmd+Shift+H";
"go-computer","Computer",GoPlace("computer"),"Cmd+Shift+C";
"go-desktop","Desktop",GoPlace("desktop"),"Cmd+Shift+D";
"go-documents","Documents",GoPlace("documents"),"Cmd+Shift+O";
"go-downloads","Downloads",GoPlace("downloads"),"Cmd+Alt+L";
"go-applications","Applications",GoPlace("applications"),"Cmd+Shift+A";
"go-recents","Recents",GoPlace("recents"),"Cmd+Shift+F";
"go-airdrop","AirDrop",OpenAirDrop,"Cmd+Shift+R";
"go-network","Network",GoPlace("network"),"Cmd+Shift+K";
"go-to-folder","Go to Folder…",GoToFolder,"Cmd+Shift+G";
"connect-to-server","Connect to Server…",ConnectToServer,"Cmd+Alt+K";
"terminal","Open Terminal Here",OpenTerminalHere,"";
}
"Window" {
"next-tab","Next Tab",NextTab,"Cmd+Tab|Cmd+Shift+]";
"prev-tab","Previous Tab",PreviousTab,"Cmd+Shift+Tab|Cmd+Shift+[";
"merge-windows","Merge All Windows",MergeAllWindows,"";
"palette","Command Palette",Palette,"Cmd+K|Cmd+Shift+P";
"settings","Settings…",ShowSettings,"Cmd+,";
"check-updates","Check for Updates…",CheckForUpdates,"";
"quit","Quit Finder",Quit,"Cmd+Q";
}
}

fn chord(k: &KeyPress) -> Option<String> {
    let key = match k.key {
        Key::Char(c) => match c {
            '>' => ".",
            '<' => ",",
            '{' => "[",
            '}' => "]",
            '~' => "`",
            _ => return Some(format!("{}{}", modifiers(k), c.to_ascii_uppercase())),
        }
        .into(),
        Key::Enter => "Return".into(),
        Key::F(n) => format!("F{n}"),
        Key::Unknown(_) | Key::Shift | Key::Control | Key::Alt | Key::Super | Key::CapsLock => {
            return None;
        }
        _ => format!("{:?}", k.key),
    };
    Some(modifiers(k) + &key)
}

fn modifiers(k: &KeyPress) -> String {
    let m = k.mods;
    let mut s = String::new();
    for (on, label) in [
        (m.ctrl, "Ctrl+"),
        (m.logo, "Super+"),
        (m.alt, "Alt+"),
        (m.shift, "Shift+"),
    ] {
        if on {
            s.push_str(label);
        }
    }
    s
}

/// Split a chord string ("Cmd+Shift+." / "Ctrl++") into its modifier tokens and its key.
fn split_chord(chord: &str) -> (Vec<&str>, &str) {
    let (mods, key) = if let Some(rest) = chord.strip_suffix("++") {
        (rest, "+")
    } else {
        match chord.rfind('+') {
            Some(i) => (&chord[..i], &chord[i + 1..]),
            None => ("", chord),
        }
    };
    (mods.split('+').filter(|m| !m.is_empty()).collect(), key)
}

/// A chord in the form `chord()` produces, from a stored or default one. `Cmd` is the user's
/// command modifier (`general.command_key`) and `Control` the other one of Ctrl/Super (the
/// macOS ⌃ role), so ⌃⌘T is Ctrl+Super+T with either setting. Literal `Ctrl`/`Super` stay as
/// they are (defaults such as Ctrl+` that the spec fixes).
fn render(chord: &str, super_cmd: bool) -> String {
    if chord.is_empty() {
        return String::new();
    }
    let (mods, key) = split_chord(chord);
    let (mut ctrl, mut logo, mut alt, mut shift) = (false, false, false, false);
    for m in mods {
        match m {
            "Cmd" => *(if super_cmd { &mut logo } else { &mut ctrl }) = true,
            "Control" => *(if super_cmd { &mut ctrl } else { &mut logo }) = true,
            "Ctrl" => ctrl = true,
            "Super" => logo = true,
            "Alt" => alt = true,
            "Shift" => shift = true,
            _ => {}
        }
    }
    let mut s = String::new();
    for (on, label) in [(ctrl, "Ctrl+"), (logo, "Super+"), (alt, "Alt+"), (shift, "Shift+")] {
        if on {
            s.push_str(label);
        }
    }
    s + key
}

/// The modifier-neutral form an override is stored in (see `render`): a shortcut recorded as
/// Ctrl+Shift+X while Ctrl is the command key is kept as Cmd+Shift+X, so it follows a later
/// change of the command key.
fn neutral(chord: &str, super_cmd: bool) -> String {
    if chord.is_empty() {
        return String::new();
    }
    let (mods, key) = split_chord(chord);
    let mut out: Vec<&str> = mods
        .into_iter()
        .map(|m| match (m, super_cmd) {
            ("Ctrl", false) | ("Super", true) => "Cmd",
            ("Super", false) | ("Ctrl", true) => "Control",
            (m, _) => m,
        })
        .collect();
    out.push(key);
    out.join("+")
}

#[derive(Default)]
struct Bindings {
    /// Command id → `|`-separated chords in the neutral form (`neutral`).
    overrides: BTreeMap<String, String>,
    by_key: BTreeMap<String, usize>,
    labels: Vec<String>,
    /// Super is the command modifier (`general.command_key = "super"`).
    super_cmd: bool,
    airdrop: bool,
}
impl Bindings {
    fn rebuild(&mut self, command: &str) {
        self.by_key.clear();
        self.labels.clear();
        self.labels.resize(COMMANDS.len(), String::new());
        self.super_cmd = command == "super";
        let mut entries: Vec<_> = COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.available(self.airdrop))
            .collect();
        // Saved shortcuts take precedence over defaults. Commands that are always available
        // also keep their saved chords when AirDrop later becomes available.
        entries.sort_by_key(|(_, entry)| {
            (!self.overrides.contains_key(entry.id), !entry.available(false))
        });
        for (index, entry) in entries {
            let keys = self.overrides.get(entry.id).map(String::as_str).unwrap_or(entry.defaults);
            let mut labels = Vec::new();
            for key in keys.split('|').filter(|s| !s.is_empty()).map(|k| render(k, self.super_cmd)) {
                if let std::collections::btree_map::Entry::Vacant(v) = self.by_key.entry(key.clone()) {
                    v.insert(index);
                    labels.push(key);
                }
            }
            self.labels[index] = labels.join(" / ");
        }
    }
    /// Bind a recorded chord (as `chord()` spells it; empty unbinds) to command `index`.
    fn set(&mut self, index: usize, key: String, command: &str) -> Result<(), String> {
        if let Some(&other) = self.by_key.get(&key)
            && other != index
        {
            return Err(format!("Already used by “{}”.", COMMANDS[other].title));
        }
        let stored = neutral(&key, command == "super");
        self.overrides.insert(COMMANDS[index].id.into(), stored);
        self.rebuild(command);
        Ok(())
    }
}

thread_local! {static MAP: RefCell<Bindings> = RefCell::default();}
pub fn init(command: &str) {
    let overrides: BTreeMap<String, String> = prefs::config_dir()
        .and_then(|d| std::fs::read_to_string(d.join("shortcuts.toml")).ok())
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default();
    // Overrides written before the neutral form were literal chords recorded under the
    // current command key: read them as relative to it from now on.
    let overrides: BTreeMap<String, String> = overrides
        .into_iter()
        .map(|(id, keys)| {
            let keys = keys.split('|').map(|k| neutral(k, command == "super")).collect::<Vec<_>>().join("|");
            (id, keys)
        })
        .collect();
    let mut bindings = Bindings {
        overrides,
        airdrop: crate::airdrop::installed(),
        ..Default::default()
    };
    bindings.rebuild(command);
    MAP.set(bindings);
}

/// Detection runs on the desktop indexer. Update bindings when it finishes without
/// reloading or discarding any shortcut edits made since startup.
pub fn refresh_airdrop(command: &str) {
    MAP.with_borrow_mut(|m| {
        m.airdrop = crate::airdrop::installed();
        m.rebuild(command);
    });
}

/// The user's command modifier (⌘: Ctrl, or Super with `general.command_key = "super"`) is
/// held. Every hard-wired command chord outside the keymap table (Quick Look, Get Info,
/// alerts, Disk Usage, ⌘-click) asks this instead of reading `mods.ctrl`.
pub fn is_command(m: &platform::Modifiers) -> bool {
    MAP.with_borrow(|b| if b.super_cmd { m.logo } else { m.ctrl })
}

/// `k` is ⌘ plus the letter `c` (no Shift, Alt or the other of Ctrl/Super).
pub fn command_chord(k: &KeyPress, c: char) -> bool {
    let m = k.mods;
    let other = MAP.with_borrow(|b| if b.super_cmd { m.ctrl } else { m.logo });
    matches!(k.key, Key::Char(x) if x.eq_ignore_ascii_case(&c)) && is_command(&m) && !other && !m.alt && !m.shift
}
pub fn lookup(k: &KeyPress) -> Option<Cmd> {
    let code = chord(k)?;
    MAP.with_borrow(|m| m.by_key.get(&code).map(|i| COMMANDS[*i].cmd.clone()))
}
pub fn matches(k: &KeyPress, cmd: &Cmd) -> bool {
    lookup(k).as_ref() == Some(cmd)
}

pub fn annotate_menu(items: &mut [MenuItem<Cmd>]) {
    for item in items {
        match item {
            MenuItem::Submenu { items, .. } => annotate_menu(items),
            MenuItem::Action { cmd, shortcut, .. } => {
                if let Some(i) = COMMANDS.iter().position(|c| c.cmd == *cmd) {
                    *shortcut = hint(i).map(Shortcut);
                }
            }
            _ => {}
        }
    }
}
fn hint(i: usize) -> Option<String> {
    MAP.with_borrow(|m| {
        m.labels
            .get(i)?
            .split(" / ")
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    })
}
pub fn annotate_palette(items: &mut Vec<search::PaletteItem>) {
    for (i, c) in COMMANDS.iter().enumerate() {
        if let Some(item) = items.iter_mut().find(|it| it.id == c.id) {
            item.detail = hint(i);
        } else if !matches!(
            c.cmd,
            FocusOtherPane
                | FocusLeft
                | FocusRight
                | CopyToOtherPane
                | MoveToOtherPane
                | ExtractArchive
                | ExpandArchive
                | Palette
                | Rename
        ) {
            let mut item = search::PaletteItem::action(c.id, c.title, &[]);
            item.detail = hint(i);
            items.push(item);
        }
    }
}

pub struct Editor {
    search: ui::TextEdit,
    recording: Option<usize>,
    scroll: ui::Scroller,
    error: String,
}
impl Editor {
    pub fn new() -> Self {
        Self {
            search: ui::TextEdit::new(""),
            recording: None,
            scroll: ui::Scroller::new(),
            error: String::new(),
        }
    }
    fn save(&mut self) {
        let result = MAP.with_borrow(|m| {
            let path = prefs::config_dir()
                .ok_or("No configuration directory.")?
                .join("shortcuts.toml");
            let data = toml::to_string(&m.overrides).map_err(|_| "Couldn’t encode shortcuts.")?;
            prefs::write_atomic(&path, data.as_bytes()).map_err(|_| "Couldn’t save shortcuts.")
        });
        self.error = result.err().unwrap_or("").into();
    }
    pub fn draw(&mut self, ui: &mut ui::Ui, general: &mut prefs::General) -> bool {
        use crate::widgets;
        use gfx::{FontSpec, Size, TextOpts, Truncate, pt, rect};
        use ui::{Id, Sense};
        let t = ui.theme.clone();
        let id = Id::new("keyboard");
        let mut changed = false;
        let field = rect(20., 96., 337., 25.);
        if ui.input.pressed.iter().any(|(_, pos)| field.contains(*pos)) {
            self.recording = None;
            self.error.clear();
        }
        if let Some(index) = self.recording {
            for k in &ui.input.keys {
                if k.repeat {
                    continue;
                }
                if k.key == Key::Escape {
                    self.recording = None;
                    self.error.clear();
                    break;
                }
                let Some(mut key) = chord(k) else { continue };
                if k.key == Key::Backspace && k.mods.none() {
                    key.clear();
                }
                if matches!(k.key, Key::Char(_)) && !k.mods.ctrl && !k.mods.logo && !k.mods.alt {
                    self.error = "Include Control, Super or Alt with a letter.".into();
                    break;
                }
                match MAP.with_borrow_mut(|m| m.set(index, key, &general.command_key)) {
                    Ok(()) => {
                        self.recording = None;
                        self.save();
                    }
                    Err(msg) => self.error = msg,
                }
                break;
            }
        } else if self.search.handle_keys(ui).changed {
            self.scroll.scroll_to_y(0., false);
        }
        widgets::text_field(
            ui,
            id.with("search"),
            field,
            &mut self.search,
            self.recording.is_none(),
            "Search commands",
        );
        let query = self.search.text.trim().to_lowercase();
        let table = rect(20., 134., 337., 310.);
        let mut rows = Vec::new();
        let mut group = "";
        let airdrop = MAP.with_borrow(|m| m.airdrop);
        for (i, c) in COMMANDS.iter().enumerate() {
            if !c.available(airdrop) {
                continue;
            }
            if !query.is_empty()
                && !c.title.to_lowercase().contains(&query)
                && !c.group.to_lowercase().contains(&query)
            {
                continue;
            }
            if group != c.group {
                group = c.group;
                rows.push((group, None));
            }
            rows.push((c.title, Some(i)));
        }
        ui.fill_bordered(table, 7., t.text_field_bg, t.separator, 1.);
        self.scroll.update(
            ui,
            id.with("scroll"),
            table,
            Size::new(table.w, rows.len() as f32 * 26. + 4.),
        );
        ui.push_clip(table.inset(1.), 6.);
        if rows.is_empty() {
            widgets::section_label(ui, 34., 145., "No matching commands");
        }
        for (j, (title, index)) in rows.into_iter().enumerate() {
            let y = table.y + 2. + j as f32 * 26. - self.scroll.offset().y;
            if y + 26. < table.y || y > table.bottom() {
                continue;
            }
            let row = rect(table.x + 2., y, table.w - 4., 26.);
            let mut width = table.w - 28.;
            let mut color = t.secondary;
            if let Some(i) = index {
                color = t.label;
                let active = self.recording == Some(i);
                // The primary shortcut, and "+N" for its aliases (all of them are listed in
                // the palette and menus show the primary one).
                let (label, extra) = if active {
                    ("Type shortcut…".to_string(), 0)
                } else {
                    MAP.with_borrow(|m| {
                        let mut parts = m.labels[i].split(" / ");
                        let first = parts.next().unwrap_or("").to_string();
                        (first, parts.count())
                    })
                };
                let label = if label.is_empty() { "—" } else { &label };
                let key = ui.layout(
                    label,
                    FontSpec::regular(11.),
                    TextOpts::single_line(150., Truncate::End),
                );
                let badge = (extra > 0).then(|| {
                    ui.layout(&format!("+{extra}"), FontSpec::regular(10.), TextOpts::unbounded())
                });
                let badge_w = badge.as_ref().map_or(0., |b| b.width + 10.);
                let w = (key.width + 14.).max(46.);
                width -= w + badge_w;
                let pill = rect(row.right() - 8. - w, y + 3., w, 20.);
                if let Some(b) = &badge {
                    let br = rect(pill.x - badge_w, y + 6., badge_w - 4., 14.);
                    ui.fill(br, 7., t.control_fill);
                    ui.text(b, pt(br.center().x - b.width * 0.5, br.center().y - b.height * 0.5), t.secondary);
                }
                let res = ui.interact(id.with(i), row, Sense::CLICK);
                if res.clicked {
                    self.recording = Some(i);
                    self.error.clear();
                }
                if active || res.hovered {
                    ui.fill(pill, 5., t.accent.with_alpha(0.15));
                }
                ui.text(
                    &key,
                    pt(
                        pill.center().x - key.width * 0.5,
                        pill.center().y - key.height * 0.5,
                    ),
                    if active { t.accent } else { t.secondary },
                );
            } else {
                ui.fill(row, 3., t.control_fill);
            }
            let text = ui.layout(
                title,
                if index.is_some() {
                    FontSpec::regular(12.)
                } else {
                    FontSpec::bold(11.)
                },
                TextOpts::single_line(width, Truncate::End),
            );
            ui.text(
                &text,
                pt(row.x + 8., row.center().y - text.height * 0.5),
                color,
            );
        }
        ui.pop_clip();
        self.scroll.scrollbars(ui, id.with("scroll"), (0., 0.));
        if self.error.is_empty() {
            widgets::help_text(
                ui,
                22.,
                452.,
                335.,
                "Click a command to record a shortcut. Backspace clears it and Escape cancels.",
            );
        } else {
            let text = ui.layout(
                &self.error,
                FontSpec::regular(12.),
                TextOpts::single_line(335., Truncate::End),
            );
            ui.text(&text, pt(22., 454.), t.tag_colors()[0]);
        }
        if widgets::checkbox(
            ui,
            id.with("vim"),
            20.,
            493.,
            "Vim-style navigation",
            general.vim,
            true,
        ) {
            general.vim = !general.vim;
            changed = true;
        }
        if widgets::checkbox(
            ui,
            id.with("super"),
            20.,
            521.,
            "Use Super as Command",
            general.command_key == "super",
            true,
        ) {
            general.command_key = if general.command_key == "super" {
                "ctrl"
            } else {
                "super"
            }
            .into();
            MAP.with_borrow_mut(|m| m.rebuild(&general.command_key));
            changed = true;
        }
        if widgets::button(
            ui,
            id.with("restore"),
            rect(231., 550., 127., 24.),
            "Restore Defaults",
            false,
            true,
        ) {
            MAP.with_borrow_mut(|m| {
                m.overrides.clear();
                m.rebuild(&general.command_key);
            });
            self.recording = None;
            self.save();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn all_defaults_are_distinct() {
        for command in ["super", "ctrl"] {
            let mut map = Bindings { airdrop: true, ..Default::default() };
            map.rebuild(command);
            let count = COMMANDS
                .iter()
                .flat_map(|c| c.defaults.split('|'))
                .filter(|k| !k.is_empty())
                .count();
            assert_eq!(map.by_key.len(), count);
            let ids = COMMANDS
                .iter()
                .map(|c| c.id)
                .collect::<std::collections::HashSet<_>>();
            assert_eq!(ids.len(), COMMANDS.len());
        }
    }
    #[test]
    fn unavailable_airdrop_releases_shortcuts_and_keeps_saved_overrides() {
        let mut map = Bindings::default();
        let go = COMMANDS.iter().position(|c| c.id == "go-airdrop").unwrap();
        let share = COMMANDS.iter().position(|c| c.id == "share-airdrop").unwrap();
        map.overrides.insert("share-airdrop".into(), "Cmd+Shift+Y".into());
        map.rebuild("ctrl");
        assert!(!map.by_key.contains_key("Ctrl+Shift+R"));
        assert!(!map.by_key.contains_key("Ctrl+Shift+Y"));
        assert!(map.labels[go].is_empty() && map.labels[share].is_empty());
        let rename = COMMANDS.iter().position(|c| c.id == "rename").unwrap();
        map.set(rename, "Ctrl+Shift+R".into(), "ctrl").unwrap();
        map.airdrop = true;
        map.rebuild("ctrl");
        assert_eq!(map.by_key["Ctrl+Shift+R"], rename);
        assert_eq!(map.by_key["Ctrl+Shift+Y"], share);
        assert!(COMMANDS[go].available(true) && COMMANDS[share].available(true));
        assert!(!COMMANDS[go].available(false) && !COMMANDS[share].available(false));
    }
    #[test]
    fn overrides_follow_the_command_key() {
        let mut map = Bindings::default();
        map.rebuild("ctrl");
        let i = map.by_key["Ctrl+Shift+N"];
        map.set(i, "Ctrl+Shift+Y".into(), "ctrl").unwrap();
        assert_eq!(map.overrides["new-folder"], "Cmd+Shift+Y");
        map.rebuild("super");
        assert_eq!(map.by_key.get("Super+Shift+Y"), Some(&i));
        assert!(!map.by_key.contains_key("Ctrl+Shift+Y"));
        // ⌃⌘T keeps both modifiers whichever one is ⌘.
        let j = map.by_key["Super+Shift+Y"];
        map.set(j, "Ctrl+Super+Y".into(), "super").unwrap();
        map.rebuild("ctrl");
        assert_eq!(map.by_key.get("Ctrl+Super+Y"), Some(&j));
        // Defaults: ⌘ follows, literal Ctrl (Ctrl+`) doesn't.
        assert!(map.by_key.contains_key("Ctrl+`"));
        map.rebuild("super");
        assert!(map.by_key.contains_key("Ctrl+`") && map.by_key.contains_key("Super+Alt+S") && map.by_key.contains_key("Ctrl+Super+T"));
    }
    #[test]
    fn chords_render_in_lookup_order() {
        assert_eq!(render("Shift+Cmd+.", false), "Ctrl+Shift+.");
        assert_eq!(render("Cmd+Control+T", true), "Ctrl+Super+T");
        assert_eq!(render("Ctrl++", true), "Ctrl++");
        assert_eq!(neutral("Ctrl+Alt+Backspace", false), "Cmd+Alt+Backspace");
        assert_eq!(neutral("Cmd+Alt+Backspace", true), "Cmd+Alt+Backspace");
        assert_eq!(neutral("F3", true), "F3");
    }
    #[test]
    fn conflict_and_clear_cover_secondary_shortcuts() {
        let mut map = Bindings::default();
        map.rebuild("ctrl");
        let i = map.by_key["F3"];
        assert!(
            map.set(i, "Ctrl+C".into(), "ctrl")
                .unwrap_err()
                .contains("Copy")
        );
        map.set(i, String::new(), "ctrl").unwrap();
        assert!(!map.by_key.contains_key("F3") && !map.by_key.contains_key("Ctrl+Alt+S"));
    }
}
