//! Get Info window (⌘I): header, Tags, General, More Info, Name & Extension, Comments,
//! Open with, Preview and Sharing & Permissions, each a disclosure section.
//!
//! Edits apply immediately like Finder: the name renames on Return, comments are stored in the
//! `user.xdg.comment` extended attribute, permission popups chmod the item. Folder sizes are
//! computed on a worker thread.

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use gfx::{Color, FontSpec, Rect, Size, TextOpts, Truncate, pt, rect};
use platform::Key;
use ui::anim::Spring;
use ui::{EditStyle, Id, Request, Scroller, Sense, TextEdit, Ui};

use crate::chrome::{symbol, traffic_lights};
use crate::model::format_size;

pub struct FolderSize {
    pub generation: u64,
    pub bytes: u64,
    pub items: u64,
    pub done: bool,
}

pub struct GetInfo {
    pub entry: fsx::Entry,
    open: [bool; 7],
    name: TextEdit,
    comment: TextEdit,
    comment_loaded: String,
    focus: Option<u8>,
    scroll: Scroller,
    pub folder_size: Option<(u64, u64, bool)>,
    pub generation: u64,
    cancel: Arc<AtomicBool>,
    pub error: Option<String>,
    /// A rename the app must perform (old path, new name).
    pub rename: Option<(PathBuf, String)>,
    /// Path the item will have once a submitted rename finishes.
    pub pending_path: Option<PathBuf>,
    pub close: bool,
    /// Sharing & Permissions padlock opened: edits of an item the user doesn't own go through
    /// `elevate` (authentication per change, spec §5).
    unlocked: bool,
    /// An authenticated change for the app to run (`elevate::run`), and whether one is running.
    pub elevate: Option<elevate::Request>,
    busy: bool,
    /// A pop-up menu for the app to open (owner / group), anchored in window coordinates.
    pub menu: Option<(Vec<ui::menu::MenuItem<crate::commands::Cmd>>, Rect)>,
}

const W: f32 = 300.0;
const LABEL_W: f32 = 92.0;
const SECTIONS: [&str; 7] = ["General", "More Info", "Name & Extension", "Comments", "Open with", "Preview", "Sharing & Permissions"];

fn read_comment(p: &std::path::Path) -> String {
    xattr::get(p, "user.xdg.comment").ok().flatten().map(|v| String::from_utf8_lossy(&v).into_owned()).unwrap_or_default()
}

pub fn window_size() -> (u32, u32) {
    (W as u32, 640)
}

impl GetInfo {
    pub fn new(entry: fsx::Entry) -> GetInfo {
        let comment = read_comment(&entry.path);
        GetInfo {
            name: TextEdit::new(entry.name.to_string()),
            comment: TextEdit::new(comment.clone()),
            comment_loaded: comment,
            entry,
            open: [true, false, true, false, false, false, true],
            focus: None,
            scroll: Scroller::new(),
            folder_size: None,
            generation: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            error: None,
            rename: None,
            pending_path: None,
            close: false,
            unlocked: false,
            elevate: None,
            busy: false,
            menu: None,
        }
    }

    /// Start counting a folder's size; `post` delivers progress (UI thread wakes per update).
    pub fn start_size(&mut self, post: impl Fn(FolderSize) + Send + 'static) {
        if !self.entry.is_dir() {
            return;
        }
        self.cancel.store(true, Ordering::Relaxed);
        self.cancel = Arc::new(AtomicBool::new(false));
        self.generation += 1;
        let g = self.generation;
        let cancel = self.cancel.clone();
        let root = self.entry.path.to_path_buf();
        std::thread::Builder::new()
            .name("folder-size".into())
            .spawn(move || {
                unsafe {
                    libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                }
                let mut seen = ahash::AHashSet::new();
                let (mut bytes, mut items) = (0u64, 0u64);
                let mut stack = vec![root];
                let mut last = std::time::Instant::now();
                while let Some(d) = stack.pop() {
                    if cancel.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(rd) = std::fs::read_dir(&d) else { continue };
                    for e in rd.flatten() {
                        let Ok(m) = e.metadata() else { continue };
                        items += 1;
                        use std::os::unix::fs::MetadataExt;
                        // Count hard-linked files once.
                        if m.nlink() > 1 && !m.is_dir() && !seen.insert((m.dev(), m.ino())) {
                            continue;
                        }
                        if m.is_dir() {
                            stack.push(e.path());
                        } else {
                            bytes += m.len();
                        }
                    }
                    if last.elapsed().as_millis() > 150 {
                        last = std::time::Instant::now();
                        post(FolderSize { generation: g, bytes, items, done: false });
                    }
                }
                post(FolderSize { generation: g, bytes, items, done: true });
            })
            .ok();
    }

