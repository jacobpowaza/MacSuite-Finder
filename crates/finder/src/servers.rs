//! Connect to Server. Addresses and credentials have separate lifetimes. Only addresses
//! enter the persistent list. Credential delivery and keychain access belong to desktop.
use crate::browser::AppMsg;
use crate::commands::{Cmd, MenuRequest};
use crate::gosheet::GoOutcome;
use crate::widgets::{button, checkbox, section_label, text_field};
use desktop::servers::ServerList;
use desktop::volumes::gio::{AuthPrompt, Credentials};
use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use platform::{Key, Waker, WindowId};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use ui::{Id, Scroller, Sense, TextEdit, Ui};

/// Do not hand CLI options, malformed authorities, passwords, credential-bearing queries
/// or ambiguous control characters to GIO, the keychain or the persistent list.
pub fn address(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let (scheme, rest) = raw.split_once("://")?;
    let authority = rest.split('/').next()?;
    if authority.contains(['\\', ' ', '?', '#'])
        || raw.chars().any(char::is_control)
        || authority.matches('@').count() > 1
        || authority.contains('%')
        || authority
            .split_once('@')
            .is_some_and(|(user, _)| user.contains(':'))
    {
        return None;
    }
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(
        scheme.as_str(),
        "smb" | "sftp" | "ftp" | "ftps" | "nfs" | "dav" | "davs" | "afp" | "ssh"
    ) {
        return None;
    }
    let u = url::Url::parse(raw).ok()?;
    u.host_str()?;
    if u.password().is_some() || u.query().is_some() || u.fragment().is_some() {
        return None;
    }
    Some(u.to_string())
}

pub fn mounted(favorite: &str, mounted: &str) -> bool {
    let Some((a, b)) = address(favorite).zip(address(mounted)) else {
        return false;
    };
    let Some((a, b)) =
        desktop::secrets::ServerKey::parse(&a).zip(desktop::secrets::ServerKey::parse(&b))
    else {
        return false;
    };
    a.uri == b.uri && (a.user.is_none() || a.user == b.user)
}

pub enum Edit {
    Load,
    Favorite(String),
    Forget(String),
    Recent(String),
}

pub fn update(waker: Waker, win: WindowId, change: Edit) {
    // Serialize read-modify-write and message delivery across all windows in this process.
    static WRITE: Mutex<()> = Mutex::new(());
    std::thread::spawn(move || {
        let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let dirs = desktop::xdg::XdgDirs::from_env();
        let result = if matches!(change, Edit::Load) {
            ServerList::load(&dirs)
        } else {
            ServerList::update(&dirs, |s| match change {
                Edit::Load => {}
                Edit::Favorite(uri) => {
                    let _ = s.add_favorite(&uri, None);
                }
                Edit::Forget(uri) => {
                    s.remove_favorite(&uri);
                }
                Edit::Recent(uri) => {
                    let _ = s.add_recent(&uri);
                }
            })
        };
        match result {
            Ok(mut list) => {
                list.favorites.retain(|e| address(&e.uri).is_some());
                list.recents.retain(|e| address(&e.uri).is_some());
                waker.send(AppMsg::Servers(Arc::new(list)));
            }
            Err(e) => waker.send(AppMsg::Alert {
                win,
                title: "The list of servers couldn’t be updated.".into(),
                message: e.message,
            }),
        }
    });
}

pub struct Request {
    pub uri: String,
    pub id: u64,
    pub credentials: Option<Credentials>,
    pub remember: bool,
}

impl Request {
    pub fn new(uri: String) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self {
            uri,
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            credentials: None,
            remember: false,
        }
    }
}

pub struct ServerSheet {
    edit: TextEdit,
    selection: Option<usize>,
    scroll: Scroller,
    auth: Option<Login>,
    pub pending: Option<u64>,
    close: Option<(f64, bool)>,
    first: bool,
}

