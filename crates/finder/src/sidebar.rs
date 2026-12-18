//! Sidebar: Favorites (XDG user directories), Locations (volumes, network, trash) and Tags.

use std::path::{Path, PathBuf};

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use ui::anim::Spring;
use ui::theme::metrics as m;
use ui::{Id, Sense, Ui};

use crate::chrome::symbol;
use crate::model::home_dir;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Place {
    Recents,
    Path(PathBuf),
    Applications,
    Trash,
    Network,
    AirDrop,
    Tag(usize),
    /// A volume that isn't mounted yet: clicking mounts it (by monitor id).
    Volume(String),
    Server(String),
    /// A saved search (smart folder), by name.
    Saved(String),
}

#[derive(Clone, Debug)]
pub struct Item {
    pub title: String,
    pub symbol: &'static str,
    pub place: Place,
    pub ejectable: bool,
    /// Volume monitor id, for volumes.
    pub volume: Option<String>,
    /// Not mounted (drawn dimmed until clicked).
    pub unmounted: bool,
}

#[derive(Clone, Debug)]
pub struct Section {
    pub title: Option<&'static str>,
    pub items: Vec<Item>,
    pub collapsed: bool,
}

pub const TAG_NAMES: [&str; 7] = ["Red", "Orange", "Yellow", "Green", "Blue", "Purple", "Gray"];

/// Parse `~/.config/user-dirs.dirs`.
pub fn xdg_user_dir(key: &str) -> Option<PathBuf> {
    let home = home_dir()?;
    let cfg = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".config"));
    let s = std::fs::read_to_string(cfg.join("user-dirs.dirs")).ok()?;
    for line in s.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        if k.trim() != format!("XDG_{key}_DIR") {
            continue;
        }
        let v = v.trim().trim_matches('"');
        let p = if let Some(rest) = v.strip_prefix("$HOME") { home.join(rest.trim_start_matches('/')) } else { PathBuf::from(v) };
        // A user dir equal to $HOME means "disabled".
        if p == home {
            return None;
        }
        return Some(p);
    }
    None
}

pub fn user_dir(key: &str, fallback: &str) -> Option<PathBuf> {
    let p = xdg_user_dir(key).or_else(|| home_dir().map(|h| h.join(fallback)))?;
    p.is_dir().then_some(p)
}

/// Mounted removable / user volumes from /proc/self/mounts (udisks mounts under /run/media).
pub fn mounted_volumes() -> Vec<(String, PathBuf)> {
    let mut v = Vec::new();
    let Ok(s) = std::fs::read_to_string("/proc/self/mounts") else { return v };
    for line in s.lines() {
        let mut it = line.split_whitespace();
        let (Some(_dev), Some(mp), Some(fs)) = (it.next(), it.next(), it.next()) else { continue };
        let mp = unescape_mount(mp);
        let user_mount = mp.starts_with("/run/media/") || mp.starts_with("/media/") || mp.starts_with("/mnt/");
        if !user_mount || matches!(fs, "autofs" | "tmpfs") {
            continue;
        }
        let name = Path::new(&mp).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| mp.clone());
        v.push((name, PathBuf::from(mp)));
    }
    v
}

