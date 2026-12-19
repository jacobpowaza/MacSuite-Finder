//! Command palette (⌘⇧P / ⌘K): a VS Code-style quick launcher over the window's commands,
//! sidebar locations, recently opened files and the file index. Optional and out of the way:
//! nothing about it shows until it's summoned. A leading `>` shows only commands.

use std::path::PathBuf;

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use search::{PaletteHit, PaletteItem, PaletteKind};
use ui::anim::Spring;
use ui::{EditStyle, Id, Sense, TextEdit, Ui};

const W: f32 = 560.0;
const ROW: f32 = 32.0;
const MAX_ROWS: usize = 10;

/// Commands offered in the palette: (id, title, keywords).
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("new-folder", "New Folder", &["create", "mkdir", "directory"]),
    ("new-window", "New Window", &["open"]),
    ("new-tab", "New Tab", &["open"]),
    ("find", "Find", &["search"]),
    ("split", "Show Split View", &["panes", "dual", "F3"]),
    ("filter", "Filter Items", &["narrow", "fuzzy", "names"]),
    ("view-icons", "View as Icons", &["grid", "mode"]),
    ("view-list", "View as List", &["details", "mode"]),
    ("view-columns", "View as Columns", &["miller", "browser", "mode"]),
    ("view-gallery", "View as Gallery", &["preview", "mode"]),
    ("sort-name", "Sort by Name", &["order"]),
    ("sort-kind", "Sort by Kind", &["order", "type"]),
    ("sort-modified", "Sort by Date Modified", &["order", "time"]),
    ("sort-size", "Sort by Size", &["order", "bytes"]),
    ("toggle-hidden", "Show or Hide Hidden Files", &["dotfiles", "invisible"]),
    ("toggle-path-bar", "Show or Hide Path Bar", &["breadcrumbs"]),
    ("toggle-status-bar", "Show or Hide Status Bar", &["free space", "items"]),
    ("toggle-tab-bar", "Show or Hide Tab Bar", &["tabs"]),
    ("select-all", "Select All", &["everything"]),
    ("get-info", "Get Info", &["properties", "permissions", "size"]),
    ("quick-look", "Quick Look", &["preview"]),
    ("duplicate", "Duplicate", &["copy"]),
    ("make-alias", "Make Alias", &["symlink", "link", "shortcut"]),
    ("rename", "Rename", &["batch", "format", "regular expression"]),
    ("compress", "Compress", &["zip", "archive"]),
    ("trash", "Move to Trash", &["delete", "remove"]),
    ("empty-trash", "Empty Trash", &["delete", "erase"]),
    ("copy-path", "Copy as Pathname", &["clipboard", "path"]),
    ("terminal", "Open Terminal Here", &["shell", "console", "cli"]),
    ("toggle-terminal", "Show Terminal", &["drawer", "shell", "console"]),
    ("check-updates", "Check for Updates…", &["software update", "upgrade", "new version", "release"]),
    ("settings", "Settings", &["preferences", "options", "sidebar", "tags"]),
    ("go-to-folder", "Go to Folder…", &["path", "goto", "location", "open"]),
    ("connect-to-server", "Connect to Server…", &["smb", "sftp", "network", "share", "mount", "nfs", "webdav"]),
    ("go-home", "Go to Home", &["home"]),
    ("go-computer", "Go to Computer", &["root", "computer", "/"]),
    ("merge-windows", "Merge All Windows", &["tabs", "windows", "combine"]),
    ("view-options", "Show View Options", &["icon size", "columns", "group"]),
    ("undo", "Undo", &[]),
    ("redo", "Redo", &[]),
];

pub fn action_items() -> Vec<PaletteItem> {
    ACTIONS.iter().map(|(id, title, kw)| PaletteItem::action(*id, *title, kw)).collect()
}

pub fn location_item(title: &str, path: PathBuf) -> PaletteItem {
    PaletteItem { id: format!("loc:{}", path.display()), title: title.to_string(), keywords: vec!["go".into(), "folder".into()], detail: Some(path.display().to_string()), kind: PaletteKind::Location, boost: 5, path: Some(path) }
}

pub struct Palette {
    pub edit: TextEdit,
    pub hits: Vec<PaletteHit>,
    pub files: Vec<PaletteHit>,
    pub sel: usize,
    /// The text the current results were computed for.
    pub query: Option<String>,
    pub close: bool,
    last_pointer: Option<gfx::Point>,
}

pub enum PaletteOutcome {
    None,
    /// Recompute results for this text.
    Query(String),
    Run(PaletteHit),
}

impl Palette {
    pub fn new() -> Palette {
        Palette { edit: TextEdit::new(String::new()), hits: Vec::new(), files: Vec::new(), sel: 0, query: None, close: false, last_pointer: None }
    }

    /// The palette in command mode: the field starts with ">" (commands only), caret after
    /// it. Vim mode's `:` opens it like this.
    pub fn commands() -> Palette {
        Palette { edit: TextEdit::with_selection(">".to_string(), 1, 1), ..Palette::new() }
    }

    fn all(&self) -> Vec<&PaletteHit> {
        // Commands, places and recents first; then indexed files.
        let mut v: Vec<&PaletteHit> = self.hits.iter().filter(|h| !matches!(h.kind, PaletteKind::File | PaletteKind::Folder)).collect();
        v.extend(self.hits.iter().filter(|h| matches!(h.kind, PaletteKind::File | PaletteKind::Folder)));
        for f in &self.files {
            if !v.iter().any(|h| h.path.is_some() && h.path == f.path) {
                v.push(f);
            }
        }
        v.truncate(MAX_ROWS);
        v
    }

