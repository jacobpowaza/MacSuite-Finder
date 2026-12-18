//! "Go to Folder…" (⇧⌘G) and "Connect to Server…": a sheet over the browser window with an
//! address field and a list under it (path completions or recent servers).
//!
//! Completions are read on a worker thread (a folder can be on a slow mount); the sheet shows
//! the results for the text they were computed for.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gfx::{Color, FontSpec, TextOpts, Truncate, pt, rect};
use platform::Key;
use ui::anim::Spring;
use ui::{Id, Sense, TextEdit, Ui};

pub enum GoSheet {
    Folder(FolderSheet),
    Server(Box<crate::servers::ServerSheet>),
}

impl GoSheet {
    pub fn ui(&mut self, ui:&mut Ui, win:gfx::Rect, list:&desktop::servers::ServerList) -> GoOutcome {
        match self {
            Self::Folder(sheet) => sheet.ui(ui,win),
            Self::Server(sheet) => sheet.ui(ui,win,list),
        }
    }
}

pub enum GoOutcome {
    None,
    Cancel,
    /// Go to this (expanded) path.
    Go(PathBuf),
    /// Connect to this server address.
    Connect(crate::servers::Request),
    Menu(crate::commands::MenuRequest),
    Favorite(String),
}

type Completions = Arc<Mutex<Option<(String, Vec<(String, bool)>)>>>;

pub struct FolderSheet {
    edit: TextEdit,
    /// Highlighted row of the list, if the user moved into it.
    sel: Option<usize>,
    completions: Completions,
    asked: String,
    redraw: Arc<dyn Fn() + Send + Sync>,
    opened: Option<f64>,
    closing: Option<(f64, bool)>,
}

const W: f32 = 460.0;
const PAD: f32 = 16.0;
const RADIUS: f32 = 22.0;
const ROW: f32 = 26.0;
const MAX_ROWS: usize = 10;

static RECENT_FOLDERS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn remember(list: &Mutex<Vec<String>>, s: &str) {
    if let Ok(mut v) = list.lock() {
        v.retain(|x| x != s);
        v.insert(0, s.to_string());
        v.truncate(MAX_ROWS);
    }
}

/// `~` and `~/…` expand to the home folder.
pub fn expand(text: &str) -> PathBuf {
    let home = crate::model::home_dir().unwrap_or_else(|| PathBuf::from("/"));
    if text == "~" {
        home
    } else if let Some(rest) = text.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(text)
    }
}

/// Entries of the folder `text` points into whose names start with its last component
/// (folders first), as full texts to put in the field (worker thread).
fn complete(text: &str) -> Vec<(String, bool)> {
    if text.is_empty() {
        return Vec::new();
    }
    let (dir_text, prefix) = match text.rfind('/') {
        Some(i) => (&text[..=i], &text[i + 1..]),
        None if text == "~" => return vec![("~/".into(), true)],
        None => return Vec::new(),
    };
    let dir = expand(dir_text.trim_end_matches('/'));
    let dir = if dir.as_os_str().is_empty() { PathBuf::from("/") } else { dir };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let lower = prefix.to_lowercase();
    let mut v: Vec<(String, bool)> = rd
        .flatten()
        .take(5000)
        .filter_map(|d| {
            let name = d.file_name().to_string_lossy().into_owned();
            if !name.to_lowercase().starts_with(&lower) || (name.starts_with('.') && !prefix.starts_with('.')) {
                return None;
            }
            let is_dir = d.path().is_dir();
            Some((format!("{dir_text}{name}{}", if is_dir { "/" } else { "" }), is_dir))
        })
        .collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v.truncate(MAX_ROWS);
    v
}

impl FolderSheet {
    pub fn new(redraw: Arc<dyn Fn() + Send + Sync>) -> Self {
        let edit = TextEdit::new(String::new());
        Self { edit, sel: None, completions: Arc::new(Mutex::new(None)), asked: String::new(), redraw, opened: None, closing: None }
    }

