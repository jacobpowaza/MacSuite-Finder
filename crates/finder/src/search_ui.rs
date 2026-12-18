//! Search in a browser window: the toolbar field, the scope bar and the content-match results.
//!
//! The default looks like Finder: type in the toolbar field, results replace the folder, the
//! scope bar chooses "This Computer" or the folder the search started in. Power-user options
//! (match mode, case, whole word, hidden files, contents search with line context) live in the
//! scope bar's options menu and a Name/Contents switch, so they stay out of the way.

use std::path::{Path, PathBuf};

use gfx::{Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use search::{CaseMode, FileMatches, GrepMode, GrepQuery, MatchMode, QueryOptions};
use ui::anim::Spring;
use ui::{EditStyle, Id, Scroller, Sense, TextEdit, Ui};

use crate::model::display_name;
use crate::sidebar::Place;

pub const SCOPE_H: f32 = 34.0;
pub const FIELD_W: f32 = 220.0;
const DEBOUNCE: f64 = 0.15;

/// A query the app should run for a window.
#[derive(Clone, Debug)]
pub struct SearchRequest {
    pub generation: u64,
    pub text: String,
    pub options: QueryOptions,
    /// `None` = everywhere (indexed locations).
    pub folder: Option<PathBuf>,
    pub contents: bool,
}

impl SearchRequest {
    pub fn grep_query(&self) -> GrepQuery {
        let mode = match self.options.mode {
            MatchMode::Regex => GrepMode::Regex,
            MatchMode::Fuzzy => GrepMode::Fuzzy,
            _ => GrepMode::Literal,
        };
        GrepQuery { pattern: self.text.clone(), mode, case: self.options.case, whole_word: self.options.whole_word, context: Some(2), hidden: self.options.include_hidden, ..Default::default() }
    }

    pub fn scope(&self) -> search::Scope {
        match &self.folder {
            Some(f) => search::Scope::folder(f.clone()),
            None => search::Scope::Everywhere,
        }
    }
}

pub struct SearchState {
    pub edit: TextEdit,
    pub focused: bool,
    /// Where the search started (restored when it ends).
    pub prev: Place,
    pub root: PathBuf,
    pub this_folder: bool,
    pub contents: bool,
    pub options: QueryOptions,
    pub generation: u64,
    sent: Option<(String, bool, bool, QueryOptions)>,
    changed_at: Option<f64>,
    pub total: usize,
    pub done: bool,
    pub warnings: Vec<String>,
    /// Content search results.
    pub files: Vec<FileMatches>,
    pub grep_scroll: Scroller,
    pub grep_sel: Option<(usize, usize)>,
    pub grep_note: Option<String>,
    icon_cache: ahash::AHashMap<PathBuf, Option<fsx::Entry>>,
}

pub enum ScopeAction {
    OptionsMenu(Rect),
    Save,
}

impl SearchState {
    pub fn new(prev: Place, root: PathBuf, generation: u64) -> SearchState {
        // Like Finder: search the current folder when started from one, else everywhere.
        let this_folder = matches!(prev, Place::Path(_));
        SearchState {
            edit: TextEdit::new(String::new()),
            focused: true,
            prev,
            root,
            this_folder,
            contents: false,
            options: QueryOptions { limit: 2000, ..Default::default() },
            generation,
            sent: None,
            changed_at: None,
            total: 0,
            done: true,
            warnings: Vec::new(),
            files: Vec::new(),
            grep_scroll: Scroller::new(),
            grep_sel: None,
            grep_note: None,
            icon_cache: ahash::AHashMap::new(),
        }
    }

    /// Whether a query has been run (the listing shows results, not the folder).
    pub fn sent_any(&self) -> bool {
        self.sent.is_some()
    }

    pub fn forget_sent(&mut self) {
        self.sent = None;
        self.changed_at = None;
        self.done = true;
        self.total = 0;
        self.files.clear();
    }

    pub fn text(&self) -> &str {
        self.edit.text.trim()
    }

    pub fn is_empty(&self) -> bool {
        self.text().is_empty()
    }

    /// Mark the query as changed (debounced).
    pub fn touch(&mut self, now: f64) {
        self.changed_at = Some(now);
    }

    /// The request to run now, if the query changed and the debounce elapsed.
    pub fn due(&mut self, ui: &mut Ui, next_generation: impl FnOnce() -> u64) -> Option<SearchRequest> {
        let t0 = self.changed_at?;
        let now = ui.time();
        if now - t0 < DEBOUNCE {
            ui.redraw_in(DEBOUNCE - (now - t0));
            return None;
        }
        self.changed_at = None;
        let key = (self.text().to_string(), self.this_folder, self.contents, self.options.clone());
        if self.sent.as_ref() == Some(&key) || key.0.is_empty() {
            return None;
        }
        self.sent = Some(key);
        self.generation = next_generation();
        self.done = false;
        self.total = 0;
        self.files.clear();
        self.grep_sel = None;
        self.grep_note = None;
        self.grep_scroll = Scroller::new();
        Some(SearchRequest { generation: self.generation, text: self.text().to_string(), options: self.options.clone(), folder: if self.this_folder { Some(self.root.clone()) } else { None }, contents: self.contents })
    }

    /// Force the current query to be re-run (scope/options changed).
    pub fn rerun(&mut self, now: f64) {
        self.sent = None;
        self.changed_at = Some(now - DEBOUNCE);
    }

    /// The toolbar field. Returns true when the clear button emptied it.
    pub fn field(&mut self, ui: &mut Ui, r: Rect) -> bool {
        let t = ui.theme.clone();
        let mut g = t.glass_control();
        g.fade_bottom = 0.0;
        ui.glass(r, r.h * 0.5, &g);
        if self.focused {
            ui.fill_bordered(r.expand(1.5), r.h * 0.5 + 1.5, Color::TRANSPARENT, t.accent.with_alpha(0.55), 2.5);
        }
        crate::chrome::symbol(ui, "magnifyingglass", pt(r.x + 16.0, r.center().y), 13.0, t.secondary);
        let tr = Rect::from_ltrb(r.x + 30.0, r.y + 7.0, r.right() - 28.0, r.bottom() - 7.0);
        if self.edit.text.is_empty() {
            let l = ui.layout("Search", FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(tr.x, r.center().y - l.height * 0.5), t.tertiary);
        }
        let st = EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
        let resp = self.edit.draw(ui, Id::new("search-field"), tr, &st, self.focused);
        if resp.clicked {
            self.focused = true;
        }
        let mut cleared = false;
        if !self.edit.text.is_empty() {
            let cr = rect(r.right() - 24.0, r.center().y - 8.0, 16.0, 16.0);
            let c = ui.interact(Id::new("search-clear"), cr, Sense::CLICK);
            crate::chrome::symbol(ui, "xmark.circle.fill", cr.center(), 14.0, if c.hovered { t.label } else { t.tertiary });
            if c.clicked {
                self.edit.set_text(String::new());
                cleared = true;
            }
        }
        cleared
    }

    /// The scope bar under the toolbar.
    pub fn scope_bar(&mut self, ui: &mut Ui, r: Rect) -> Option<ScopeAction> {
        let t = ui.theme.clone();
        let mut action = None;
        let cy = r.center().y;
        let font = FontSpec::medium(12.0);
        let lab = ui.layout("Search:", FontSpec::regular(12.0), TextOpts::unbounded());
        ui.text(&lab, pt(r.x + 12.0, cy - lab.height * 0.5), t.secondary);
        let mut x = r.x + 18.0 + lab.width;
        let folder_label = format!("“{}”", display_name(&self.root));
        let can_folder = self.root.is_dir();
        let options: Vec<(String, bool, bool)> = vec![("This Computer".into(), !self.this_folder, true), (folder_label, self.this_folder, can_folder)];
        let now = ui.time();
        for (i, (label, on, enabled)) in options.into_iter().enumerate() {
            if !enabled {
                continue;
            }
            let w = ui.measure(&label, font) + 20.0;
            let pr = rect(x, cy - 11.0, w, 22.0);
            let resp = ui.interact(Id::new(("scope", i)), pr, Sense::CLICK);
            if on {
                ui.fill(pr, 11.0, t.accent.with_alpha(0.22));
            } else if resp.hovered {
                ui.fill(pr, 11.0, t.hover_fill);
            }
            let l = ui.layout(&label, font, TextOpts::single_line(220.0, Truncate::Middle));
            ui.text(&l, pt(pr.center().x - l.width * 0.5, cy - l.height * 0.5), if on { t.accent } else { t.label });
            if resp.clicked && !on {
                self.this_folder = i == 1;
                self.rerun(now);
            }
            x += w + 6.0;
        }

        // Right: Name / Contents, options, Save.
        let mut rx = r.right() - 10.0;
        let save_w = ui.measure("Save", FontSpec::regular(12.0)) + 22.0;
        rx -= save_w;
        let sr = rect(rx, cy - 11.0, save_w, 22.0);
        let sresp = ui.interact(Id::new("search-save"), sr, Sense::CLICK);
        ui.fill(sr, 11.0, if sresp.hovered { t.control_fill_pressed } else { t.control_fill });
        let sl = ui.layout("Save", FontSpec::regular(12.0), TextOpts::unbounded());
        ui.text(&sl, pt(sr.center().x - sl.width * 0.5, cy - sl.height * 0.5), t.label);
        if sresp.clicked && !self.is_empty() {
            action = Some(ScopeAction::Save);
        }
        rx -= 8.0 + 26.0;
        let or = rect(rx, cy - 11.0, 26.0, 22.0);
        let oresp = ui.interact(Id::new("search-opts"), or, Sense::CLICK);
        if oresp.hovered || oresp.held {
            ui.fill(or, 11.0, t.hover_fill);
        }
        let custom = self.options.mode != MatchMode::Substring || self.options.case != CaseMode::Insensitive || self.options.whole_word || self.options.include_hidden == Some(true);
        crate::chrome::symbol(ui, "ellipsis.circle", or.center(), 14.0, if custom { t.accent } else { t.secondary });
        if oresp.pressed {
            action = Some(ScopeAction::OptionsMenu(or));
        }
        let segs = ["Name", "Contents"];
        let sw: Vec<f32> = segs.iter().map(|s| ui.measure(s, font) + 20.0).collect();
        let total: f32 = sw.iter().sum();
        rx -= 8.0 + total;
        let mut sx = rx;
        ui.fill(rect(rx - 2.0, cy - 12.0, total + 4.0, 24.0), 12.0, t.control_fill);
        for (i, s) in segs.iter().enumerate() {
            let pr = rect(sx, cy - 10.0, sw[i], 20.0);
            let on = (i == 1) == self.contents;
            let resp = ui.interact(Id::new(("search-kind", i)), pr, Sense::CLICK);
            let k = ui.anim(Id::new(("search-kind-on", i)), if on { 1.0 } else { 0.0 }, Spring::QUICK);
            if k > 0.01 {
                ui.fill(pr, 10.0, t.window_bg.mul_alpha(k));
            }
            let l = ui.layout(s, font, TextOpts::unbounded());
            ui.text(&l, pt(pr.center().x - l.width * 0.5, cy - l.height * 0.5), t.label);
            if resp.clicked && !on {
                self.contents = i == 1;
                self.rerun(now);
            }
            sx += sw[i];
        }
        // Result count (subtle).
        if !self.is_empty() {
            let status = if !self.done {
                "Searching…".to_string()
            } else if self.contents {
                let n: usize = self.files.iter().map(|f| f.matches.len()).sum();
                format!("{} match{} in {} file{}", crate::fmt::grouped(n as u64), if n == 1 { "" } else { "es" }, self.files.len(), if self.files.len() == 1 { "" } else { "s" })
            } else {
                format!("{} result{}", crate::fmt::grouped(self.total as u64), if self.total == 1 { "" } else { "s" })
            };
            let l = ui.layout(&status, FontSpec::regular(11.0), TextOpts::unbounded());
            let lx = rx - 12.0 - l.width;
            if lx > x + 8.0 {
                ui.text(&l, pt(lx, cy - l.height * 0.5), t.tertiary);
            }
        }
        action
    }

    /// Content search results: files with their matching lines and context.
    /// Returns (path, line, column) to open when a line is activated.
    pub fn grep_view(&mut self, ui: &mut Ui, area: Rect, top: f32, bottom: f32, focused: bool) -> Option<(PathBuf, u64, usize)> {
        let t = ui.theme.clone();
        const ROW: f32 = 20.0;
        const HEAD: f32 = 28.0;
        let mut h = top + 8.0;
        for f in &self.files {
            h += HEAD + f.matches.len() as f32 * ROW + 6.0;
        }
        h += bottom + 8.0;
        let sid = Id::new("grep-scroll");
        self.grep_scroll.update(ui, sid, area, Size::new(area.w, h));
        let off = self.grep_scroll.offset().y;
        let mut y = area.y + top + 8.0 - off;
        let mono = FontSpec::mono(12.0);
        let mut open = None;
        ui.push_clip(area, 0.0);
        if self.files.is_empty() && self.done && !self.is_empty() {
            let msg = self.grep_note.clone().unwrap_or_else(|| "No Results".into());
            let l = ui.layout(&msg, FontSpec::regular(13.0), TextOpts::unbounded());
            ui.text(&l, pt(area.center().x - l.width * 0.5, area.y + top + 60.0), t.secondary);
        }
        for fi in 0..self.files.len() {
            let f = self.files[fi].clone();
            let block_h = HEAD + f.matches.len() as f32 * ROW + 6.0;
            if y + block_h < area.y || y > area.bottom() {
                y += block_h;
                continue;
            }
            // File header: icon, name, folder, count.
            let name = f.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let ic = rect(area.x + 14.0, y + 6.0, 16.0, 16.0);
            let entry = self.icon_cache.entry(f.path.clone()).or_insert_with(|| fsx::Entry::from_path(&f.path).ok()).clone();
            if let Some(e) = entry {
                crate::icons::draw_entry_icon(ui, &e, ic, 1.0);
            }
            let nl = ui.layout(&name, FontSpec::semibold(13.0), TextOpts::single_line(area.w * 0.4, Truncate::Middle));
            ui.text(&nl, pt(area.x + 36.0, y + 14.0 - nl.height * 0.5), t.label);
            let dir = f.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            let dl = ui.layout(&dir, FontSpec::regular(11.0), TextOpts::single_line((area.w - nl.width - 120.0).max(40.0), Truncate::Start));
            ui.text(&dl, pt(area.x + 44.0 + nl.width, y + 14.0 - dl.height * 0.5), t.tertiary);
            let cnt = format!("{}{}", f.matches.len(), if f.truncated { "+" } else { "" });
            let cl = ui.layout(&cnt, FontSpec::medium(11.0), TextOpts::unbounded());
            let cr = rect(area.right() - 22.0 - cl.width - 10.0, y + 6.0, cl.width + 12.0, 16.0);
            ui.fill(cr, 8.0, t.control_fill);
            ui.text(&cl, pt(cr.center().x - cl.width * 0.5, cr.center().y - cl.height * 0.5), t.secondary);
            y += HEAD;
            let paths_and_lines: Vec<(u64, usize, String, Vec<std::ops::Range<usize>>)> = f.matches.iter().map(|m| (m.line_number, m.column, m.line.clone(), m.ranges.clone())).collect();
            let fpath = f.path.clone();
            for (li, (ln, col, line, ranges)) in paths_and_lines.into_iter().enumerate() {
                let rr = rect(area.x + 8.0, y, area.w - 16.0, ROW);
                let resp = ui.interact(Id::new(("grep-line", fi, li)), rr, Sense::CLICK);
                let sel = self.grep_sel == Some((fi, li));
                if sel {
                    ui.fill(rr, 5.0, if focused { t.selection } else { t.selection_unfocused });
                } else if resp.hovered {
                    ui.fill(rr, 5.0, t.hover_fill);
                }
                let fg = if sel && focused { Color::WHITE } else { t.label };
                let nl = ui.layout(&ln.to_string(), mono, TextOpts::unbounded());
                ui.text(&nl, pt(area.x + 66.0 - nl.width, y + ROW * 0.5 - nl.height * 0.5), if sel && focused { Color::WHITE } else { t.tertiary });
                // Trim leading whitespace and keep the first match in view.
                let lead = line.len() - line.trim_start().len();
                let first = ranges.first().map(|r| r.start).unwrap_or(0);
                let start = if first > lead + 60 { line.floor_char_boundary(first - 40) } else { lead };
                let shown = &line[start..];
                let tx = area.x + 78.0;
                let tl = ui.layout(shown, mono, TextOpts::single_line(area.right() - tx - 16.0, Truncate::End));
                // Highlight matched ranges behind the text.
                for r in &ranges {
                    if r.start < start || r.end > line.len() {
                        continue;
                    }
                    let a = ui.measure(&line[start..r.start], mono);
                    let b = ui.measure(&line[start..r.end], mono);
                    if tx + a > area.right() - 16.0 {
                        continue;
                    }
                    ui.fill(rect(tx + a - 1.0, y + 2.0, (b - a + 2.0).min(area.right() - 16.0 - tx - a), ROW - 4.0), 3.0, Color::rgba(1.0, 0.85, 0.2, if sel && focused { 0.55 } else { 0.42 }));
                }
                ui.text(&tl, pt(tx, y + ROW * 0.5 - tl.height * 0.5), fg);
                if resp.pressed {
                    self.grep_sel = Some((fi, li));
                    self.focused = false;
                }
                if resp.clicked && ui.input.click_count >= 2 {
                    open = Some((fpath.clone(), ln, col));
                }
                y += ROW;
            }
            y += 6.0;
        }
        ui.pop_clip();
        self.grep_scroll.scrollbars(ui, sid, (top, bottom));
        open
    }

    /// Arrow keys / Return in the content results.
    pub fn grep_key(&mut self, key: &platform::Key) -> Option<(PathBuf, u64, usize)> {
        use platform::Key;
        let flat: Vec<(usize, usize)> = self.files.iter().enumerate().flat_map(|(fi, f)| (0..f.matches.len()).map(move |li| (fi, li))).collect();
        if flat.is_empty() {
            return None;
        }
        let cur = self.grep_sel.and_then(|s| flat.iter().position(|x| *x == s));
        match key {
            Key::Down => self.grep_sel = Some(flat[cur.map(|c| (c + 1).min(flat.len() - 1)).unwrap_or(0)]),
            Key::Up => self.grep_sel = Some(flat[cur.map(|c| c.saturating_sub(1)).unwrap_or(0)]),
            Key::Enter => {
                let (fi, li) = self.grep_sel?;
                let f = &self.files[fi];
                let m = &f.matches[li];
                return Some((f.path.clone(), m.line_number, m.column));
            }
            _ => {}
        }
        None
    }
}

/// Options menu for the search scope bar.
pub fn options_menu(o: &QueryOptions) -> Vec<ui::menu::MenuItem<crate::commands::Cmd>> {
    use crate::commands::Cmd;
    use ui::menu::MenuItem;
    let modes = [(MatchMode::Substring, "Contains"), (MatchMode::Fuzzy, "Fuzzy"), (MatchMode::Glob, "Wildcards (* ?)"), (MatchMode::Regex, "Regular Expression"), (MatchMode::Exact, "Exact Name")];
    let mut v = vec![MenuItem::Header("Match".into())];
    for (i, (m, label)) in modes.iter().enumerate() {
        v.push(MenuItem::action(*label, Cmd::SearchMode(i as u8)).checked(o.mode == *m));
    }
    v.push(MenuItem::Separator);
    v.push(MenuItem::action("Case Sensitive", Cmd::SearchToggle(0)).checked(o.case == CaseMode::Sensitive));
    v.push(MenuItem::action("Whole Words", Cmd::SearchToggle(1)).checked(o.whole_word));
    v.push(MenuItem::action("Include Hidden Files", Cmd::SearchToggle(2)).checked(o.include_hidden == Some(true)));
    v
}

pub fn mode_from_index(i: u8) -> MatchMode {
    match i {
        1 => MatchMode::Fuzzy,
        2 => MatchMode::Glob,
        3 => MatchMode::Regex,
        4 => MatchMode::Exact,
        _ => MatchMode::Substring,
    }
}

/// Launch an editor at a line (falls back to the default app for the file).
pub fn open_at_line(path: &Path, line: u64, column: usize) -> Result<(), String> {
    match search::open_at_line(path, line, column) {
        Some(cmd) => {
            let mut c = if cmd.terminal {
                let term = std::env::var("TERMINAL").unwrap_or_else(|_| "xdg-terminal-exec".into());
                let mut c = std::process::Command::new(term);
                c.arg("-e").arg(&cmd.program).args(&cmd.args);
                c
            } else {
                let mut c = std::process::Command::new(&cmd.program);
                c.args(&cmd.args);
                c
            };
            c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
            c.spawn().map(|_| ()).map_err(|e| format!("The editor “{}” couldn’t be opened: {e}", cmd.program))
        }
        None => std::process::Command::new("xdg-open").arg(path).spawn().map(|_| ()).map_err(|e| e.to_string()),
    }
}