    pub fn ui(&mut self, ui: &mut Ui, win: Rect) -> PaletteOutcome {
        let t = ui.theme.clone();
        let mut out = PaletteOutcome::None;
        if self.query.is_none() {
            self.query = Some(self.edit.text.clone());
            out = PaletteOutcome::Query(self.edit.text.clone());
        }
        // Keys.
        let r = self.edit.handle_keys(ui);
        let n = self.all().len();
        if r.changed {
            self.sel = 0;
            self.query = Some(self.edit.text.clone());
            out = PaletteOutcome::Query(self.edit.text.clone());
        }
        if r.cancelled {
            self.close = true;
        }
        match r.vertical {
            Some(1) if n > 0 => self.sel = (self.sel + 1) % n,
            Some(-1) if n > 0 => self.sel = (self.sel + n - 1) % n,
            _ => {}
        }
        if r.submitted
            && let Some(h) = self.all().get(self.sel)
        {
            out = PaletteOutcome::Run((*h).clone());
        }

        // Scrim (click outside closes) and panel.
        let scrim = ui.interact(Id::new("pal-scrim"), win, Sense::CLICK);
        if scrim.clicked {
            self.close = true;
        }
        let appear = ui.anim_from(Id::new("pal-appear"), 0.0, 1.0, Spring::QUICK);
        let rows = self.all().len();
        let ph = 52.0 + if rows > 0 { rows as f32 * ROW + 12.0 } else { 0.0 };
        let pw = W.min(win.w - 40.0);
        let panel = rect(win.center().x - pw * 0.5, win.y + 70.0 - 8.0 * (1.0 - appear), pw, ph);
        ui.push_opacity(appear);
        ui.shadow(panel, 18.0, pt(0.0, 12.0), 36.0, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.35));
        let g = t.glass_menu();
        ui.glass(panel, 18.0, &g);
        ui.interact(Id::new("pal-panel"), panel, Sense::BLOCK);
        crate::chrome::symbol(ui, "magnifyingglass", pt(panel.x + 22.0, panel.y + 26.0), 15.0, t.secondary);
        let fr = Rect::from_ltrb(panel.x + 40.0, panel.y + 14.0, panel.right() - 16.0, panel.y + 38.0);
        if self.edit.text.is_empty() {
            let l = ui.layout("Search commands, places and files  (› for commands)", FontSpec::regular(15.0), TextOpts::single_line(fr.w, Truncate::End));
            ui.text(&l, pt(fr.x, fr.center().y - l.height * 0.5), t.tertiary);
        }
        let st = EditStyle { font: FontSpec::regular(15.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
        self.edit.draw(ui, Id::new("pal-field"), fr, &st, true);
        if rows > 0 {
            ui.fill(rect(panel.x + 12.0, panel.y + 51.5, panel.w - 24.0, 0.5), 0.0, t.separator);
        }
        let mut y = panel.y + 58.0;
        let all: Vec<PaletteHit> = self.all().into_iter().cloned().collect();
        for (i, h) in all.iter().enumerate() {
            let rr = rect(panel.x + 6.0, y, panel.w - 12.0, ROW);
            let resp = ui.interact(Id::new(("pal-row", i)), rr, Sense::CLICK);
            let moved = self.last_pointer.is_some_and(|p| p != ui.input.pointer);
            if resp.hovered && moved {
                self.sel = i;
            }
            let sel = i == self.sel;
            if sel {
                ui.fill(rr, 8.0, t.accent);
            }
            let fg = if sel { Color::WHITE } else { t.label };
            let sym = match h.kind {
                PaletteKind::Action => "chevron.right",
                PaletteKind::Folder | PaletteKind::Location => "folder",
                PaletteKind::Recent => "clock",
                PaletteKind::File => "doc",
            };
            crate::chrome::symbol(ui, sym, pt(rr.x + 18.0, rr.center().y), 14.0, if sel { Color::WHITE } else { t.secondary });
            let tx = rr.x + 36.0;
            let detail_w = if h.detail.is_some() { (rr.w * 0.45).min(260.0) } else { 0.0 };
            let tl = ui.layout(&h.title, FontSpec::regular(13.0), TextOpts::single_line(rr.w - 44.0 - detail_w, Truncate::Middle));
            // Matched characters are drawn bold-ish via an accent underlay.
            for r in &h.title_ranges {
                if r.end > h.title.len() {
                    continue;
                }
                let a = ui.measure(&h.title[..r.start], FontSpec::regular(13.0));
                let b = ui.measure(&h.title[..r.end], FontSpec::regular(13.0));
                if a < tl.width {
                    ui.fill(rect(tx + a, rr.center().y + 8.0, (b - a).min(tl.width - a), 1.5), 0.0, if sel { Color::WHITE } else { t.accent });
                }
            }
            ui.text(&tl, pt(tx, rr.center().y - tl.height * 0.5), fg);
            if let Some(d) = &h.detail {
                let dl = ui.layout(d, FontSpec::regular(11.0), TextOpts::single_line(detail_w, Truncate::Start));
                ui.text(&dl, pt(rr.right() - 10.0 - dl.width, rr.center().y - dl.height * 0.5), if sel { Color::WHITE.with_alpha(0.8) } else { t.tertiary });
            }
            if resp.clicked {
                out = PaletteOutcome::Run(h.clone());
            }
            y += ROW;
        }
        ui.pop_opacity();
        self.last_pointer = Some(ui.input.pointer);
        out
    }
}
