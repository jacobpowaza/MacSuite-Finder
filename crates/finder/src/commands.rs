//! Finder commands and the menus that invoke them (context menus, the Action "…" pull-down,
//! the Group/Sort pull-down).

use gfx::Rect;
use platform::Gravity;
use ui::menu::MenuItem;

use crate::model::{SortKey, ViewMode};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ShareTarget {
    AirDrop,
    Mail,
    Clipboard,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cmd {
    Back, Forward, Enclosing, CloseTab, NextTab, PreviousTab, ToggleTabBar, TogglePathBar, ToggleStatusBar,
    Undo, Redo, PasteMove, Find, Palette, FocusLeft, FocusRight, Quit,
    Open,
    OpenInNewTab,
    OpenInNewWindow,
    OpenWith(String),
    MoveToTrash,
    GetInfo,
    Rename,
    Compress,
    ExtractArchive,
    ExpandArchive,
    RenameOption(usize, usize),
    Duplicate,
    MakeAlias,
    QuickLook,
    Copy,
    Cut,
    Paste,
    NewFolder,
    NewFolderWithSelection,
    ToggleTag(usize),
    EditTags,
    ShowInEnclosingFolder,
    Share(ShareTarget),
    OpenAirDrop,
    /// Add the selected folder (or the current one) to the sidebar's Favorites.
    AddToSidebar,
    /// Sidebar context menu ▸ Remove from Sidebar.
    RemoveFromSidebar,
    CopyAsPathname,
    ShowViewOptions,
    ToggleSplit,
    FocusOtherPane,
    FilterItems,
    CopyToOtherPane,
    MoveToOtherPane,
    /// Settings window (⌘,).
    ShowSettings,
    /// Finder ▸ Check for Updates…
    CheckForUpdates,
    /// Run a Quick Action by its `ext` id (Settings ▸ Actions, extensions, other file managers).
    QuickAction(String),
    /// Get Info ▸ Sharing & Permissions (padlock open): new owner / group (uid / gid).
    InfoOwner(u32),
    InfoGroup(u32),
    /// Window ▸ Merge All Windows.
    MergeAllWindows,
    /// Go ▸ Go to Folder… (⇧⌘G).
    GoToFolder,
    /// Go ▸ Connect to Server…
    ConnectToServer,
    ForgetServer(String),
    /// Go ▸ a standard place ("home", "desktop", "documents", "downloads", "applications",
    /// "recents", "network", "computer").
    GoPlace(&'static str),
    /// A Settings pop-up choice: (setting, value).
    SetPref(&'static str, String),
    /// Icon view label size (View Options ▸ Text size).
    TextSize(u8),
    SetView(ViewMode),
    SortBy(Option<SortKey>),
    GroupBy(Option<SortKey>),
    PutBack,
    EmptyTrash,
    DeleteImmediately,
    SelectAll,
    ToggleHidden,
    OpenTerminalHere,
    ToggleTerminal,
    NewWindow,
    NewTab,
    /// Sidebar item: 0 open, 1 new window, 2 new tab.
    SidebarOpen(u8),
    SidebarEject,
    /// Search options: match mode index, toggles (0 case, 1 whole word, 2 hidden).
    SearchMode(u8),
    SearchToggle(u8),
    SidebarInfo,
    /// Open/Save panel: choose filter `n`.
    SetFilter(usize),
    /// Open/Save panel: set choice `n` to a value.
    SetChoice(usize, String),
    /// File ▸ Show Disk Usage (the selected folder, else the current one).
    ShowDiskUsage,
    /// Disk Usage list ▸ Show in Enclosing Folder / Move to Trash (the item the menu is for).
    UsageReveal,
    UsageTrash,
}

/// A menu the browser asks the app to show.
pub struct MenuRequest {
    pub items: Vec<MenuItem<Cmd>>,
    /// Anchor in window coordinates.
    pub anchor: Rect,
    pub gravity: Gravity,
    pub min_width: f32,
}

pub struct SelectionInfo {
    pub count: usize,
    pub single_name: Option<String>,
    pub all_dirs: bool,
    pub any_dir: bool,
    pub in_trash: bool,
    /// The window shows search results (items live in different folders).
    pub in_search: bool,
    pub can_share: bool,
    pub tag_state: Vec<u8>,
    pub open_with: Vec<(String, String)>,
}

fn tag_cmd(i: usize) -> Cmd {
    Cmd::ToggleTag(i)
}

/// Context menu for one or more selected items (Finder's item menu).
pub fn item_menu(info: &SelectionInfo, tag_colors: Vec<gfx::Color>) -> Vec<MenuItem<Cmd>> {
    let n = info.count;
    let mut v = Vec::new();
    v.push(MenuItem::action("Open", Cmd::Open));
    if info.any_dir {
        v.push(MenuItem::action("Open in New Tab", Cmd::OpenInNewTab));
    }
    if info.in_search && n == 1 {
        v.push(MenuItem::action("Show in Enclosing Folder", Cmd::ShowInEnclosingFolder));
    }
    if !info.all_dirs && !info.open_with.is_empty() {
        let mut sub: Vec<MenuItem<Cmd>> = Vec::new();
        for (i, (id, name)) in info.open_with.iter().enumerate() {
            let title = if i == 0 { format!("{name} (default)") } else { name.clone() };
            sub.push(MenuItem::action(title, Cmd::OpenWith(id.clone())));
            if i == 0 && info.open_with.len() > 1 {
                sub.push(MenuItem::Separator);
            }
        }
        v.push(MenuItem::Submenu { title: "Open With".into(), symbol: None, enabled: true, items: sub });
    }
    v.push(MenuItem::Separator);
    if info.in_trash {
        v.push(MenuItem::action("Put Back", Cmd::PutBack));
        v.push(MenuItem::action("Delete Immediately…", Cmd::DeleteImmediately));
    } else {
        v.push(MenuItem::action("Move to Trash", Cmd::MoveToTrash).with_symbol("trash"));
    }
    v.push(MenuItem::Separator);
    v.push(MenuItem::action("Get Info", Cmd::GetInfo).with_symbol("info.circle"));
    if n > 0 && !info.in_trash {
        let title = if n == 1 { "Rename".into() } else { format!("Rename {n} Items…") };
        v.push(MenuItem::action(title, Cmd::Rename).with_symbol("pencil"));
    }
    if !info.in_trash {
        let title = match (&info.single_name, n) {
            (Some(name), 1) => format!("Compress “{name}”"),
            _ => format!("Compress {n} Items"),
        };
        v.push(MenuItem::action(title, Cmd::Compress).with_symbol("archivebox"));
        v.push(MenuItem::action("Duplicate", Cmd::Duplicate).with_symbol("square.on.square"));
        v.push(MenuItem::action("Make Alias", Cmd::MakeAlias).with_symbol("link"));
    }
    let ql = match (&info.single_name, n) {
        (Some(name), 1) => format!("Quick Look “{name}”"),
        _ => format!("Quick Look {n} Items"),
    };
    v.push(MenuItem::action(ql, Cmd::QuickLook).with_symbol("eye"));
    v.push(MenuItem::Separator);
    v.push(MenuItem::action(if n == 1 { "Copy".to_string() } else { format!("Copy {n} Items") }, Cmd::Copy).with_symbol("doc.on.doc"));
    v.push(MenuItem::action("Copy as Pathname", Cmd::CopyAsPathname));
    if n > 1 {
        v.push(MenuItem::action(format!("New Folder with Selection ({n} Items)"), Cmd::NewFolderWithSelection));
    }
    v.push(MenuItem::Separator);
    if info.can_share {
        v.push(MenuItem::Submenu {
            title: "Share".into(),
            symbol: Some("square.and.arrow.up"),
            enabled: true,
            items: share_menu(info),
        });
        v.push(MenuItem::Separator);
    }
    v.push(MenuItem::Tags { colors: tag_colors, state: info.tag_state.clone(), cmd: tag_cmd });
    v.push(MenuItem::action("Tags…", Cmd::EditTags).with_symbol("tag"));
    if info.any_dir && n == 1 {
        v.push(MenuItem::Separator);
        if !info.in_trash {
            v.push(MenuItem::action("Add to Sidebar", Cmd::AddToSidebar).with_symbol("sidebar.left"));
        }
        v.push(MenuItem::action("New Terminal at Folder", Cmd::OpenTerminalHere).with_symbol("terminal"));
    }
    v
}

/// Shared by the toolbar pull-down, Action and the item context menu.
pub fn share_menu(info: &SelectionInfo) -> Vec<MenuItem<Cmd>> {
    let count = info.count;
    let title = info.single_name.clone().unwrap_or_else(|| format!("{count} selected items"));
    let (detail, symbol) = if count > 1 {
        ("Multiple items", "doc.on.doc")
    } else if info.all_dirs {
        ("Folder", "folder")
    } else {
        ("File", "doc")
    };
    let mut v = vec![
        MenuItem::SelectionPreview { title, detail: detail.into(), symbol },
        MenuItem::Separator,
    ];
    if crate::airdrop::installed() {
        v.push(MenuItem::action("AirDrop", Cmd::Share(ShareTarget::AirDrop)).with_symbol("airdrop"));
    }
    if crate::launch::mail_available() {
        v.push(MenuItem::action("Mail", Cmd::Share(ShareTarget::Mail)).with_symbol("envelope"));
    }
    if v.len() > 2 { v.push(MenuItem::Separator); }
    let title = if count == 1 { "Copy".to_string() } else { format!("Copy {count} Items") };
    v.push(MenuItem::action(title, Cmd::Share(ShareTarget::Clipboard)).with_symbol("doc.on.doc"));
    v
}

/// Context menu for the folder background.
pub fn background_menu(view: ViewMode, can_paste: bool, paste_count: usize, in_trash: bool, group: Option<SortKey>, sort: SortKey) -> Vec<MenuItem<Cmd>> {
    let mut v = Vec::new();
    if in_trash {
        v.push(MenuItem::action("Empty Trash", Cmd::EmptyTrash));
        v.push(MenuItem::Separator);
    } else {
        v.push(MenuItem::action("New Folder", Cmd::NewFolder));
        v.push(MenuItem::Separator);
    }
    v.push(MenuItem::action("Get Info", Cmd::GetInfo));
    v.push(MenuItem::Separator);
    let paste_title = match paste_count {
        0 | 1 => "Paste Item".to_string(),
        n => format!("Paste {n} Items"),
    };
    v.push(MenuItem::action(paste_title, Cmd::Paste).enabled(can_paste && !in_trash));
    v.push(MenuItem::Separator);
    let views = [(ViewMode::Icons, "as Icons"), (ViewMode::List, "as List"), (ViewMode::Columns, "as Columns"), (ViewMode::Gallery, "as Gallery")];
    v.push(MenuItem::Submenu {
        title: "View".into(),
        symbol: None,
        enabled: true,
        items: views.iter().map(|(m, t)| MenuItem::action(*t, Cmd::SetView(*m)).checked(*m == view)).collect(),
    });
    // Finder: "Use Groups", then Group By ▸ while grouping and Sort By ▸ otherwise.
    if view != ViewMode::Columns {
        v.push(MenuItem::action("Use Groups", Cmd::GroupBy(if group.is_some() { None } else { Some(SortKey::Kind) })).checked(group.is_some()));
    }
    let keys = [SortKey::Name, SortKey::Kind, SortKey::DateLastOpened, SortKey::DateAdded, SortKey::DateModified, SortKey::DateCreated, SortKey::Size, SortKey::Tags];
    match group {
        Some(g) => v.push(MenuItem::Submenu {
            title: "Group By".into(),
            symbol: None,
            enabled: true,
            items: keys.iter().map(|k| MenuItem::action(k.title(), Cmd::GroupBy(Some(*k))).checked(*k == g)).collect(),
        }),
        None => v.push(MenuItem::Submenu {
            title: "Sort By".into(),
            symbol: None,
            enabled: true,
            items: keys.iter().map(|k| MenuItem::action(k.title(), Cmd::SortBy(Some(*k))).checked(*k == sort)).collect(),
        }),
    }
    v.push(MenuItem::action("Show View Options", Cmd::ShowViewOptions));
    v
}

/// The toolbar Group pull-down (Finder: "Use Groups" / Group By … / Sort By …).
pub fn group_menu(group: Option<SortKey>, sort: Option<SortKey>) -> Vec<MenuItem<Cmd>> {
    let keys = [SortKey::Name, SortKey::Kind, SortKey::DateLastOpened, SortKey::DateAdded, SortKey::DateModified, SortKey::DateCreated, SortKey::Size, SortKey::Tags];
    let mut v = vec![MenuItem::Header("Group By".into())];
    v.push(MenuItem::action("None", Cmd::GroupBy(None)).checked(group.is_none()));
    for k in keys {
        v.push(MenuItem::action(k.title(), Cmd::GroupBy(Some(k))).checked(group == Some(k)));
    }
    v.push(MenuItem::Separator);
    v.push(MenuItem::Header("Sort By".into()));
    v.push(MenuItem::action("None", Cmd::SortBy(None)).checked(sort.is_none()));
    for k in keys {
        v.push(MenuItem::action(k.title(), Cmd::SortBy(Some(k))).checked(sort == Some(k)));
    }
    v
}

/// The toolbar Action ("…") pull-down.
pub fn action_menu(info: &SelectionInfo, view: ViewMode, tag_colors: Vec<gfx::Color>, group: Option<SortKey>, sort: SortKey) -> Vec<MenuItem<Cmd>> {
    if info.count == 0 {
        let mut v = vec![MenuItem::action("New Folder", Cmd::NewFolder), MenuItem::Separator, MenuItem::action("Get Info", Cmd::GetInfo)];
        v.push(MenuItem::Separator);
        v.extend(background_menu(view, false, 0, info.in_trash, group, sort).into_iter().skip(4));
        return v;
    }
    let mut v = vec![MenuItem::action("New Folder", Cmd::NewFolder), MenuItem::Separator];
    v.extend(item_menu(info, tag_colors));
    v
}

/// Context menu for a sidebar item.
pub fn sidebar_menu(place: &crate::sidebar::Place, item: Option<&crate::sidebar::Item>) -> Vec<MenuItem<Cmd>> {
    use crate::sidebar::Place;
    let mut v = vec![MenuItem::action("Open", Cmd::SidebarOpen(0))];
    if let Place::Path(_) = place {
        v.push(MenuItem::action("Open in New Window", Cmd::SidebarOpen(1)));
        v.push(MenuItem::action("Open in New Tab", Cmd::SidebarOpen(2)));
        v.push(MenuItem::Separator);
        v.push(MenuItem::action("Get Info", Cmd::SidebarInfo));
    }
    if let Some(it) = item
        && it.ejectable
    {
        v.push(MenuItem::Separator);
        v.push(MenuItem::action(format!("Eject “{}”", it.title), Cmd::SidebarEject));
    }
    if *place == Place::Trash {
        v.push(MenuItem::Separator);
        v.push(MenuItem::action("Empty Trash", Cmd::EmptyTrash).enabled(crate::trashstate::current_count().is_none_or(|n| n > 0)));
    }
    if item.is_some_and(|it| it.volume.is_none() && !matches!(it.place, Place::Saved(_))) {
        v.push(MenuItem::Separator);
        v.push(MenuItem::action("Remove from Sidebar", Cmd::RemoveFromSidebar));
    }
    v
}

/// Add "Show Disk Usage" after "Get Info" (folder background, or a single selected folder).
pub fn add_disk_usage(items: &mut Vec<MenuItem<Cmd>>) {
    let at = items.iter().position(|i| matches!(i, MenuItem::Action { cmd: Cmd::GetInfo, .. })).map(|i| i + 1).unwrap_or(items.len());
    items.insert(at, MenuItem::action("Show Disk Usage", Cmd::ShowDiskUsage));
}

/// Controls in the View submenu of the background and toolbar menus.
pub fn pane_menu(split: bool, filtering: bool) -> Vec<MenuItem<Cmd>> {
    let mut items = vec![
        MenuItem::action(if split { "Hide Split View" } else { "Show Split View" }, Cmd::ToggleSplit).with_shortcut("F3"),
    ];
    if split {
        items.push(MenuItem::action("Focus Other Pane", Cmd::FocusOtherPane).with_shortcut("F6"));
    }
    items.push(MenuItem::action(if filtering { "Hide Filter" } else { "Filter Items" }, Cmd::FilterItems).with_shortcut("Ctrl+Alt+F"));
    items
}
