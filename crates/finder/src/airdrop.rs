//! Optional integration with the system AirDrop picker. Only an explicit invocation
//! hands off paths. Discovery, identity checks and transfers belong to the service.

use crate::views::{DropDest, record_drop_zone};
use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use platform::{Waker, WindowId};
use std::io::{BufRead, BufReader, Read};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;
use ui::{Id, Sense, Ui};

use crate::browser::{AppMsg, BrowserWindow};
use crate::sidebar::Place;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;

static PICKER: OnceLock<PathBuf> = OnceLock::new();

/// Called from the desktop application indexer, never from a frame. Ignore
/// relative PATH entries, including the working directory.
pub fn detect() {
    if let Some(p) = desktop::xdg::find_executable("airdrop").filter(|p| p.is_absolute()) {
        let _ = PICKER.set(p);
    }
}

pub fn installed() -> bool {
    PICKER.get().is_some()
}

pub enum Request {
    Open,
    Share(Vec<PathBuf>, Option<String>),
}

impl Request {
    fn command(self, exe: &Path) -> Result<Command, &'static str> {
        let mut cmd = Command::new(exe);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match self {
            Self::Open => {
                cmd.arg("open");
            }
            Self::Share(paths, recipient) => {
                if paths.is_empty() || !paths.iter().all(|p| p.is_absolute()) {
                    return Err("Select files or folders to share.");
                }
                if paths.len() > 128
                    || paths.iter().map(|p| p.as_os_str().len()).sum::<usize>() > 65536
                {
                    return Err("Select at most 128 items and 64 KiB of paths.");
                }
                if paths.iter().any(|p| p.to_str().is_none()) {
                    return Err("AirDrop requires UTF-8 file names.");
                }
                cmd.arg("share");
                if let Some(id) = recipient {
                    cmd.arg("--recipient").arg(id);
                }
                cmd.arg("--").args(paths);
            }
        }
        Ok(cmd)
    }

    fn run(self) -> Result<(), &'static str> {
        let exe = PICKER
            .get()
            .ok_or("Install the standalone AirDrop app and restart Finder.")?;
        let status = self.command(exe)?.status().map_err(
            |_| "Check that AirDrop is installed and that you have permission to open it.",
        )?;
        if !status.success() {
            return Err(
                "The AirDrop app couldn’t handle this request. Check the selected items and the sharing service.",
            );
        }
        Ok(())
    }
}

impl BrowserWindow {
    pub fn can_share(&self) -> bool {
        self.panel.is_none()
            && self.pane.archive.is_none()
            && self.pane.place != Place::Trash
            && !self.pane.active_items().1.is_empty()
    }

    pub fn airdrop(&self, request: Request) {
        if self.panel.is_some() {
            return;
        }
        let win = self.id;
        let waker = self.waker.clone();
        let alert = move |message: &str| AppMsg::Alert {
            win,
            title: "AirDrop couldn’t be opened.".into(),
            message: message.into(),
        };
        let job = std::thread::Builder::new()
            .name("airdrop-picker".into())
            .spawn(move || {
                if let Err(message) = request.run() {
                    waker.send(alert(message));
                }
            });
        if job.is_err() {
            self.waker.send(alert("Try again in a moment."));
        }
    }
}

/// Treat the drop as one selection. A remote URI or malformed payload must
/// never silently change which files are offered to the user.
pub fn dropped_paths(data: &[u8]) -> Option<Vec<PathBuf>> {
    if data.len() > 1024 * 1024 {
        return None;
    }
    let mut paths = Vec::new();
    for uri in std::str::from_utf8(data).ok()?.lines() {
        if uri.is_empty() || uri.starts_with('#') {
            continue;
        }
        if paths.len() >= 128 {
            return None;
        }
        paths.push(portal::file_uri_to_path(uri).ok()?);
    }
    (!paths.is_empty()).then_some(paths)
}

struct Recipient {
    id: String,
    name: String,
}

fn safe_label(s: &str, max: usize) -> Option<String> {
    let s = s.trim();
    if s.is_empty()
        || s.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(s.chars().take(max).collect())
}

fn recipient(line: &str) -> Option<Recipient> {
    let (id, name) = line.split_once('\t')?;
    let valid = match id.len() {
        12 => id.bytes().all(|c| c.is_ascii_hexdigit()),
        17 => id.bytes().enumerate().all(|(i, c)| {
            if i % 3 == 2 {
                c == b':'
            } else {
                c.is_ascii_hexdigit()
            }
        }),
        _ => false,
    };
    valid.then_some(Recipient {
        id: id.to_string(),
        name: safe_label(name, 80)?,
    })
}