pub fn unescape_mount(s: &str) -> String {
    // /proc/mounts escapes space, tab, newline and backslash as octal.
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() {
            let oct = &s[i + 1..(i + 4).min(s.len())];
            if let Ok(n) = u8::from_str_radix(oct, 8) {
                out.push(n);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn volume_symbol(v: &desktop::volumes::Volume) -> &'static str {
    use desktop::volumes::VolumeKind;
    match v.kind {
        VolumeKind::Internal => "internaldrive",
        VolumeKind::Network => "network",
        VolumeKind::Phone => "phone",
        VolumeKind::Camera => "camera",
        _ => "externaldrive",
    }
}

pub fn build_sections() -> Vec<Section> {
    build_sections_with(None, &crate::prefs::SidebarPrefs::default())
}

fn item(title: impl Into<String>, symbol: &'static str, place: Place) -> Item {
    Item { title: title.into(), symbol, place, ejectable: false, volume: None, unmounted: false }
}

/// The key a Favorites row is ordered by.
pub fn fav_key(p: &Place) -> String {
    match p {
        Place::Applications => "applications".into(),
        Place::Path(p) => p.to_string_lossy().into_owned(),
        other => format!("{other:?}"),
    }
}

/// Take `place` out of the sidebar (context menu ▸ Remove from Sidebar). Standard rows are
/// turned off in the preferences (Settings ▸ Sidebar turns them back on); added folders are
/// forgotten. Returns whether anything changed.
pub fn remove_from_prefs(prefs: &mut crate::prefs::SidebarPrefs, place: &Place) -> bool {
    let before = prefs.clone();
    match place {
        Place::Recents => prefs.recents = false,
        Place::Applications => prefs.applications = false,
        Place::Network => prefs.network = false,
        Place::AirDrop => prefs.airdrop = false,
        Place::Trash => prefs.trash = false,
        Place::Tag(i) => {
            let name = TAG_NAMES[*i].to_string();
            if !prefs.hidden_tags.contains(&name) {
                prefs.hidden_tags.push(name);
            }
        }
        Place::Path(p) => {
            let is = |key: &str, fb: &str| user_dir(key, fb).as_deref() == Some(p.as_path());
            if prefs.favorites.contains(p) {
                prefs.favorites.retain(|f| f != p);
            } else if is("DESKTOP", "Desktop") {
                prefs.desktop = false;
            } else if is("DOCUMENTS", "Documents") {
                prefs.documents = false;
            } else if is("DOWNLOAD", "Downloads") {
                prefs.downloads = false;
            } else if is("VIDEOS", "Videos") {
                prefs.movies = false;
            } else if is("MUSIC", "Music") {
                prefs.music = false;
            } else if is("PICTURES", "Pictures") {
                prefs.pictures = false;
            } else if is("PUBLICSHARE", "Public") {
                prefs.shared = false;
            } else if home_dir().as_deref() == Some(p.as_path()) {
                prefs.home = false;
            }
        }
        _ => {}
    }
    *prefs != before
}

/// Whether the sidebar preferences show a volume of this kind.
fn volume_shown(v: &desktop::volumes::Volume, prefs: &crate::prefs::SidebarPrefs) -> bool {
    use desktop::volumes::VolumeKind;
    match v.kind {
        VolumeKind::Internal => prefs.hard_disks,
        VolumeKind::Optical => prefs.optical_media,
        VolumeKind::Network => prefs.servers,
        _ => prefs.external_disks,
    }
}

pub fn build_sections_with(volumes: Option<&[desktop::volumes::Volume]>, prefs: &crate::prefs::SidebarPrefs) -> Vec<Section> {
    let mut top = Vec::new();
    if prefs.recents {
        top.push(item("Recents", "clock", Place::Recents));
    }
    if prefs.shared
        && let Some(p) = user_dir("PUBLICSHARE", "Public")
    {
        top.push(item("Shared", "person.2", Place::Path(p)));
    }
    let mut fav = Vec::new();
    if prefs.applications {
        fav.push(item("Applications", "applications", Place::Applications));
    }
    for (key, fb, title, sym, on) in [
        ("DESKTOP", "Desktop", "Desktop", "desktopcomputer", prefs.desktop),
        ("DOCUMENTS", "Documents", "Documents", "doc.text", prefs.documents),
        ("DOWNLOAD", "Downloads", "Downloads", "arrow.down.circle", prefs.downloads),
        ("VIDEOS", "Videos", "Movies", "film", prefs.movies),
        ("MUSIC", "Music", "Music", "music.note", prefs.music),
        ("PICTURES", "Pictures", "Pictures", "photo", prefs.pictures),
    ] {
        if on && let Some(p) = user_dir(key, fb) {
            fav.push(item(title, sym, Place::Path(p)));
        }
    }
    for p in &prefs.favorites {
        if fav.iter().any(|i| i.place == Place::Path(p.clone())) {
            continue;
        }
        fav.push(item(crate::model::display_name(p), "folder", Place::Path(p.clone())));
    }
    // Rows the user reordered keep their order; others follow in the default order.
    fav.sort_by_key(|i| prefs.favorites_order.iter().position(|k| *k == fav_key(&i.place)).unwrap_or(usize::MAX));
    let mut loc = Vec::new();
    if prefs.home
        && let Some(h) = home_dir()
    {
        let name = h.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Home".into());
        loc.push(item(name, "house", Place::Path(h)));
    }
    if prefs.hard_disks {
        loc.push(item(crate::model::root_volume_name(), "internaldrive", Place::Path(PathBuf::from("/"))));
    }
    match volumes {
        Some(vols) => {
            for v in vols {
                // The root file system is shown above as the computer's disk.
                if v.mount_points.iter().any(|m| m == Path::new("/")) || !volume_shown(v, prefs) {
                    continue;
                }
                let place = match v.mount_points.first() {
                    Some(m) => Place::Path(m.clone()),
                    None => Place::Volume(v.id.clone()),
                };
                let mounted = !v.mount_points.is_empty();
                loc.push(Item { title: v.name.clone(), symbol: volume_symbol(v), place, ejectable: mounted && (v.ejectable || v.can_unmount), volume: Some(v.id.clone()), unmounted: !mounted });
            }
        }
        None => {
            if prefs.external_disks {
                for (name, p) in mounted_volumes() {
                    loc.push(Item { title: name, symbol: "externaldrive", place: Place::Path(p), ejectable: true, volume: None, unmounted: false });
                }
            }
        }
    }
    if prefs.airdrop && crate::airdrop::installed() {
        loc.push(item("AirDrop", "airdrop", Place::AirDrop));
    }
    if prefs.network {
        loc.push(item("Network", "network", Place::Network));
    }
    if prefs.trash {
        // The Trash symbol shows whether it has items (`trashstate` rebuilds when that changes).
        loc.push(item("Trash", if crate::trashstate::is_full() { "trash.fill" } else { "trash" }, Place::Trash));
    }
    // Saved searches appear as smart folders once there are any.
    let saved: Vec<Item> = search::SavedSearches::from_config(&search::Config::default())
        .list()
        .into_iter()
        .map(|s| Item { title: s.name.clone(), symbol: "gearshape", place: Place::Saved(s.name), ejectable: false, volume: None, unmounted: false })
        .collect();
    let tags = if prefs.tags {
        TAG_NAMES.iter().enumerate().filter(|(_, n)| !prefs.hidden_tags.iter().any(|h| h == *n)).map(|(i, n)| item(*n, "circle.fill", Place::Tag(i))).collect()
    } else {
        Vec::new()
    };
    vec![
        Section { title: None, items: top, collapsed: false },
        Section { title: Some("Favorites"), items: fav, collapsed: false },
        Section { title: Some("Saved Searches"), items: saved, collapsed: false },
        Section { title: Some("Locations"), items: loc, collapsed: false },
        Section { title: Some("Tags"), items: tags, collapsed: false },
    ]
}

pub enum SidebarAction {
    Open(Place),
    /// Favorites reordered by dragging: the new order of keys.
    Reorder(Vec<String>),
    /// Right-click on an item at a window position.
    Context(Place, gfx::Point),
    /// Eject the volume (monitor id, or the mount point when no monitor is running).
    Eject(Option<String>, PathBuf),
}

pub struct Sidebar {
    pub sections: Vec<Section>,
    pub scroll: ui::Scroller,
    pub width: f32,
    /// Offset from the window top (save panels put the name field above).
    pub top: f32,
    pub hide_traffic_space: bool,
    /// Space kept free at the bottom (panel button bar).
    pub bottom: f32,
    pub prefs: crate::prefs::SidebarPrefs,
    volumes: Option<Vec<desktop::volumes::Volume>>,
    pub servers: std::sync::Arc<desktop::servers::ServerList>,
}

impl Sidebar {
    pub fn new() -> Sidebar {
        Sidebar { sections: build_sections(), scroll: ui::Scroller::new(), width: m::SIDEBAR_WIDTH, top: 0.0, bottom: 0.0, hide_traffic_space: false, prefs: crate::prefs::SidebarPrefs::default(), volumes: None, servers: Default::default() }
    }

    fn rebuild(&mut self) {
        let mut s = build_sections_with(self.volumes.as_deref(), &self.prefs);
        if self.hide_traffic_space {
            // Open/Save panels have no sharing actions.
            for section in &mut s {
                section.items.retain(|item| item.place != Place::AirDrop);
            }
        }
        if self.prefs.servers && let Some(loc) = s.iter_mut().find(|section| section.title == Some("Locations")) {
            let mut index = loc.items.iter().position(|it| matches!(it.place, Place::Network | Place::Trash)).unwrap_or(loc.items.len());
            for favorite in &self.servers.favorites {
                if self.volumes.iter().flatten().filter(|v|v.is_mounted()).filter_map(|v|v.uri.as_deref()).any(|uri| crate::servers::mounted(&favorite.uri, uri)) {
                    continue;
                }
                let mut server = item(favorite.title(), "network", Place::Server(favorite.uri.clone()));
                server.unmounted = true;
                loc.items.insert(index, server);
                index += 1;
            }
        }
        for new in s.iter_mut() {
            if let Some(old) = self.sections.iter().find(|o| o.title == new.title) {
                new.collapsed = old.collapsed;
            }
        }
        self.sections = s;
    }

    pub fn refresh_volumes(&mut self, vols: &[desktop::volumes::Volume]) {
        self.volumes = Some(vols.to_vec());
        self.rebuild();
    }

    /// Rebuild the sections keeping the current volume entries (saved searches changed, the
    /// Trash filled or emptied).
    pub fn refresh_volumes_keep(&mut self) {
        self.rebuild();
    }

    /// New sidebar preferences (Settings ▸ Sidebar, Add to Sidebar).
    pub fn set_prefs(&mut self, prefs: &crate::prefs::SidebarPrefs) {
        if &self.prefs != prefs {
            self.prefs = prefs.clone();
            self.rebuild();
        }
    }

    pub fn item_for(&self, place: &Place) -> Option<&Item> {
        self.sections.iter().flat_map(|s| s.items.iter()).find(|i| &i.place == place)
    }

    /// Panel rect in window coordinates.
    pub fn panel(&self, win_h: f32) -> Rect {
        rect(m::SIDEBAR_INSET, m::SIDEBAR_INSET + self.top, self.width, win_h - m::SIDEBAR_INSET * 2.0 - self.top - self.bottom)
    }

    /// Draw the panel and its items. `current` highlights the selected place.
    pub fn draw(&mut self, ui: &mut Ui, win_h: f32, current: Option<&Place>, focused: bool) -> Option<SidebarAction> {
        let panel = self.panel(win_h);
        let mut action = None;
        // Floating glass panel.
        let dark = ui.is_dark();
        ui.shadow(panel, m::SIDEBAR_RADIUS, pt(0.0, 1.0), 4.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if dark { 0.25 } else { 0.08 }));
        let g = ui.theme.glass_sidebar();
        ui.glass(panel, m::SIDEBAR_RADIUS, &g);
        ui.glass_barrier();
        ui.block(panel);

        // Content: rows start below the traffic lights.
        // Items start below the traffic lights (or near the top in panels, which have none).
        let top = if self.hide_traffic_space { 14.0 } else { 52.0 } + self.top;
        let viewport = rect(panel.x, top, panel.w, panel.bottom() - top);
        let mut content_h = 0.0;
        for (si, s) in self.sections.iter().enumerate().filter(|(_, s)| !s.items.is_empty()) {
            if s.title.is_some() {
                content_h += m::SIDEBAR_ROW;
            }
            let open = ui.anim_bool(Id::new(("sb-open", si)), !s.collapsed, Spring::new(0.32, 1.0));
            content_h += s.items.len() as f32 * m::SIDEBAR_ROW * open;
        }
        content_h += 8.0;
        let sid = Id::new("sidebar-scroll");
        self.scroll.update(ui, sid, viewport, gfx::Size::new(viewport.w, content_h));
        let off = self.scroll.offset().y;
        ui.push_clip(rect(panel.x, top - 6.0, panel.w, panel.bottom() - top + 6.0 - 4.0), 0.0);
        let mut y = top - off;
        let label_font = FontSpec::regular(13.0);
        let header_font = FontSpec::bold(11.0);
        let t = ui.theme.clone();
        let mut insert_line: Option<f32> = None;
        for (si, s) in self.sections.iter_mut().enumerate() {
            if s.items.is_empty() {
                continue;
            }
            let favorites = s.title == Some("Favorites");
            if let Some(title) = s.title {
                let row = rect(panel.x, y, panel.w, m::SIDEBAR_ROW);
                let hid = Id::new(("sb-h", si));
                if favorites {
                    crate::views::record_drop_zone(row, crate::views::DropDest::Favorites, true);
                }
                let r = ui.interact(hid, row, Sense::CLICK);
                let l = ui.layout(title, header_font, TextOpts::unbounded());
                // Baseline 7 pt below the row middle.
                let base = row.center().y + 7.0;
                let ty = base - l.lines.first().map(|li| li.baseline).unwrap_or(l.height * 0.8);
                ui.text(&l, pt(panel.x + m::SIDEBAR_HEADER_X, ty), t.secondary.mul_alpha(0.9));
                // Disclosure chevron appears on hover at the right end.
                let hov = ui.anim_bool(hid.with("hov"), r.hovered, Spring::QUICK);
                if hov > 0.01 {
                    let rot = ui.anim_bool(hid.with("rot"), !s.collapsed, Spring::SNAPPY);
                    let c = pt(row.right() - 22.0, base - 4.0);
                    ui.push_transform(gfx::Affine::translate(c.x, c.y).then_after(gfx::Affine::rotate(rot * std::f32::consts::FRAC_PI_2)).then_after(gfx::Affine::translate(-c.x, -c.y)));
                    symbol(ui, "chevron.right", c, 10.0, t.secondary.mul_alpha(hov));
                    ui.pop_transform();
                }
                if r.clicked {
                    s.collapsed = !s.collapsed;
                }
                y += m::SIDEBAR_ROW;
            }
            let open = ui.anim_bool(Id::new(("sb-open", si)), !s.collapsed, Spring::new(0.32, 1.0));
            if open < 0.004 {
                continue;
            }
            let first_y = y;
            let count = s.items.len();
            let animating = open < 0.996;
            if animating {
                // Rows reveal (and fade) inside the space the section currently occupies.
                let h = count as f32 * m::SIDEBAR_ROW * open;
                ui.push_clip(rect(panel.x, first_y, panel.w, h).intersect(&rect(panel.x, top - 6.0, panel.w, panel.bottom() - top + 2.0)), 0.0);
                ui.push_opacity(open.clamp(0.0, 1.0));
            }
            for (ii, it) in s.items.iter().enumerate() {
                let row = rect(panel.x, y, panel.w, m::SIDEBAR_ROW);
                y += m::SIDEBAR_ROW;
                if !ui.is_visible(&row) {
                    continue;
                }
                let id = Id::new(("sb", si, ii));
                let sel_rect = rect(panel.x + m::SIDEBAR_SEL_INSET, row.y, panel.w - m::SIDEBAR_SEL_INSET * 2.0, row.h);
                let r = ui.interact_rounded(id, sel_rect, m::SIDEBAR_SEL_RADIUS, Sense::DRAG);
                match &it.place {
                    Place::Path(p) if !it.unmounted => crate::views::record_drop_zone(sel_rect, crate::views::DropDest::Folder(p.clone()), true),
                    Place::AirDrop => crate::views::record_drop_zone(sel_rect.intersect(&viewport), crate::views::DropDest::AirDrop(None), true),
                    Place::Trash => crate::views::record_drop_zone(sel_rect, crate::views::DropDest::Trash, true),
                    _ => {}
                }
                if favorites {
                    // The edges between rows add a dropped folder to Favorites (a drop in the
                    // middle of a row moves the items into that folder).
                    let edge = 5.0;
                    crate::views::record_drop_zone(rect(sel_rect.x, row.y, sel_rect.w, edge), crate::views::DropDest::Favorites, true);
                    crate::views::record_drop_zone(rect(sel_rect.x, row.bottom() - edge, sel_rect.w, edge), crate::views::DropDest::Favorites, true);
                }
                let selected = current == Some(&it.place);
                if selected {
                    let fill = if focused { t.sidebar_selection.mul_alpha(1.0) } else { t.sidebar_selection.mul_alpha(0.8) };
                    ui.fill(sel_rect, m::SIDEBAR_SEL_RADIUS, fill);
                } else if r.held && r.pressed_inside {
                    ui.fill(sel_rect, m::SIDEBAR_SEL_RADIUS, t.sidebar_selection.mul_alpha(0.7));
                }
                let tint = if selected { t.accent } else { t.label };
                let icon_c = pt(panel.x + m::SIDEBAR_ICON_X, row.center().y);
                if let Place::Tag(ti) = it.place {
                    let c = t.tag_colors()[ti];
                    // ≈ 12.5 pt dot centered where symbols are (SPEC: Sidebar ▸ Tags section).
                    ui.fill(rect(icon_c.x - 6.25, icon_c.y - 6.25, 12.5, 12.5), 6.25, c);
                } else {
                    let icol = if selected { t.accent } else { t.label };
                    let ink = if it.unmounted { icol.mul_alpha(0.55) } else { icol };
                    let (x, y) = (icon_c.x,icon_c.y);
                    match it.symbol {
                        "phone" => {
                            ui.stroke(rect(x-4.75,y-8.,9.5,16.),2.4,ink,1.4);
                            ui.fill(rect(x-1.8,y+5.,3.6,1.),0.5,ink);
                        }
                        "camera" => {
                            ui.stroke(rect(x-8.,y-4.,16.,10.),2.,ink,1.4);
                            ui.stroke(rect(x-3.,y-2.,6.,6.),3.,ink,1.4);
                            ui.fill(rect(x-3.,y-6.,6.,2.),1.,ink);
                        }
                        _ => symbol(ui, it.symbol, icon_c, 17.0, ink),
                    }
                }
                let text_x = panel.x + m::SIDEBAR_TEXT_X;
                let max_w = panel.right() - text_x - if it.ejectable { 34.0 } else { 14.0 };
                let l = ui.layout(&it.title, label_font, TextOpts::single_line(max_w, Truncate::End));
                let base = row.center().y + 4.5;
                let ty = base - l.lines.first().map(|li| li.baseline).unwrap_or(l.height * 0.8);
                ui.text(&l, pt(text_x, ty), if it.unmounted { tint.mul_alpha(0.55) } else { tint });
                if it.ejectable {
                    let ec = pt(panel.right() - 24.0, row.center().y);
                    let er = rect(ec.x - 9.0, ec.y - 9.0, 18.0, 18.0);
                    let eresp = ui.interact_rounded(id.with("eject"), er, 9.0, Sense::CLICK);
                    let ecol = if eresp.held && eresp.pressed_inside { t.label } else { t.secondary };
                    symbol(ui, "eject", ec, 13.0, ecol);
                    if eresp.clicked
                        && let Place::Path(p) = &it.place
                    {
                        action = Some(SidebarAction::Eject(it.volume.clone(), p.clone()));
                    }
                }
                if r.clicked {
                    action = Some(SidebarAction::Open(it.place.clone()));
                }
                // Dragging a Favorites row reorders the section.
                if favorites && (r.dragging || r.drag_released) && r.drag_delta.y.abs() > 3.0 {
                    let to = (((ui.input.pointer.y - first_y) / m::SIDEBAR_ROW) + 0.5).floor().clamp(0.0, count as f32) as usize;
                    if r.dragging {
                        insert_line = Some(first_y + to as f32 * m::SIDEBAR_ROW);
                    }
                    if r.drag_released && to != ii && to != ii + 1 {
                        let mut keys: Vec<String> = s.items.iter().map(|i| fav_key(&i.place)).collect();
                        let k = keys.remove(ii);
                        keys.insert(if to > ii { to - 1 } else { to }, k);
                        action = Some(SidebarAction::Reorder(keys));
                    }
                }
                if r.secondary {
                    action = Some(SidebarAction::Context(it.place.clone(), ui.input.pointer));
                }
            }
            if animating {
                ui.pop_opacity();
                ui.pop_clip();
                y = first_y + count as f32 * m::SIDEBAR_ROW * open;
            }
        }
        if let Some(ly) = insert_line {
            // Insertion mark: a short accent line with a ring at its start.
            let x = panel.x + m::SIDEBAR_SEL_INSET + 4.0;
            ui.fill(rect(x + 6.0, ly - 1.0, panel.right() - x - 16.0, 2.0), 1.0, t.accent);
            ui.stroke(rect(x, ly - 3.5, 7.0, 7.0), 3.5, t.accent, 1.5);
            ui.redraw_in(0.0);
        }
        ui.pop_clip();
        self.scroll.scrollbars(ui, sid, (0.0, 6.0));
        action
    }
}

impl Default for Sidebar {
    fn default() -> Self {
        Self::new()
    }
}
