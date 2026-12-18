//! Open and Save panels: a browser window in "panel" mode, used for the XDG portal file chooser
//! (other apps' Open/Save dialogs) and internally.
//!
//! Open: files that don't match the current filter are dimmed and can't be selected; double
//! clicking a folder enters it, double clicking a file (or Return) accepts. In folder mode the
//! selected folder (or the current one) is returned.
//! Save: a "Save As" field on top with the name pre-selected up to the extension; existing files
//! ask for confirmation before being replaced; the bottom bar has New Folder, Cancel and Save.

use std::path::{Path, PathBuf};

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use ui::anim::Spring;
use ui::{EditStyle, Id, Sense, TextEdit, Ui};

use portal::{ChooserKind, ChooserReply, ChooserRequest, FileFilter, Picked};

pub const SAVE_TOP_H: f32 = 52.0;
pub const BOTTOM_H: f32 = 56.0;

pub struct Panel {
    pub kind: ChooserKind,
    pub title: String,
    pub app_id: String,
    pub accept_label: String,
    pub multiple: bool,
    pub directory: bool,
    pub filters: Vec<FileFilter>,
    pub current_filter: Option<usize>,
    pub choices: Vec<portal::Choice>,
    pub choice_values: Vec<String>,
    pub name: TextEdit,
    pub name_focused: bool,
    pub reply: Option<ChooserReply>,
    pub files: Vec<std::ffi::OsString>,
}

pub enum PanelAction {
    Accept,
    Cancel,
    NewFolder,
    /// Show a menu with the filters (anchor in window coordinates).
    FilterMenu(Rect),
    ChoiceMenu(usize, Rect),
}

impl Panel {
    pub fn from_request(req: ChooserRequest, reply: ChooserReply) -> (Panel, Option<PathBuf>) {
        let o = req.options;
        let current_filter = o.current_filter.as_ref().and_then(|cf| o.filters.iter().position(|f| f == cf)).or(if o.filters.is_empty() { None } else { Some(0) });
        let default_accept = match req.kind {
            ChooserKind::Open if o.directory => "Choose",
            ChooserKind::Open => "Open",
            _ => "Save",
        };
        let name = o.current_name.clone().or_else(|| o.current_file.as_ref().and_then(|f| f.file_name()).map(|n| n.to_string_lossy().into_owned())).unwrap_or_default();
        let stem = crate::model::stem_len(&name);
        let start = o.current_folder.clone().or_else(|| o.current_file.as_ref().and_then(|f| f.parent()).map(|p| p.to_path_buf())).or_else(|| last_folder(&req.app_id));
        let choice_values = o.choices.iter().map(|c| c.initial_value()).collect();
        let accept = o.accept_label.clone().map(|l| l.replace('_', "")).unwrap_or_else(|| default_accept.to_string());
        let p = Panel {
            kind: req.kind,
            title: if req.title.is_empty() { default_accept.to_string() } else { req.title },
            app_id: req.app_id,
            accept_label: accept,
            multiple: o.multiple,
            directory: o.directory,
            filters: o.filters,
            current_filter,
            choices: o.choices,
            choice_values,
            name: TextEdit::with_selection(name, 0, stem),
            name_focused: req.kind != ChooserKind::Open,
            reply: Some(reply),
            files: o.files,
        };
        (p, start)
    }

    pub fn is_save(&self) -> bool {
        self.kind != ChooserKind::Open
    }

    /// Whether an entry can be chosen (non-matching files are shown dimmed).
    pub fn enabled(&self, e: &fsx::Entry) -> bool {
        if e.is_dir() {
            return true;
        }
        if self.directory || self.kind == ChooserKind::SaveFiles {
            return false;
        }
        match self.current_filter.and_then(|i| self.filters.get(i)) {
            Some(f) => f.matches(&e.name, &[&e.mime]),
            None => true,
        }
    }

    /// Answer the request with paths; returns false if the reply was already gone.
    pub fn finish(&mut self, paths: Vec<PathBuf>, folder: &Path) -> bool {
        let Some(reply) = self.reply.take() else { return false };
        remember_folder(&self.app_id, folder);
        let picked = if self.kind == ChooserKind::SaveFiles {
            let opts = portal::ChooserOptions { files: self.files.clone(), ..Default::default() };
            match opts.save_files_uris(folder) {
                Ok(u) => Picked::uris(u),
                Err(_) => {
                    reply.failed();
                    return true;
                }
            }
        } else {
            match Picked::paths(&paths) {
                Ok(p) => p,
                Err(_) => {
                    reply.failed();
                    return true;
                }
            }
        };
        let mut picked = picked;
        for (c, v) in self.choices.iter().zip(&self.choice_values) {
            picked = picked.with_choice(c.id.clone(), v.clone());
        }
        if let Some(f) = self.current_filter.and_then(|i| self.filters.get(i)) {
            picked = picked.with_current_filter(f.clone());
        }
        reply.picked(picked);
        true
    }