enum Event {
    Found(Recipient),
    Finished(Result<(), String>),
}

/// Each bounded scan owns a separate channel. Leaving the view closes the
/// receiver so queued events cannot replace devices in a later scan.
pub struct Discovery {
    updates: Receiver<Event>,
    stop: Sender<()>,
    devices: Vec<Recipient>,
    outcome: Option<Result<(), String>>,
}

impl Drop for Discovery {
    fn drop(&mut self) {
        let _ = self.stop.send(());
    }
}

impl Discovery {
    pub fn start(win: WindowId, waker: Waker) -> Self {
        let (tx, updates) = channel();
        let (stop, cancel) = channel();
        let work = std::thread::Builder::new()
            .name("airdrop-discovery".into())
            .spawn(move || {
                let notify = |event| {
                    if tx.send(event).is_ok() {
                        waker.send(AppMsg::AirDrop(win));
                    }
                };
                let result = discover(cancel, &notify);
                notify(Event::Finished(result));
            });
        let outcome = work.err().map(|_| Err("Try again in a moment.".into()));
        Self {
            updates,
            stop,
            devices: vec![],
            outcome,
        }
    }

    fn receive(&mut self) {
        for ev in self.updates.try_iter() {
            match ev {
                Event::Found(device) => {
                    if !self.devices.iter().any(|d| d.id == device.id) {
                        self.devices.push(device);
                    }
                }
                Event::Finished(result) => {
                    if result.is_err() {
                        self.devices.clear();
                    }
                    self.outcome = Some(result);
                }
            }
        }
    }
}