    /// Rows under the field: completions for the typed path, else recent entries.
    fn rows(&mut self) -> Vec<(String, bool)> {
        let text = self.edit.text.clone();
        if text.is_empty() {
            let list = &RECENT_FOLDERS;
            return list.lock().map(|v| v.iter().map(|s| (s.clone(), true)).collect()).unwrap_or_default();
        }
        if self.asked != text {
            self.asked = text.clone();
            self.sel = None;
            let slot = self.completions.clone();
            let redraw = self.redraw.clone();
            std::thread::Builder::new()
                .name("complete".into())
                .spawn(move || {
                    let r = complete(&text);
                    if let Ok(mut g) = slot.lock() {
                        *g = Some((text, r));
                    }
                    redraw();
                })
                .ok();
        }
        match self.completions.lock().ok().and_then(|g| g.clone()) {
            Some((q, r)) if q == self.edit.text => r,
            _ => Vec::new(),
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, win: gfx::Rect) -> GoOutcome {
        let now = ui.time();
        let first_frame = self.opened.is_none();
        self.opened.get_or_insert(now);
        let id = Id::new("gosheet");
        let t = ui.theme.clone();
        let rows = self.rows();

        let mut accept = false;
        let mut cancel = false;
        if !first_frame && self.closing.is_none() {
            for k in ui.input.keys.clone() {
                match k.key {
                    Key::Down if !rows.is_empty() => self.sel = Some(self.sel.map_or(0, |s| (s + 1).min(rows.len() - 1))),
                    Key::Up => self.sel = self.sel.and_then(|s| s.checked_sub(1)),
                    Key::Tab => {
                        if let Some((s, _)) = rows.get(self.sel.unwrap_or(0)) {
                            self.edit.set_text(s.clone());

                        }
                    }
                    _ => {}
                }
            }
            let r = self.edit.handle_keys(ui);
            if r.submitted {
                accept = true;
            } else if r.cancelled {
                cancel = true;
            }
        }

        ui.interact(id.with("scrim"), win, Sense::CLICK);
        let appear = ui.anim_from(id.with("appear"), 0.0, if self.closing.is_some() { 0.0 } else { 1.0 }, Spring::QUICK);
        ui.fill(win, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.18 * appear));

        let shown = rows.len().min(MAX_ROWS);
        let list_h = if shown > 0 { shown as f32 * ROW + 12.0 } else { 0.0 };
        let title = "Go to Folder";
        let h = PAD + 28.0 + 30.0 + list_h + PAD;
        let scale = 0.94 + 0.06 * appear;
        let panel = rect(win.center().x - W * 0.5, win.y + 70.0, W, h).scale_about_center(scale);
        ui.push_opacity(appear.clamp(0.0, 1.0));
        ui.shadow(panel, RADIUS, pt(0.0, 18.0), 34.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if t.is_dark() { 0.55 } else { 0.28 }));
        let mut g = t.glass_menu();
        g.tint = t.menu_fill.with_alpha(0.94);
        ui.glass(panel, RADIUS, &g);
        ui.glass_barrier();
        ui.fill_bordered(panel, RADIUS, Color::TRANSPARENT, t.menu_rim, 1.0);
        ui.interact(id.with("panel"), panel, Sense::BLOCK);

        let x0 = panel.x + PAD;
        let mut y = panel.y + PAD;
        let tl = ui.layout(title, FontSpec::bold(13.0), TextOpts::unbounded());
        ui.text(&tl, pt(x0, y + 10.0 - tl.height * 0.5), t.label);
        y += 28.0;
        let field = rect(x0, y, W - PAD * 2.0, 28.0);
        let placeholder = "Enter a path";
        crate::widgets::text_field(ui, id.with("field"), field, &mut self.edit, true, placeholder);
        y += 30.0;

        let mut clicked = None;
        if shown > 0 {
            y += 6.0;
            for (i, (text, is_dir)) in rows.iter().take(MAX_ROWS).enumerate() {
                let rr = rect(x0 - 6.0, y, W - PAD * 2.0 + 12.0, ROW);
                let resp = ui.interact(id.with(("row", i)), rr, Sense::CLICK);
                let hl = self.sel == Some(i) || resp.hovered;
                if hl {
                    ui.fill(rr, 6.0, t.accent);
                }
                let col = if hl { Color::WHITE } else { t.label };
                let sym = if *is_dir { "folder" } else { "doc" };
                crate::chrome::symbol(ui, sym, pt(rr.x + 17.0, rr.center().y), 15.0, if hl { Color::WHITE } else { t.accent });
                let l = ui.layout(text, FontSpec::regular(13.0), TextOpts::single_line(rr.w - 44.0, Truncate::Middle));
                ui.text(&l, pt(rr.x + 32.0, rr.center().y - l.height * 0.5), col);
                if resp.clicked {
                    clicked = Some(i);
                }
                y += ROW;
            }
        }
        if let Some(i) = clicked {
            self.edit.set_text(rows[i].0.clone());

            self.sel = None;
            if !rows[i].1 {
                accept = true;
            }
        }
        ui.pop_opacity();

        if accept && self.sel.is_some() && let Some((s, _)) = self.sel.and_then(|i| rows.get(i)) {
            self.edit.set_text(s.clone());
        }
        if accept && self.edit.text.trim().is_empty() {
            accept = false;
        }
        if self.closing.is_none() && (accept || cancel) {
            self.closing = Some((now, accept));
        }
        if let Some((at, ok)) = self.closing {
            if now - at > 0.12 {
                let text = self.edit.text.trim().to_string();
                return if !ok {
                    GoOutcome::Cancel
                } else {
                    remember(&RECENT_FOLDERS, &text);
                    GoOutcome::Go(expand(&text))
                };
            }
            ui.redraw_in(0.13);
        }
        GoOutcome::None
    }
}

/// Whether `p` names something the user can go to, and whether it is a folder (worker thread).
pub fn probe(p: &Path) -> Option<bool> {
    std::fs::metadata(p).ok().map(|m| m.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_folder_contents() {
        let dir = std::env::temp_dir().join(format!("gosheet-test-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Projects")).unwrap();
        std::fs::write(dir.join("Pictures.txt"), b"x").unwrap();
        std::fs::create_dir_all(dir.join(".private")).unwrap();
        let base = format!("{}/", dir.display());
        let r = complete(&format!("{base}p"));
        assert_eq!(r, vec![(format!("{base}Projects/"), true), (format!("{base}Pictures.txt"), false)]);
        assert!(complete(&format!("{base}.")).iter().any(|(s, _)| s.ends_with(".private/")));
        assert!(!complete(&base).iter().any(|(s, _)| s.contains(".private")));
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(expand("~"), crate::model::home_dir().unwrap());
    }
}