    pub fn cancel(&mut self) {
        if let Some(r) = self.reply.take() {
            r.cancelled();
        }
    }

    /// The "Save As" area at the top of a save panel.
    pub fn save_top(&mut self, ui: &mut Ui, r: Rect) {
        let t = ui.theme.clone();
        if self.kind == ChooserKind::SaveFiles {
            let n = self.files.len();
            let l = ui.layout(&format!("Choose a folder to save {n} item{}", if n == 1 { "" } else { "s" }), FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(r.center().x - l.width * 0.5, r.center().y - l.height * 0.5), t.label);
            return;
        }
        let lab = ui.layout("Save As:", FontSpec::regular(13.0), TextOpts::unbounded());
        let fw = (r.w * 0.5).clamp(220.0, 360.0);
        let fx = r.center().x - fw * 0.5 + 30.0;
        ui.text(&lab, pt(fx - 8.0 - lab.width, r.center().y - lab.height * 0.5), t.label);
        let fr = rect(fx, r.center().y - 12.0, fw, 24.0);
        let ring = if self.name_focused { t.accent } else { t.separator };
        if self.name_focused {
            ui.fill(fr.expand(3.0), 9.0, t.accent.with_alpha(0.3));
        }
        ui.fill_bordered(fr, 7.0, t.text_field_bg, ring, 1.0);
        let st = EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
        let resp = self.name.draw(ui, Id::new("panel-name"), fr.inset_xy(8.0, 4.0), &st, self.name_focused);
        if resp.clicked {
            self.name_focused = true;
        }
    }

    /// Bottom bar with filter popup, choices and the buttons.
    pub fn bottom(&mut self, ui: &mut Ui, r: Rect, can_accept: bool) -> Option<PanelAction> {
        let t = ui.theme.clone();
        let mut action = None;
        ui.fill(rect(r.x, r.y, r.w, 0.5), 0.0, t.separator);
        let cy = r.center().y;
        // Buttons, right aligned: Cancel, Accept (default).
        let font = FontSpec::regular(13.0);
        let acc_w = (ui.measure(&self.accept_label, font) + 32.0).max(84.0);
        let can_w = (ui.measure("Cancel", font) + 32.0).max(84.0);
        let ar = rect(r.right() - 16.0 - acc_w, cy - 14.0, acc_w, 28.0);
        let cr = rect(ar.x - 10.0 - can_w, cy - 14.0, can_w, 28.0);
        if button(ui, Id::new("panel-cancel"), cr, "Cancel", false, true) {
            action = Some(PanelAction::Cancel);
        }
        if button(ui, Id::new("panel-accept"), ar, &self.accept_label.clone(), true, can_accept) {
            action = Some(PanelAction::Accept);
        }
        let mut x = r.x + 16.0;
        if self.is_save() {
            let nw = ui.measure("New Folder", font) + 28.0;
            if button(ui, Id::new("panel-newfolder"), rect(x, cy - 14.0, nw, 28.0), "New Folder", false, true) {
                action = Some(PanelAction::NewFolder);
            }
            x += nw + 16.0;
        }
        // Filter popup.
        if self.filters.len() > 1 || (self.filters.len() == 1 && !self.is_save()) {
            let label = self.current_filter.and_then(|i| self.filters.get(i)).map(|f| f.name.clone()).unwrap_or_else(|| "All Files".into());
            let pw = (ui.measure(&label, font) + 44.0).min(260.0);
            let pr = rect(x, cy - 13.0, pw, 26.0);
            if popup_button(ui, Id::new("panel-filter"), pr, &label) {
                action = Some(PanelAction::FilterMenu(pr));
            }
            x += pw + 12.0;
        }
        // Choices: checkboxes and popups.
        for i in 0..self.choices.len() {
            if x > cr.x - 80.0 {
                break;
            }
            let c = self.choices[i].clone();
            if c.is_checkbox() {
                let on = self.choice_values[i] == "true";
                let l = ui.layout(&c.label, FontSpec::regular(12.0), TextOpts::single_line(200.0, Truncate::End));
                let br = rect(x, cy - 8.0, 16.0, 16.0);
                let resp = ui.interact(Id::new(("panel-choice", i)), rect(x, cy - 10.0, 22.0 + l.width, 20.0), Sense::CLICK);
                if on {
                    ui.fill(br, 4.0, t.accent);
                    crate::chrome::symbol(ui, "checkmark", br.center(), 10.0, Color::WHITE);
                } else {
                    ui.fill_bordered(br, 4.0, t.control_fill, t.separator, 1.0);
                }
                ui.text(&l, pt(x + 22.0, cy - l.height * 0.5), t.label);
                if resp.clicked {
                    self.choice_values[i] = if on { "false".into() } else { "true".into() };
                }
                x += 34.0 + l.width;
            } else {
                let cur = c.options.iter().find(|(id, _)| *id == self.choice_values[i]).map(|(_, l)| l.clone()).unwrap_or_default();
                let l = ui.layout(&format!("{}:", c.label), FontSpec::regular(12.0), TextOpts::unbounded());
                ui.text(&l, pt(x, cy - l.height * 0.5), t.label);
                x += l.width + 6.0;
                let pw = (ui.measure(&cur, font) + 44.0).min(220.0);
                let pr = rect(x, cy - 13.0, pw, 26.0);
                if popup_button(ui, Id::new(("panel-choice-pop", i)), pr, &cur) {
                    action = Some(PanelAction::ChoiceMenu(i, pr));
                }
                x += pw + 12.0;
            }
        }
        action
    }
}