impl ServerSheet {
    pub fn new(list: &ServerList) -> Self {
        let mut edit = TextEdit::new(list.recents.first().map(|r| r.uri.as_str()).unwrap_or(""));
        edit.select_all();
        Self {
            edit,
            selection: None,
            scroll: Scroller::new(),
            auth: None,
            pending: None,
            close: None,
            first: true,
        }
    }

    pub fn wait(&mut self, request: &Request) {
        self.pending = Some(request.id);
        self.edit = TextEdit::new(&request.uri);
        self.auth = None;
        self.close = None;
        self.first = true;
    }

    pub fn prompt(&mut self, prompt: AuthPrompt) {
        self.pending = None;
        self.auth = Some(Login::new(prompt));
        self.first = true;
    }

    pub fn ui(&mut self, ui: &mut Ui, win: Rect, list: &ServerList) -> GoOutcome {
        let first = std::mem::take(&mut self.first);
        let t = ui.theme.clone();
        let id = Id::new("connect-server");
        ui.interact(id, win, Sense::BLOCK);
        let show = ui
            .anim_from(
                id.with("appear"),
                0.,
                if self.close.is_some() { 0. } else { 1. },
                crate::motion::panel(),
            )
            .clamp(0., 1.);
        let count = list.favorites.len() + list.recents.len();
        let rows = (count
            + usize::from(!list.favorites.is_empty())
            + usize::from(!list.recents.is_empty())) as f32;
        let height = if self.pending.is_some() {
            120.
        } else if let Some(a) = &self.auth {
            a.height()
        } else {
            154. + (rows * 26.).min(240.).min(win.h - 180.)
        };
        let y = (win.h - height - 8.).clamp(8., 70.);
        let y = y - if crate::motion::reduced() {
            0.
        } else {
            (1. - show) * 14.
        };
        let panel = rect(win.center().x - 230., y, 460., height);
        ui.fill(win, 0., Color::rgba(0., 0., 0., 0.18 * show));
        ui.push_opacity(show);
        ui.shadow(
            panel,
            22.,
            pt(0., 18.),
            34.,
            0.,
            Color::rgba(0., 0., 0., if t.is_dark() { 0.55 } else { 0.28 }),
        );
        let mut g = t.glass_menu();
        g.tint = t.menu_fill.with_alpha(0.96);
        ui.glass(panel, 22., &g);
        ui.glass_barrier();
        ui.stroke(panel, 22., t.menu_rim, 1.);
        ui.interact(id.with("panel"), panel, Sense::BLOCK);
        let body = panel.inset_xy(18., 16.);
        let outcome = if self.pending.is_some() {
            let line = ui.layout(
                &format!("Connecting to “{}”…", self.edit.text),
                FontSpec::semibold(13.),
                TextOpts::single_line(body.w, Truncate::Middle),
            );
            ui.text(&line, pt(body.x, body.y), t.label);
            crate::widgets::help_text(
                ui,
                body.x,
                body.y + 24.,
                body.w,
                "You can close this sheet while the server connects.",
            );
            if button(
                ui,
                id.with("hide"),
                rect(body.right() - 94., body.bottom() - 28., 94., 28.),
                "Close",
                false,
                true,
            ) || ui.input.keys.iter().any(|k| k.key == Key::Escape)
            {
                GoOutcome::Cancel
            } else {
                GoOutcome::None
            }
        } else if let Some(a) = &mut self.auth {
            a.ui(ui, body, first)
        } else {
            self.list(ui, body, list, first)
        };
        ui.pop_opacity();
        outcome
    }