fn discover(cancel: Receiver<()>, notify: &(impl Fn(Event) + Sync)) -> Result<(), String> {
    let exe = PICKER
        .get()
        .ok_or("Install the standalone AirDrop app and restart Finder.")?;
    let mut child = Command::new(exe)
        .arg("discover")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|_| "Check that AirDrop is installed and try again.")?;
    let out = child.stdout.take().expect("piped stdout");
    let err = child.stderr.take().expect("piped stderr");
    std::thread::scope(|scope| {
        // A deadline bounds a stalled service. Neither reader can queue an
        // unbounded number of rows or keep growing a malicious label.
        let status = scope.spawn(move || {
            let mut error = String::new();
            let _ = err.take(4096).read_to_string(&mut error);
            error
        });
        let read = scope.spawn(move || {
            for line in BufReader::new(out.take(64 * 1024))
                .lines()
                .take(128)
                .map_while(Result::ok)
            {
                if let Some(device) = recipient(&line) {
                    notify(Event::Found(device));
                }
            }
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(25);
        let result = loop {
            if let Ok(Some(st)) = child.try_wait() {
                break Some(st);
            }
            if cancel.recv_timeout(Duration::from_millis(150)).is_ok()
                || std::time::Instant::now() >= deadline
            {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        };
        let _ = read.join();
        let error = status.join().unwrap_or_default();
        match result {
            Some(st) if st.success() => Ok(()),
            None => Err("Discovery timed out. Try again.".into()),
            _ => Err(error
                .lines()
                .next()
                .and_then(|s| safe_label(s.strip_prefix("Error: ").unwrap_or(s), 180))
                .unwrap_or_else(|| "Check the AirDrop service and try again.".into())),
        }
    })
}

fn centered(ui: &mut Ui, r: Rect, s: &str, font: FontSpec, color: Color) {
    let l = ui.layout(s, font, TextOpts::single_line(r.w.max(1.), Truncate::End));
    ui.text(
        &l,
        pt(r.center().x - l.width * 0.5, r.center().y - l.height * 0.5),
        color,
    );
}

fn monogram(ui: &mut Ui, r: Rect, name: &str) {
    let initial = name
        .chars()
        .next()
        .unwrap_or('?')
        .to_uppercase()
        .to_string();
    ui.scene.gradient(
        r,
        r.w * 0.5,
        Color::hex(0x9ba6b6),
        Color::hex(0x68778c),
        true,
    );
    centered(ui, r, &initial, FontSpec::regular(r.h * 0.5), Color::WHITE);
}

impl BrowserWindow {
    pub fn draw_airdrop(&mut self, ui: &mut Ui, area: Rect, top: f32) {
        let t = ui.theme.clone();
        let id = Id::new("airdrop");
        let r = Rect::from_ltrb(area.x, top - 4., area.right(), area.bottom());
        let x = r.x + 16.;
        let width = (r.w - 32.).max(1.);
        let scan = self
            .discovery
            .get_or_insert_with(|| Discovery::start(self.id, self.waker.clone()));
        scan.receive();
        ui.push_clip(r, 0.);
        let mut body = r;
        ui.fill(rect(r.x, r.y, r.w, 1.), 0., t.separator);
        if r.h >= 218. {
            let avatar = rect(x, r.y + 16., 48., 48.);
            monogram(ui, avatar, "Linux");
            let badge = rect(avatar.right() - 15., avatar.bottom() - 15., 18., 18.);
            ui.fill(badge.expand(1.5), 10.5, t.window_bg);
            ui.fill(badge, 9., t.sys.blue);
            crate::chrome::symbol(ui, "airdrop", badge.center(), 14., Color::WHITE);
            for (s, font, color, y) in [
                ("Use AirDrop as", FontSpec::regular(13.), t.secondary, 31.),
                ("Linux", FontSpec::bold(15.), t.label, 49.),
            ] {
                let l = ui.layout(
                    s,
                    font,
                    TextOpts::single_line((width - 60.).max(1.), Truncate::End),
                );
                ui.text(&l, pt(x + 60., r.y + y - l.height / 2.), color);
            }
            body.y += 80.;
            body.h -= 80.;
            ui.fill(rect(x, body.y, width, 1.), 0., t.separator);
        }
        let mut settings = false;
        if r.h >= 145. {
            let full = width > 310.;
            body.h -= if full { 62. } else { 42. };
            ui.fill(rect(x, body.bottom(), width, 1.), 0., t.separator);
            if full {
                centered(
                    ui,
                    rect(x, body.bottom() + 9., width, 19.),
                    "AirDrop lets you share instantly with people nearby.",
                    FontSpec::regular(12.),
                    t.secondary,
                );
            }
            let link = rect(r.center().x - 92., r.bottom() - 34., 184., 24.);
            let resp = ui.interact(id.with("settings"), link, Sense::CLICK);
            centered(
                ui,
                link,
                "Discoverability Settings…",
                FontSpec::regular(13.),
                if resp.held { t.secondary } else { t.accent },
            );
            settings = resp.clicked;
        }
        let mut retry = false;
        if !scan.devices.is_empty() && scan.outcome.is_some() && body.h > 145. {
            let button = rect(body.center().x - 52., body.bottom() - 36., 104., 24.);
            retry =
                crate::widgets::button(ui, id.with("refresh"), button, "Scan Again", false, true);
            body.h -= 44.;
        }
        if scan.devices.is_empty() {
            let (heading, text) = match &scan.outcome {
                None => (
                    "Looking for People…",
                    "Keep the other device nearby and discoverable.",
                ),
                Some(Ok(())) => ("No People Found", "There is no one nearby to share with."),
                Some(Err(message)) => ("AirDrop Unavailable", message.as_str()),
            };
            let action = scan.outcome.is_some() && body.h >= 78.;
            let detail = ui.layout(
                text,
                FontSpec::regular(12.),
                TextOpts {
                    max_width: Some(width.min(420.)),
                    max_lines: if body.h > 110. { 3 } else { 1 },
                    truncate: Truncate::End,
                    align: gfx::Align::Center,
                },
            );
            let y = body.center().y - (25. + detail.height + if action { 33. } else { 0. }) * 0.5;
            centered(
                ui,
                rect(x, y, width, 22.),
                heading,
                FontSpec::bold(17.),
                t.label,
            );
            ui.text(
                &detail,
                pt(body.center().x - detail.width / 2., y + 25.),
                t.secondary,
            );
            if action {
                let button = rect(body.center().x - 52., y + detail.height + 34., 104., 24.);
                retry =
                    crate::widgets::button(ui, id.with("retry"), button, "Try Again", false, true);
            }
        } else {
            ui.push_clip(body, 0.);
            let cols = ((width / 124.).floor() as usize).max(1);
            let rows = scan.devices.len().div_ceil(cols);
            let height = rows as f32 * 104. + 16.;
            let scroll = &mut self.pane.icon.scroll;
            scroll.update(ui, id.with("scroll"), body, gfx::Size::new(body.w, height));
            let start = body.y + (body.h - height).max(0.) * 0.5 + 8. - scroll.offset().y;
            for (i, device) in scan.devices.iter().enumerate() {
                let count = cols.min(scan.devices.len() - i / cols * cols);
                let cx =
                    body.center().x + (i as f32 % cols as f32 - (count - 1) as f32 / 2.) * 124.;
                let cy = start + (i / cols) as f32 * 104.;
                let tile = rect(cx - 60., cy, 120., 100.);
                monogram(ui, rect(cx - 26., cy + 4., 52., 52.), &device.name);
                centered(
                    ui,
                    rect(tile.x, cy + 59., 120., 18.),
                    &device.name,
                    FontSpec::bold(13.),
                    t.label,
                );
                centered(
                    ui,
                    rect(tile.x, cy + 77., 120., 16.),
                    "Unverified",
                    FontSpec::regular(11.),
                    t.secondary,
                );
                record_drop_zone(
                    tile.intersect(&body),
                    DropDest::AirDrop(Some(device.id.clone())),
                    false,
                );
            }
            ui.pop_clip();
        }
        ui.pop_clip();
        if retry {
            self.discovery = Some(Discovery::start(self.id, self.waker.clone()));
            ui.redraw_in(0.);
        }
        if settings {
            self.airdrop(Request::Open);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_shell_expansion_or_partial_drop() {
        let files =
            dropped_paths(b"# first\r\nfile:///tmp/-a%20b\r\nfile:///tmp/$(date)\r\n").unwrap();
        let cmd = Request::Share(files, None)
            .command(Path::new("/bin/airdrop"))
            .unwrap();
        assert!(
            cmd.get_args()
                .eq(["share", "--", "/tmp/-a b", "/tmp/$(date)"])
        );
        assert!(dropped_paths(b"file:///a\nfile://remote/b").is_none());
        assert!(dropped_paths(b"file:///a\nfile:///b%00").is_none());
        assert!(dropped_paths(b"").is_none());
        assert!(
            Request::Share(vec![], None)
                .command(Path::new("/bin/airdrop"))
                .is_err()
        );
    }

    #[test]
    fn only_expected_target_ids_and_printable_labels() {
        let good = recipient("01:02:03:04:05:af\tTest Device").unwrap();
        let cmd = Request::Share(vec!["/tmp/a".into()], Some(good.id))
            .command(Path::new("/bin/airdrop"))
            .unwrap();
        assert!(
            cmd.get_args()
                .eq(["share", "--recipient", "01:02:03:04:05:af", "--", "/tmp/a"])
        );
        assert!(recipient("abcdef123456\tTablet").is_some());
        for line in [
            "--flag\tDevice",
            "01:00:00:00:00:0z\tPhone",
            "000000000000\t ",
            "000000000000\ta\tb",
            "000000000000\ta\u{202e}b",
        ] {
            assert!(recipient(line).is_none());
        }
    }

    #[test]
    fn stale_devices_disappear_on_error() {
        let (tx, updates) = channel();
        let (stop, _) = channel();
        let mut view = Discovery {
            updates,
            stop,
            devices: Vec::new(),
            outcome: None,
        };
        for _ in 0..2 {
            tx.send(Event::Found(recipient("abcdef123456\tTablet").unwrap()))
                .unwrap();
        }
        view.receive();
        assert_eq!(view.devices.len(), 1);
        tx.send(Event::Finished(Err("No radio".into()))).unwrap();
        view.receive();
        assert!(view.devices.is_empty());
        drop(view);
        assert!(tx.send(Event::Finished(Ok(()))).is_err());
    }

    #[test]
    fn sidebar_history_and_archives() {
        let mut prefs = crate::prefs::SidebarPrefs::default();
        assert!(prefs.airdrop);
        assert!(crate::sidebar::remove_from_prefs(
            &mut prefs,
            &Place::AirDrop
        ));
        assert!(!prefs.airdrop);
        let mut history = crate::model::History::default();
        history.push(Place::Recents);
        assert_eq!(history.back(Place::AirDrop), Some(Place::Recents));
        assert_eq!(history.forward(Place::Recents), Some(Place::AirDrop));
        let pane = crate::pane::Pane::new(Place::AirDrop);
        assert!(pane.showing_airdrop());
        assert_eq!(pane.dest_folder(), None);
        let target = crate::commands::Cmd::Share(crate::commands::ShareTarget::AirDrop);
        assert!(crate::archives::blocked(&target));
    }
}