/// Capsule push button. Returns true when clicked.
pub fn button(ui: &mut Ui, id: Id, r: Rect, label: &str, default: bool, enabled: bool) -> bool {
    let t = ui.theme.clone();
    let resp = ui.interact(id, r, if enabled { Sense::CLICK } else { Sense::BLOCK });
    let press = ui.anim_bool(id.with("p"), resp.held && enabled, Spring::QUICK);
    let (fill, col) = if default && enabled { (t.accent, Color::WHITE) } else { (t.control_fill, t.label) };
    let fill = if press > 0.0 { fill.mul_alpha(1.0 - 0.2 * press) } else { fill };
    let alpha = if enabled { 1.0 } else { 0.45 };
    ui.fill(r, r.h * 0.5, fill.mul_alpha(alpha));
    let l = ui.layout(label, FontSpec::regular(13.0), TextOpts::single_line(r.w - 12.0, Truncate::End));
    ui.text(&l, pt(r.center().x - l.width * 0.5, r.center().y - l.height * 0.5), col.mul_alpha(alpha));
    enabled && resp.clicked
}

/// Pop-up button (label + up/down chevrons). Returns true when pressed.
pub fn popup_button(ui: &mut Ui, id: Id, r: Rect, label: &str) -> bool {
    let t = ui.theme.clone();
    let resp = ui.interact(id, r, Sense::CLICK);
    ui.fill(r, 7.0, if resp.held { t.control_fill_pressed } else { t.control_fill });
    let l = ui.layout(label, FontSpec::regular(13.0), TextOpts::single_line(r.w - 34.0, Truncate::End));
    ui.text(&l, pt(r.x + 10.0, r.center().y - l.height * 0.5), t.label);
    crate::chrome::symbol(ui, "chevron.up.down", pt(r.right() - 13.0, r.center().y), 10.0, t.secondary);
    resp.pressed
}

fn panel_state_path() -> Option<PathBuf> {
    crate::prefs::state_dir().map(|d| d.join("panel-folders.toml"))
}

/// Last folder used by an app in a panel (per app id, like macOS).
pub fn last_folder(app_id: &str) -> Option<PathBuf> {
    let s = std::fs::read_to_string(panel_state_path()?).ok()?;
    let t: toml::Table = toml::from_str(&s).ok()?;
    let key = if app_id.is_empty() { "_" } else { app_id };
    t.get(key)?.as_str().map(PathBuf::from).filter(|p| p.is_dir())
}

fn remember_folder(app_id: &str, folder: &Path) {
    let Some(path) = panel_state_path() else { return };
    let mut t: toml::Table = std::fs::read_to_string(&path).ok().and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
    let key = if app_id.is_empty() { "_" } else { app_id };
    t.insert(key.to_string(), toml::Value::String(folder.to_string_lossy().into_owned()));
    if let Ok(s) = toml::to_string(&t) {
        let _ = crate::prefs::write_atomic(&path, s.as_bytes());
    }
}