    fn list(&mut self, ui: &mut Ui, body: Rect, list: &ServerList, first: bool) -> GoOutcome {
        let id = Id::new("server-list");
        let t = ui.theme.clone();
        let title = ui.layout(
            "Connect to Server",
            FontSpec::bold(13.),
            TextOpts::unbounded(),
        );
        ui.text(&title, pt(body.x, body.y), t.label);
        let mut accept = false;
        let mut cancel = false;
        let mut reveal = false;
        let total = list.favorites.len() + list.recents.len();
        if !first && self.close.is_none() {
            let r = self.edit.handle_keys(ui);
            accept = r.submitted;
            cancel = r.cancelled;
            if r.changed {
                self.selection = None;
            }
            if let Some(d) = r.vertical
                && total != 0
            {
                let i = self
                    .selection
                    .map_or(0, |i| i.saturating_add_signed(d as isize))
                    .min(total - 1);
                self.selection = Some(i);
                let entry = list.favorites.iter().chain(&list.recents).nth(i).unwrap();
                self.edit.set_text(&entry.uri);
                reveal = true;
            }
        }
        let parsed = address(&self.edit.text);
        let field = rect(body.x, body.y + 27., body.w - 38., 28.);
        text_field(
            ui,
            id.with("address"),
            field,
            &mut self.edit,
            true,
            "Enter Server Address",
        );
        let can_add = parsed.as_ref().is_some_and(|s| !list.is_favorite(s));
        let mut result = GoOutcome::None;
        if button(
            ui,
            id.with("add"),
            rect(field.right() + 8., field.y, 30., 28.),
            "+",
            false,
            can_add,
        ) && let Some(uri) = &parsed
        {
            result = GoOutcome::Favorite(uri.clone());
        }
        let hint = if !self.edit.text.trim().is_empty() && parsed.is_none() {
            "Enter a server address without a password, query or fragment."
        } else {
            "For example, smb://server/share or sftp://name@server"
        };
        crate::widgets::help_text(ui, body.x, field.bottom() + 6., body.w, hint);
        let list_rect = rect(body.x - 5., body.y + 82., body.w + 10., body.h - 122.);
        if total > 0 {
            let rows = total
                + usize::from(!list.favorites.is_empty())
                + usize::from(!list.recents.is_empty());
            let sid = id.with("scroll");
            self.scroll.update(
                ui,
                sid,
                list_rect,
                gfx::Size::new(list_rect.w, rows as f32 * 26.),
            );
            ui.push_clip(list_rect, 6.);
            let mut row = 0.;
            let mut i = 0usize;
            for (heading, entries, favorite) in [
                ("Favorite Servers", &list.favorites, true),
                ("Recent Servers", &list.recents, false),
            ] {
                if entries.is_empty() {
                    continue;
                }
                let origin = list_rect.y - self.scroll.offset().y;
                let line = ui.layout(heading, FontSpec::semibold(11.), TextOpts::unbounded());
                ui.text(&line, pt(body.x, origin + row + 6.), t.secondary);
                row += 26.;
                for entry in entries {
                    let r = rect(list_rect.x, origin + row, list_rect.w, 26.);
                    if reveal && self.selection == Some(i) {
                        self.scroll
                            .ensure_visible(rect(0., row, r.w, r.h), 0., 0., true);
                    }
                    if ui.is_visible(&r) {
                        let resp = ui.interact(id.with((favorite, &entry.uri)), r, Sense::CLICK);
                        let selected = self.selection == Some(i);
                        if selected || resp.hovered {
                            ui.fill(r, 6., if selected { t.accent } else { t.hover_fill });
                        }
                        crate::chrome::symbol(
                            ui,
                            "network",
                            pt(r.x + 16., r.center().y),
                            15.,
                            if selected { Color::WHITE } else { t.accent },
                        );
                        let line = ui.layout(
                            entry.title(),
                            FontSpec::regular(13.),
                            TextOpts::single_line(r.w - 48., Truncate::Middle),
                        );
                        ui.text(
                            &line,
                            pt(r.x + 32., r.center().y - line.height * 0.5),
                            if selected { Color::WHITE } else { t.label },
                        );
                        if resp.clicked {
                            self.selection = Some(i);
                            self.edit.set_text(&entry.uri);
                            accept = resp.click_count >= 2;
                        }
                        if favorite && resp.secondary {
                            result = GoOutcome::Menu(MenuRequest {
                                items: vec![ui::menu::MenuItem::action(
                                    "Remove from Favorite Servers",
                                    Cmd::ForgetServer(entry.uri.clone()),
                                )],
                                anchor: rect(ui.pointer().x, ui.pointer().y, 1., 1.),
                                gravity: platform::Gravity::BottomRight,
                                min_width: 0.,
                            });
                        }
                    }
                    row += 26.;
                    i += 1;
                }
            }
            self.scroll.scrollbars(ui, sid, (0., 0.));
            ui.pop_clip();
        }
        let enabled = address(&self.edit.text).is_some();
        let x = body.right() - 96.;
        let y = body.bottom() - 28.;
        accept |= button(
            ui,
            id.with("connect"),
            rect(x, y, 96., 28.),
            "Connect",
            true,
            enabled,
        );
        cancel |= button(
            ui,
            id.with("cancel"),
            rect(x - 104., y, 96., 28.),
            "Cancel",
            false,
            true,
        );
        if self.close.is_none() && (cancel || accept && enabled) {
            self.close = Some((ui.time(), !cancel));
        }
        if let Some((at, connect)) = self.close {
            if ui.time() - at > 0.15 {
                if connect && let Some(uri) = address(&self.edit.text) {
                    return GoOutcome::Connect(Request::new(uri));
                }
                return GoOutcome::Cancel;
            }
            ui.redraw_in(0.16);
        }
        result
    }
}