    /// A rename failed: show the current name again.
    pub fn name_reset(&mut self) {
        self.name.set_text(self.entry.name.to_string());
    }

    pub fn deliver_size(&mut self, s: FolderSize) {
        if s.generation == self.generation {
            self.folder_size = Some((s.bytes, s.items, s.done));
        }
    }

    fn save_comment(&mut self) {
        if self.comment.text == self.comment_loaded {
            return;
        }
        let r = if self.comment.text.is_empty() { xattr::remove(&*self.entry.path, "user.xdg.comment") } else { xattr::set(&*self.entry.path, "user.xdg.comment", self.comment.text.as_bytes()) };
        match r {
            Ok(()) => self.comment_loaded = self.comment.text.clone(),
            Err(e) => self.error = Some(format!("The comment couldn’t be saved: {}", fsx::FsError::from_io(&e, &self.entry.path).message)),
        }
    }

    fn size_text(&self) -> String {
        if self.entry.is_dir() {
            match self.folder_size {
                Some((b, n, done)) => format!("{}{} on disk for {} item{}", if done { "" } else { "Calculating… " }, format_size(b), crate::fmt::grouped(n), if n == 1 { "" } else { "s" }),
                None => "Calculating…".into(),
            }
        } else {
            format!("{} ({} bytes)", format_size(self.entry.size), crate::fmt::grouped(self.entry.size))
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, focused: bool) {
        let t = ui.theme.clone();
        let w = ui.size.w;
        let h = ui.size.h;
        let win = rect(0.0, 0.0, w, h);
        let radius = ui::theme::metrics::WINDOW_RADIUS;
        ui.scene.clear = Color::TRANSPARENT;
        crate::chrome::window_frame(ui, win, radius);
        ui.push_clip(win, radius);
        let e = self.entry.clone();
        let bar = 52.0;

        // Keyboard to the focused field.
        let mut submit_name = false;
        match self.focus {
            Some(0) => {
                let r = self.name.handle_keys(ui);
                if r.submitted {
                    submit_name = true;
                } else if r.cancelled {
                    self.name.set_text(e.name.to_string());
                    self.focus = None;
                }
            }
            Some(1) => {
                let r = self.comment.handle_keys(ui);
                if r.submitted || r.cancelled || r.tab.is_some() {
                    self.save_comment();
                    self.focus = None;
                }
            }
            _ => {
                for k in ui.input.keys.clone() {
                    if crate::keymap::matches(&k, &crate::commands::Cmd::CloseTab) || k.key == Key::Escape {
                        self.close = true;
                    }
                }
            }
        }

        let body = Rect::from_ltrb(0.0, bar, w, h);
        let content_h = self.content_height(ui, &e);
        self.scroll.update(ui, Id::new("gi-scroll"), body, Size::new(w, content_h.max(body.h)));
        let off = self.scroll.offset().y;
        ui.push_clip(body, 0.0);
        let mut y = bar + 8.0 - off;
        let x0 = 18.0;
        let cw = w - 36.0;

        // Header: icon, name, size, modified.
        let ir = rect(x0, y, 44.0, 44.0);
        if !crate::thumbs::draw_thumbnail(ui, &e, ir) {
            crate::icons::draw_entry_icon(ui, &e, ir, 1.0);
        }
        let nl = ui.layout(&e.name, FontSpec::bold(13.0), TextOpts::single_line(cw - 120.0, Truncate::Middle));
        ui.text(&nl, pt(x0 + 54.0, y + 4.0), t.label);
        let sz = if e.is_dir() { self.folder_size.map(|(b, _, _)| format_size(b)).unwrap_or_else(|| "--".into()) } else { format_size(e.size) };
        let sl = ui.layout(&sz, FontSpec::regular(13.0), TextOpts::unbounded());
        ui.text(&sl, pt(x0 + cw - sl.width, y + 4.0), t.label);
        let ml = ui.layout(&format!("Modified: {}", crate::fmt::long_date(e.modified)), FontSpec::regular(11.0), TextOpts::single_line(cw - 54.0, Truncate::End));
        ui.text(&ml, pt(x0 + 54.0, y + 24.0), t.secondary);
        y += 56.0;
        ui.fill(rect(x0, y, cw, 0.5), 0.0, t.separator);
        y += 10.0;

        for si in 0..SECTIONS.len() {
            let hr = rect(x0 - 6.0, y, cw + 12.0, 22.0);
            let resp = ui.interact(Id::new(("gi-sec", si)), hr, Sense::CLICK);
            if resp.clicked {
                self.open[si] = !self.open[si];
            }
            let rot = ui.anim(Id::new(("gi-rot", si)), if self.open[si] { 1.0 } else { 0.0 }, Spring::QUICK);
            symbol(ui, if rot > 0.5 { "chevron.down" } else { "chevron.right" }, pt(x0 + 4.0, y + 11.0), 9.0, t.secondary);
            let l = ui.layout(SECTIONS[si], FontSpec::semibold(12.0), TextOpts::unbounded());
            ui.text(&l, pt(x0 + 16.0, y + 11.0 - l.height * 0.5), t.label);
            y += 24.0;
            if !self.open[si] {
                continue;
            }
            match si {
                0 => {
                    let where_ = e.path.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                    let mut rows: Vec<(&str, String)> = vec![("Kind:", e.kind_name()), ("Size:", self.size_text()), ("Where:", where_)];
                    rows.push(("Created:", e.created.map(crate::fmt::long_date).unwrap_or_else(|| "--".into())));
                    rows.push(("Modified:", crate::fmt::long_date(e.modified)));
                    if e.is_symlink {
                        let target = std::fs::read_link(&*e.path).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                        rows.push(("Original:", target));
                    }
                    for (k, v) in rows {
                        y = info_row(ui, x0, y, cw, k, &v);
                    }
                    if !e.is_dir() {
                        let locked = e.mode & 0o222 == 0;
                        y += 4.0;
                        if checkbox(ui, Id::new("gi-locked"), x0 + LABEL_W + 8.0, y, "Locked", locked) {
                            let mut perm = std::fs::Permissions::from_mode(e.mode & 0o7777);
                            let m = if locked { e.mode | 0o200 } else { e.mode & !0o222 };
                            perm.set_mode(m & 0o7777);
                            match std::fs::set_permissions(&*e.path, perm) {
                                Ok(()) => self.entry.mode = (e.mode & !0o7777) | (m & 0o7777),
                                Err(err) => self.error = Some(crate::admin::error_text(fsx::JobKind::SetPermissions, &fsx::FsError::from_io(&err, &e.path), None)),
                            }
                        }
                        y += 22.0;
                    }
                }
                1 => {
                    y = info_row(ui, x0, y, cw, "Last opened:", &crate::fmt::long_date(e.accessed));
                    if e.category() == fsx::mime::Category::Image
                        && let Ok((iw, ih)) = image::image_dimensions(&*e.path)
                    {
                        y = info_row(ui, x0, y, cw, "Dimensions:", &format!("{iw} × {ih}"));
                    }
                }
                2 => {
                    let fr = rect(x0 + 4.0, y, cw - 8.0, 22.0);
                    let focused_field = self.focus == Some(0);
                    ui.fill_bordered(fr, 6.0, t.text_field_bg, if focused_field { t.accent } else { t.separator }, if focused_field { 2.0 } else { 1.0 });
                    let st = EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
                    let r = self.name.draw(ui, Id::new("gi-name"), fr.inset_xy(7.0, 3.0), &st, focused_field);
                    if r.clicked {
                        self.focus = Some(0);
                    }
                    y += 30.0;
                }
                3 => {
                    let fr = rect(x0 + 4.0, y, cw - 8.0, 54.0);
                    let focused_field = self.focus == Some(1);
                    ui.fill_bordered(fr, 6.0, t.text_field_bg, if focused_field { t.accent } else { t.separator }, if focused_field { 2.0 } else { 1.0 });
                    let st = EditStyle { font: FontSpec::regular(12.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: true };
                    let r = self.comment.draw(ui, Id::new("gi-comment"), fr.inset_xy(7.0, 5.0), &st, focused_field);
                    if r.clicked {
                        self.focus = Some(1);
                    }
                    y += 62.0;
                }
                4 => {
                    let app = crate::launch::default_app_name(&e).unwrap_or_else(|| "No application".into());
                    y = info_row(ui, x0, y, cw, "Default:", &app);
                    let note = ui.layout("Use “Open With” in the item’s context menu to choose another app.", FontSpec::regular(11.0), TextOpts { max_width: Some(cw - 8.0), max_lines: 0, truncate: Truncate::None, align: gfx::Align::Left });
                    ui.text(&note, pt(x0 + 4.0, y), t.secondary);
                    y += note.height + 8.0;
                }
                5 => {
                    let pr = rect(x0 + cw * 0.5 - 64.0, y, 128.0, 128.0);
                    if !crate::thumbs::draw_thumbnail(ui, &e, pr) {
                        crate::icons::draw_entry_icon(ui, &e, pr, 1.0);
                    }
                    y += 136.0;
                }
                _ => {
                    y = self.permissions(ui, x0, y, cw);
                }
            }
            y += 6.0;
        }
        if let Some(err) = &self.error {
            let l = ui.layout(err, FontSpec::regular(11.0), TextOpts { max_width: Some(cw), max_lines: 0, truncate: Truncate::None, align: gfx::Align::Left });
            ui.text(&l, pt(x0, y + 4.0), t.sys.red);
        }
        ui.pop_clip();

        // Title bar.
        let mut g = t.glass_control();
        g.fade_bottom = 0.0;
        ui.glass(rect(0.0, 0.0, w, bar), [radius, radius, 0.0, 0.0], &g);
        ui.glass_barrier();
        traffic_lights(ui, focused, false);
        let title = format!("{} Info", e.name);
        let tl = ui.layout(&title, FontSpec::semibold(13.0), TextOpts::single_line(w - 120.0, Truncate::Middle));
        ui.text(&tl, pt(w * 0.5 - tl.width * 0.5 + 20.0, bar * 0.5 - tl.height * 0.5), t.label);
        let drag = ui.interact(Id::new("gi-drag"), rect(80.0, 0.0, w - 80.0, bar), Sense::DRAG);
        if drag.drag_started {
            ui.request(Request::BeginMove);
        }
        ui.pop_clip();

        // Clicking elsewhere commits fields.
        if !ui.input.pressed.is_empty() && self.focus.is_some() {
            let over_field = ui.st.hovered.is_some_and(|h| h == Id::new("gi-name") || h == Id::new("gi-comment"));
            if !over_field {
                if self.focus == Some(1) {
                    self.save_comment();
                } else if self.focus == Some(0) {
                    submit_name = true;
                }
                self.focus = None;
            }
        }
        if submit_name {
            self.focus = None;
            let new = self.name.text.trim().to_string();
            if !new.is_empty() && new != *e.name && !new.contains('/') {
                self.rename = Some((e.path.to_path_buf(), new));
            } else {
                self.name.set_text(e.name.to_string());
            }
        }
    }

    fn content_height(&self, _ui: &mut Ui, _e: &fsx::Entry) -> f32 {
        let mut h = 8.0 + 66.0;
        let est = [150.0, 60.0, 36.0, 68.0, 60.0, 142.0, 140.0];
        for (i, o) in self.open.iter().enumerate() {
            h += 30.0 + if *o { est[i] } else { 0.0 };
        }
        h + 40.0
    }

    /// The padlock is offered for items the user doesn't own, when authentication is installed.
    fn padlock_shown(&self) -> bool {
        crate::admin::available() == Some(true) && self.entry.uid != unsafe { libc::geteuid() }
    }

    /// Queue an authenticated change (run by the app); errors in building it are shown at once.
    fn request(&mut self, r: Result<elevate::Request, elevate::ErrorInfo>) {
        match r {
            Ok(req) => {
                self.elevate = Some(req);
                self.busy = true;
                self.error = None;
            }
            Err(e) => self.error = Some(e.message),
        }
    }

    /// An authenticated change finished: show the item's new state, or why it failed (nothing
    /// when the user dismissed the authentication dialog).
    pub fn elevated_done(&mut self, result: Result<elevate::Completed, elevate::ErrorInfo>) {
        self.busy = false;
        match result {
            Ok(_) => {
                if let Ok(e) = fsx::Entry::from_path(&self.entry.path) {
                    self.entry = e;
                }
            }
            Err(e) if e.code == elevate::ErrorCode::Cancelled => {}
            Err(e) => self.error = Some(e.message),
        }
    }

    /// Owner / group pop-up choice (`Cmd::InfoOwner` / `Cmd::InfoGroup`).
    pub fn choose_account(&mut self, user: Option<u32>, group: Option<u32>) {
        if !self.unlocked || self.busy || (user == Some(self.entry.uid) || group == Some(self.entry.gid)) {
            return;
        }
        let path = self.entry.path.to_path_buf();
        self.request(crate::admin::owner_request(&path, user, group));
    }

    fn permissions(&mut self, ui: &mut Ui, x0: f32, mut y: f32, cw: f32) -> f32 {
        let t = ui.theme.clone();
        let e = self.entry.clone();
        let me = unsafe { libc::geteuid() };
        let padlock = self.padlock_shown();
        if !padlock {
            self.unlocked = false;
        }
        // The owner edits directly; anyone else only through the opened padlock.
        let editable = (me == e.uid || self.unlocked) && !self.busy;
        let elevated = me != e.uid;
        let owner_name = user_name(e.uid);
        let group_name = group_name(e.gid);
        let note = if me == e.uid { "You can read and write" } else if e.mode & 0o004 != 0 { "You can only read" } else { "You have custom access" };
        let l = ui.layout(note, FontSpec::regular(11.0), TextOpts::unbounded());
        ui.text(&l, pt(x0 + 4.0, y), t.secondary);
        y += 20.0;
        let hdr = ["Name", "Privilege"];
        let col2 = x0 + cw * 0.55;
        for (i, hname) in hdr.iter().enumerate() {
            let l = ui.layout(hname, FontSpec::medium(11.0), TextOpts::unbounded());
            ui.text(&l, pt(if i == 0 { x0 + 6.0 } else { col2 }, y), t.secondary);
        }
        y += 18.0;
        let rows = [(format!("{owner_name} (Me)").replace(if me == e.uid { "" } else { " (Me)" }, ""), 6u32), (group_name, 3), ("everyone".to_string(), 0)];
        for (i, (who, shift)) in rows.iter().enumerate() {
            let rr = rect(x0, y, cw, 22.0);
            if i % 2 == 1 {
                ui.fill(rr, 4.0, t.alt_row);
            }
            // With the padlock open, the owner and group names are pop-ups.
            let nr = rect(x0 + 2.0, y + 1.0, col2 - x0 - 10.0, 20.0);
            let account = i < 2 && self.unlocked && elevated && !self.busy;
            let wl = ui.layout(who, FontSpec::regular(12.0), TextOpts::single_line(col2 - x0 - 12.0 - if account { 14.0 } else { 0.0 }, Truncate::End));
            if account {
                let resp = ui.interact(Id::new(("gi-who", i)), nr, Sense::CLICK);
                if resp.hovered {
                    ui.fill(nr, 5.0, t.hover_fill);
                }
                symbol(ui, "chevron.up.down", pt(x0 + 6.0 + wl.width + 9.0, y + 11.0), 9.0, t.secondary);
                if resp.pressed
                    && let Some(acc) = crate::admin::accounts()
                {
                    use crate::commands::Cmd;
                    use ui::menu::MenuItem;
                    let list = if i == 0 { &acc.users } else { &acc.groups };
                    let cur = if i == 0 { e.uid } else { e.gid };
                    let items = list.iter().map(|(id, name)| MenuItem::action(name.clone(), if i == 0 { Cmd::InfoOwner(*id) } else { Cmd::InfoGroup(*id) }).checked(*id == cur)).collect();
                    self.menu = Some((items, nr));
                }
            }
            ui.text(&wl, pt(x0 + 6.0, y + 11.0 - wl.height * 0.5), t.label);
            let bits = (e.mode >> shift) & 0o7;
            let label = match (bits & 4 != 0, bits & 2 != 0) {
                (true, true) => "Read & Write",
                (true, false) => "Read only",
                (false, true) => "Write only (Drop Box)",
                (false, false) => "No Access",
            };
            let pr = rect(col2 - 4.0, y + 1.0, cw - (col2 - x0) + 4.0, 20.0);
            let resp = ui.interact(Id::new(("gi-perm", i)), pr, Sense::CLICK);
            if resp.hovered && editable {
                ui.fill(pr, 5.0, t.hover_fill);
            }
            let pl = ui.layout(label, FontSpec::regular(12.0), TextOpts::unbounded());
            ui.text(&pl, pt(col2, y + 11.0 - pl.height * 0.5), if editable || me == e.uid { t.label } else { t.secondary });
            if editable {
                symbol(ui, "chevron.up.down", pt(pr.right() - 10.0, y + 11.0), 9.0, t.secondary);
            }
            // Clicking cycles Read & Write → Read only → No Access (owner can't lock themselves out).
            if resp.clicked && editable {
                let m = cycle_mode(e.mode, *shift, i == 0, e.is_dir());
                if elevated {
                    let path = e.path.to_path_buf();
                    self.request(crate::admin::mode_request(&path, m & 0o7777));
                } else {
                    match std::fs::set_permissions(&*e.path, std::fs::Permissions::from_mode(m & 0o7777)) {
                        Ok(()) => self.entry.mode = m,
                        Err(err) => self.error = Some(crate::admin::error_text(fsx::JobKind::SetPermissions, &fsx::FsError::from_io(&err, &e.path), None)),
                    }
                }
            }
            y += 22.0;
        }
        if padlock {
            // macOS: the padlock at the bottom right; click it to make changes.
            y += 6.0;
            let lr = rect(x0 + cw - 24.0, y, 22.0, 22.0);
            let resp = ui.interact(Id::new("gi-lock"), lr, Sense::CLICK);
            if resp.hovered {
                ui.fill(lr, 5.0, t.hover_fill);
            }
            let tip = if self.unlocked { "Click the lock to prevent further changes." } else { "Click the lock to make changes." };
            let tl = ui.layout(tip, FontSpec::regular(11.0), TextOpts::single_line(cw - 34.0, Truncate::End));
            ui.text(&tl, pt(lr.x - 6.0 - tl.width, lr.center().y - tl.height * 0.5), t.secondary);
            symbol(ui, if self.unlocked { "lock.open.fill" } else { "lock.fill" }, lr.center(), 14.0, if resp.held { t.label } else { t.secondary });
            if resp.clicked && !self.busy {
                self.unlocked = !self.unlocked;
            }
            y += 24.0;
        }
        y
    }
}

/// The next privilege of a Sharing & Permissions row (Read & Write → Read only → No Access;
/// the owner row skips No Access). Folders keep search (x) with read access.
fn cycle_mode(mode: u32, shift: u32, owner_row: bool, is_dir: bool) -> u32 {
    let bits = (mode >> shift) & 0o7;
    let next = match bits & 0o6 {
        6 => 4,
        4 if !owner_row => 0,
        _ => 6,
    };
    let x = if is_dir && next & 4 != 0 { 1 } else { bits & 1 };
    (mode & !(0o7 << shift)) | ((next | x) << shift)
}

fn info_row(ui: &mut Ui, x0: f32, y: f32, cw: f32, k: &str, v: &str) -> f32 {
    let t = ui.theme.clone();
    let kl = ui.layout(k, FontSpec::medium(11.0), TextOpts::unbounded());
    ui.text(&kl, pt(x0 + LABEL_W - kl.width, y), t.label);
    let vl = ui.layout(v, FontSpec::regular(11.0), TextOpts { max_width: Some(cw - LABEL_W - 8.0), max_lines: 3, truncate: Truncate::Middle, align: gfx::Align::Left });
    ui.text(&vl, pt(x0 + LABEL_W + 8.0, y), t.label);
    y + vl.height.max(kl.height) + 4.0
}

/// Small checkbox; returns true when clicked.
fn checkbox(ui: &mut Ui, id: Id, x: f32, y: f32, label: &str, checked: bool) -> bool {
    let t = ui.theme.clone();
    let l = ui.layout(label, FontSpec::regular(12.0), TextOpts::unbounded());
    let r = ui.interact(id, rect(x, y, 22.0 + l.width, 18.0), Sense::CLICK);
    let br = rect(x, y + 1.0, 16.0, 16.0);
    if checked {
        ui.fill(br, 4.0, t.accent);
        symbol(ui, "checkmark", br.center(), 10.0, Color::WHITE);
    } else {
        ui.fill_bordered(br, 4.0, t.control_fill, t.separator, 1.0);
    }
    ui.text(&l, pt(x + 22.0, y + 9.0 - l.height * 0.5), t.label);
    r.clicked
}

pub fn user_name(uid: u32) -> String {
    // SAFETY: getpwuid returns a pointer into static storage or NULL; we copy immediately.
    unsafe {
        let p = libc::getpwuid(uid);
        if p.is_null() || (*p).pw_name.is_null() {
            return uid.to_string();
        }
        std::ffi::CStr::from_ptr((*p).pw_name).to_string_lossy().into_owned()
    }
}

pub fn group_name(gid: u32) -> String {
    // SAFETY: as above.
    unsafe {
        let g = libc::getgrgid(gid);
        if g.is_null() || (*g).gr_name.is_null() {
            return gid.to_string();
        }
        std::ffi::CStr::from_ptr((*g).gr_name).to_string_lossy().into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn privilege_cycle() {
        // everyone: r-- → ---, then back to rw-.
        assert_eq!(cycle_mode(0o644, 0, false, false), 0o640);
        assert_eq!(cycle_mode(0o640, 0, false, false), 0o646);
        // owner: rw- → r-- → rw- (never No Access).
        assert_eq!(cycle_mode(0o644, 6, true, false), 0o444);
        assert_eq!(cycle_mode(0o444, 6, true, false), 0o644);
        // folders keep x with read.
        assert_eq!(cycle_mode(0o700, 3, false, true), 0o770);
        // The request for an item the user doesn't own is exactly the new mode.
        let m = cycle_mode(0o644, 3, false, false);
        let r = crate::admin::mode_request(std::path::Path::new("/etc/example.conf"), m).unwrap();
        assert_eq!(r.op, elevate::Op::SetMode { path: "/etc/example.conf".into(), mode: 0o604 });
    }
}