struct Login {
    prompt: AuthPrompt,
    fields: [TextEdit; 3],
    focus: usize,
    guest: bool,
    remember: bool,
}

impl Login {
    fn new(prompt: AuthPrompt) -> Self {
        let name = TextEdit::new(prompt.user.clone().unwrap_or_default());
        let focus = usize::from(!name.text.is_empty());
        let domain = TextEdit::new(prompt.domain.clone().unwrap_or_default());
        Self {
            prompt,
            fields: [name, TextEdit::password(), domain],
            focus,
            guest: false,
            remember: false,
        }
    }

    fn height(&self) -> f32 {
        170. + if self.prompt.guest_allowed { 30. } else { 0. }
            + if self.prompt.asks_domain { 34. } else { 0. }
            + if self.prompt.can_remember { 28. } else { 0. }
            + if self.prompt.rejected { 20. } else { 0. }
    }

    fn ui(&mut self, ui: &mut Ui, body: Rect, first: bool) -> GoOutcome {
        let id = Id::new("server-credentials");
        let t = ui.theme.clone();
        let mut submit = false;
        let n = if self.prompt.asks_domain { 3 } else { 2 };
        if !first {
            if self.guest {
                if ui.input.keys.iter().any(|k| k.key == Key::Escape) {
                    return GoOutcome::Cancel;
                }
                submit = ui.input.keys.iter().any(|k| k.key == Key::Enter);
            } else {
                let r = self.fields[self.focus].handle_keys(ui);
                if r.cancelled {
                    return GoOutcome::Cancel;
                }
                if let Some(forward) = r.tab {
                    self.focus = (self.focus + if forward { 1 } else { n - 1 }) % n;
                }
                submit = r.submitted;
            }
        }
        let mut y = body.y;
        let title = ui.layout(
            &self.prompt.message,
            FontSpec::semibold(13.),
            TextOpts::single_line(body.w, Truncate::Middle),
        );
        ui.text(&title, pt(body.x, y), t.label);
        y += 26.;
        if self.prompt.rejected {
            let l = ui.layout(
                "Check the name and password and try again.",
                FontSpec::regular(12.),
                TextOpts::unbounded(),
            );
            ui.text(&l, pt(body.x, y), t.sys.red);
            y += 20.;
        }
        if self.prompt.guest_allowed {
            for (label, guest, x) in [
                ("Registered User", false, body.x + 84.),
                ("Guest", true, body.x + 237.),
            ] {
                let row = rect(x, y, if guest { 78. } else { 146. }, 20.);
                let r = ui.interact(id.with(guest), row, Sense::CLICK);
                if r.clicked {
                    self.guest = guest;
                }
                let circle = rect(x, y + 3., 14., 14.);
                ui.fill_bordered(
                    circle,
                    7.,
                    if self.guest == guest {
                        t.accent
                    } else {
                        t.control_fill
                    },
                    t.separator,
                    1.,
                );
                if self.guest == guest {
                    ui.fill(circle.inset_xy(4., 4.), 3., Color::WHITE);
                }
                section_label(ui, x + 20., y + 2., label);
            }
            y += 30.;
        }
        ui.push_opacity(if self.guest { 0.45 } else { 1. });
        for (i, label) in ["Name:", "Password:", "Domain:"].iter().take(n).enumerate() {
            let line = ui.layout(label, FontSpec::regular(13.), TextOpts::unbounded());
            ui.text(
                &line,
                pt(body.x + 74. - line.width, y + 13. - line.height * 0.5),
                t.label,
            );
            let r = rect(body.x + 84., y, body.w - 84., 26.);
            if text_field(
                ui,
                id.with(i),
                r,
                &mut self.fields[i],
                !self.guest && self.focus == i,
                "",
            )
            .clicked
                && !self.guest
            {
                self.focus = i;
            }
            y += 34.;
        }
        if self.prompt.can_remember
            && checkbox(
                ui,
                id.with("remember"),
                body.x + 84.,
                y,
                "Remember this password in my keychain",
                self.remember,
                !self.guest,
            )
        {
            self.remember = !self.remember;
        }
        ui.pop_opacity();
        let x = body.right() - 96.;
        let y = body.bottom() - 28.;
        if button(
            ui,
            id.with("cancel"),
            rect(x - 104., y, 96., 28.),
            "Cancel",
            false,
            true,
        ) {
            return GoOutcome::Cancel;
        }
        let enabled = self.guest
            || (!self.fields[0].text.trim().is_empty()
                && self
                    .fields
                    .iter()
                    .all(|e| !e.text.chars().any(char::is_control)));
        if (button(
            ui,
            id.with("connect"),
            rect(x, y, 96., 28.),
            "Connect",
            true,
            enabled,
        ) || submit)
            && enabled
        {
            let mut req = Request::new(self.prompt.uri.clone());
            req.remember = !self.guest && self.remember && self.prompt.can_remember;
            req.credentials = Some(if self.guest {
                Credentials {
                    anonymous: true,
                    ..Default::default()
                }
            } else {
                Credentials {
                    user: Some(self.fields[0].text.trim().into()),
                    password: Some(std::mem::take(&mut self.fields[1].text)),
                    domain: self.prompt.asks_domain.then(|| self.fields[2].text.clone()),
                    anonymous: false,
                }
            });
            return GoOutcome::Connect(req);
        }
        GoOutcome::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validate_addresses() {
        assert_eq!(
            address(" SMB://user@NAS/share name ").as_deref(),
            Some("smb://user@NAS/share%20name")
        );
        for bad in [
            "-a",
            "file:///etc/passwd",
            "smb://bad:password@nas",
            "smb://u%0Aname@host",
            "sftp://x/?token=secret",
            "smb://foo@x@bar",
            "ftp://",
            "smb://x\nother",
            "smb://user@/share",
        ] {
            assert!(address(bad).is_none(), "{bad}");
        }
    }
    #[test]
    fn volumes_match_only_the_right_server_and_account() {
        assert!(mounted("smb://nas/share%20one", "smb://bob@NAS/share one/"));
        assert!(!mounted("smb://sue@nas/share", "smb://bob@nas/share"));
        assert!(!mounted("smb://nas/share", "smb://nas/Share"));
    }
}
