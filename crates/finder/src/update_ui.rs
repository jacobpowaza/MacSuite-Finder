//! The Software Update window: "A new version of Finder is available", release notes, Install
//! Update / Remind Me Later / Skip This Version, a progress bar with bytes, speed and Cancel, the
//! "Finder is up to date" state, and error states with Retry. It follows the macOS Software Update
//! alert in wording and layout, uses the same capsule buttons, glass-free window frame and symbols
//! as the Settings window, honours dark mode through the theme and replaces motion with static
//! drawing when reduced motion is on.

use std::sync::Arc;

use gfx::{Align, Color, FontSpec, Point, Rect, TextLayout, TextOpts, Truncate, pt, rect};
use platform::Key;
use ui::anim::Spring;
use ui::{Id, Scroller, Ui};
use update::notes::{Block, Span};
use update::{Action, Phase};

use crate::updates::{Model, Retry};
use crate::widgets;

pub const WIDTH: u32 = 520;
const PAD: f32 = 24.0;
const ICON: f32 = 64.0;
const TEXT_X: f32 = PAD + ICON + 16.0;
const BTN_H: f32 = 28.0;

/// What a click or key asks the app to do.
#[derive(Clone, Debug, PartialEq)]
pub enum UpdateAction {
    Install,
    RemindLater,
    Skip,
    Cancel,
    Retry,
    Close,
    Restart,
    CheckAgain,
    CopyCommand(String),
    OpenPage(String),
}

#[derive(Default)]
pub struct UpdateOut {
    pub actions: Vec<UpdateAction>,
}

pub struct UpdateWin {
    notes: Scroller,
    opened: Option<f64>,
    copied_at: Option<f64>,
}

/// Window height for what the model shows.
pub fn height(m: &Model) -> u32 {
    match m {
        Model::Idle | Model::Checking => 188,
        Model::UpToDate { .. } => 216,
        Model::Available { offer, .. } => match &offer.action {
            Action::Install { .. } => 500,
            Action::Manual(i) if i.command.is_some() => 580,
            Action::Manual(_) => 520,
        },
        Model::Working { .. } => 196,
        Model::Installed { .. } | Model::Reverted { .. } => 216,
        Model::Failed { .. } => 272,
    }
}

fn wrap(ui: &mut Ui, text: &str, font: FontSpec, w: f32) -> Arc<TextLayout> {
    ui.layout(text, font, TextOpts { max_width: Some(w), max_lines: 0, truncate: Truncate::None, align: Align::Left })
}

fn btn_w(ui: &mut Ui, label: &str) -> f32 {
    (ui.layout(label, FontSpec::regular(13.0), TextOpts::unbounded()).width + 32.0).max(86.0)
}

/// Right-aligned buttons along `y` (the last one is at the far right). Returns the clicked index.
fn buttons_right(ui: &mut Ui, id: Id, y: f32, items: &[(&str, bool, bool)]) -> Option<usize> {
    let mut x = ui.size.w - PAD;
    let mut hit = None;
    for (i, (label, default, enabled)) in items.iter().enumerate().rev() {
        let w = btn_w(ui, label);
        x -= w;
        if widgets::button(ui, id.with(i), rect(x, y, w, BTN_H), label, *default, *enabled) {
            hit = Some(i);
        }
        x -= 10.0;
    }
    hit
}

fn button_left(ui: &mut Ui, id: Id, y: f32, label: &str) -> bool {
    let w = btn_w(ui, label);
    widgets::button(ui, id, rect(PAD, y, w, BTN_H), label, false, true)
}

fn progress_bar(ui: &mut Ui, id: Id, bar: Rect, frac: Option<f32>) {
    let t = ui.theme.clone();
    ui.fill(bar, bar.h * 0.5, t.control_fill);
    let reduced = crate::motion::reduced();
    match frac {
        Some(f) => {
            let shown = if reduced { f } else { ui.anim(id.with("frac"), f, Spring::QUICK) };
            ui.fill(rect(bar.x, bar.y, (bar.w * shown.clamp(0.0, 1.0)).max(bar.h), bar.h), bar.h * 0.5, t.accent);
        }
        None if reduced => {
            // No motion: a steady partial bar says "working" without moving.
            ui.fill(rect(bar.x, bar.y, bar.w * 0.35, bar.h), bar.h * 0.5, t.accent.mul_alpha(0.7));
        }
        None => {
            let ph = (ui.time() * 0.8).fract() as f32;
            let seg = bar.w * 0.25;
            let x = bar.x + (bar.w + seg) * ph - seg;
            ui.push_clip(bar, bar.h * 0.5);
            ui.fill(rect(x, bar.y, seg, bar.h), bar.h * 0.5, t.accent);
            ui.pop_clip();
            ui.redraw_in(1.0 / 60.0);
        }
    }
}

fn app_icon(ui: &mut Ui, caution: bool) {
    let dark = ui.theme.is_dark();
    let r = rect(PAD, 52.0, ICON, ICON);
    if caution {
        ui.svg(crate::icons::by_name("caution", dark), r, 1.0);
        ui.svg(crate::icons::by_name("app-icon", dark), rect(r.right() - 30.0, r.bottom() - 30.0, 30.0, 30.0), 1.0);
    } else {
        ui.svg(crate::icons::by_name("app-icon", dark), r, 1.0);
    }
}

/// Headline and body next to the icon. Returns the y below them.
fn headline(ui: &mut Ui, title: &str, body: &str) -> f32 {
    let t = ui.theme.clone();
    let w = ui.size.w - TEXT_X - PAD;
    let tl = wrap(ui, title, FontSpec::bold(15.0), w);
    ui.text(&tl, pt(TEXT_X, 52.0), t.label);
    let mut y = 52.0 + tl.height;
    if !body.is_empty() {
        y += 8.0;
        let bl = wrap(ui, body, FontSpec::regular(13.0), w);
        ui.text(&bl, pt(TEXT_X, y), t.label);
        y += bl.height;
    }
    y
}

fn eta_text(secs: u64) -> String {
    crate::jobs::about(secs)
}

impl UpdateWin {
    pub fn new() -> UpdateWin {
        UpdateWin { notes: Scroller::new(), opened: None, copied_at: None }
    }

    pub fn ui(&mut self, ui: &mut Ui, focused: bool, model: &Model, last_checked: u64) -> UpdateOut {
        let mut out = UpdateOut::default();
        let now = ui.time();
        let opened = *self.opened.get_or_insert(now);
        widgets::utility_frame(ui, "Software Update", focused, 32.0);
        let id = Id::new("software-update");
        let h = ui.size.h;
        let by = h - PAD - BTN_H;
        // The key that opened the window (or a click-through) must not answer it.
        let keys_live = now - opened > 0.35;
        let keys = if keys_live { ui.input.keys.clone() } else { Vec::new() };
        let enter = keys.iter().any(|k| k.key == Key::Enter);
        let esc = keys.iter().any(|k| k.key == Key::Escape);
        let mut act = |a: UpdateAction| out.actions.push(a);
        match model {
            Model::Idle | Model::Checking => {
                app_icon(ui, false);
                let y = headline(ui, "Checking for updates…", "");
                progress_bar(ui, id.with("bar"), rect(TEXT_X, y + 14.0, ui.size.w - TEXT_X - PAD, 6.0), None);
                if buttons_right(ui, id.with("b"), by, &[("Cancel", false, true)]).is_some() || esc {
                    act(UpdateAction::Close);
                }
            }
            Model::UpToDate { current, latest } => {
                app_icon(ui, false);
                let body = match latest {
                    Some(l) if l != current => format!("Finder {current} is the latest version. The newest release on the server is {l}."),
                    _ => format!("Finder {current} is the latest version."),
                };
                let y = headline(ui, "Finder is up to date", &body);
                let t = ui.theme.clone();
                let lc = crate::updates::last_checked_text(last_checked, update::http::now_secs());
                let l = ui.layout(&lc, FontSpec::regular(11.0), TextOpts::unbounded());
                ui.text(&l, pt(TEXT_X, y + 10.0), t.secondary);
                if button_left(ui, id.with("again"), by, "Check Again") {
                    act(UpdateAction::CheckAgain);
                }
                if buttons_right(ui, id.with("b"), by, &[("OK", true, true)]).is_some() || enter || esc {
                    act(UpdateAction::Close);
                }
            }
            Model::Available { offer, notes } => {
                app_icon(ui, false);
                let manual = matches!(offer.action, Action::Manual(_));
                let body = match (&offer.action, manual) {
                    (_, false) => format!("Finder {} is now available—you have {}. Would you like to install it now?", offer.release.version, offer.current),
                    _ => format!("Finder {} is now available—you have {}.", offer.release.version, offer.current),
                };
                let mut y = headline(ui, "A new version of Finder is available", &body).max(52.0 + ICON) + 16.0;
                let t = ui.theme.clone();
                let mut copy_cmd = None;
                if let Action::Manual(ins) = &offer.action {
                    let w = ui.size.w - 2.0 * PAD;
                    let tl = wrap(ui, &ins.text, FontSpec::regular(12.0), w);
                    ui.text(&tl, pt(PAD, y), t.label);
                    y += tl.height + 8.0;
                    if let Some(cmd) = &ins.command {
                        let bw = 74.0;
                        let box_r = rect(PAD, y, w - bw - 8.0, 28.0);
                        ui.fill_bordered(box_r, 6.0, t.text_field_bg, t.separator, 1.0);
                        let cl = ui.layout(cmd, FontSpec::mono(11.5), TextOpts::single_line(box_r.w - 16.0, Truncate::End));
                        ui.text(&cl, pt(box_r.x + 8.0, box_r.center().y - cl.height * 0.5), t.label);
                        let copied = self.copied_at.is_some_and(|c| now - c < 1.6);
                        if widgets::button(ui, id.with("copy"), rect(box_r.right() + 8.0, y, bw, 28.0), if copied { "Copied" } else { "Copy" }, false, true) {
                            copy_cmd = Some(cmd.clone());
                        }
                        if copied {
                            ui.redraw_in(1.7 - (now - self.copied_at.unwrap_or(now)));
                        }
                        y += 28.0 + 8.0;
                        let nl = wrap(ui, "Finder never runs this for you and never asks for your password.", FontSpec::regular(11.0), w);
                        ui.text(&nl, pt(PAD, y), t.secondary);
                        y += nl.height + 10.0;
                    }
                }
                let l = ui.layout("Release Notes:", FontSpec::bold(12.0), TextOpts::unbounded());
                ui.text(&l, pt(PAD, y), t.label);
                y += l.height + 6.0;
                let box_r = rect(PAD, y, ui.size.w - 2.0 * PAD, (by - 16.0 - y).max(60.0));
                self.draw_notes(ui, id.with("notes"), box_r, notes);
                let title = offer.release.title.clone();
                let _ = title;
                if let Some(c) = copy_cmd {
                    self.copied_at = Some(now);
                    act(UpdateAction::CopyCommand(c));
                }
                if button_left(ui, id.with("skip"), by, "Skip This Version") {
                    act(UpdateAction::Skip);
                }
                if manual {
                    let page = match &offer.action {
                        Action::Manual(i) => i.page.clone(),
                        _ => String::new(),
                    };
                    match buttons_right(ui, id.with("b"), by, &[("Remind Me Later", false, true), ("Open Release Page", true, true)]) {
                        Some(0) => act(UpdateAction::RemindLater),
                        Some(_) => act(UpdateAction::OpenPage(page.clone())),
                        None => {}
                    }
                    if enter {
                        act(UpdateAction::OpenPage(page));
                    }
                } else {
                    match buttons_right(ui, id.with("b"), by, &[("Remind Me Later", false, true), ("Install Update", true, true)]) {
                        Some(0) => act(UpdateAction::RemindLater),
                        Some(_) => act(UpdateAction::Install),
                        None => {}
                    }
                    if enter {
                        act(UpdateAction::Install);
                    }
                }
                if esc {
                    act(UpdateAction::Close);
                }
            }
            Model::Working { offer, progress, cancelling, .. } => {
                app_icon(ui, false);
                let reverting = offer.release.tag.is_empty();
                let v = &offer.release.version;
                let (title, frac, detail) = match (progress, reverting) {
                    (_, true) => ("Restoring the previous version…".to_string(), None, String::new()),
                    (None, _) => (format!("Preparing Finder {v}…"), None, "Checking the signed list of checksums".to_string()),
                    (Some(p), _) => match p.phase {
                        Phase::Preparing => (format!("Preparing Finder {v}…"), None, "Checking the signed list of checksums".to_string()),
                        Phase::Downloading => {
                            let mut d = format!("{} of {}", crate::model::format_size(p.done), crate::model::format_size(p.total));
                            if p.bytes_per_sec > 1.0 {
                                d.push_str(&format!(" — {}/s", crate::model::format_size(p.bytes_per_sec as u64)));
                                let left = p.total.saturating_sub(p.done) as f64 / p.bytes_per_sec;
                                d.push_str(&format!(" — {}", eta_text(left.ceil() as u64)));
                            }
                            (format!("Downloading Finder {v}…"), Some(if p.total > 0 { p.done as f32 / p.total as f32 } else { 0.0 }), d)
                        }
                        Phase::Verifying => (format!("Verifying Finder {v}…"), None, "Comparing the download with the signed checksum".to_string()),
                        Phase::Installing => (format!("Installing Finder {v}…"), None, "Your previous version is kept in case something goes wrong".to_string()),
                    },
                };
                let title = if *cancelling { "Stopping…".to_string() } else { title };
                let y = headline(ui, &title, "");
                progress_bar(ui, id.with("bar"), rect(TEXT_X, y + 14.0, ui.size.w - TEXT_X - PAD, 6.0), frac);
                let t = ui.theme.clone();
                let dw = ui.size.w - TEXT_X - PAD;
                let dl = ui.layout(&detail, FontSpec::regular(11.0), TextOpts::single_line(dw, Truncate::End));
                ui.text(&dl, pt(TEXT_X, y + 28.0), t.secondary);
                let can_cancel = !*cancelling && !reverting && progress.is_none_or(|p| p.phase != Phase::Installing);
                if buttons_right(ui, id.with("b"), by, &[("Cancel", false, can_cancel)]).is_some() || (esc && can_cancel) {
                    act(UpdateAction::Cancel);
                }
            }
            Model::Installed { from, to, .. } => {
                app_icon(ui, false);
                headline(ui, &format!("Finder {to} was installed"), &format!("Restart Finder to start using it. Your windows will reopen. If anything is wrong you can go back to {from} in Settings ▸ General."));
                match buttons_right(ui, id.with("b"), by, &[("Later", false, true), ("Restart Finder", true, true)]) {
                    Some(0) => act(UpdateAction::Close),
                    Some(_) => act(UpdateAction::Restart),
                    None => {}
                }
                if enter {
                    act(UpdateAction::Restart);
                }
                if esc {
                    act(UpdateAction::Close);
                }
            }
            Model::Reverted { .. } => {
                app_icon(ui, false);
                headline(ui, "The previous version was restored", "Restart Finder to start using it. Your windows will reopen.");
                match buttons_right(ui, id.with("b"), by, &[("Later", false, true), ("Restart Finder", true, true)]) {
                    Some(0) => act(UpdateAction::Close),
                    Some(_) => act(UpdateAction::Restart),
                    None => {}
                }
                if enter {
                    act(UpdateAction::Restart);
                }
                if esc {
                    act(UpdateAction::Close);
                }
            }
            Model::Failed { error, retry, .. } => {
                app_icon(ui, true);
                let title = match retry {
                    Some(Retry::Check) => "Finder couldn’t check for updates.",
                    Some(Retry::Install) => "Finder couldn’t install the update.",
                    None => "The update couldn’t be completed.",
                };
                let y = headline(ui, title, &error.message);
                let t = ui.theme.clone();
                let w = ui.size.w - TEXT_X - PAD;
                let dl = ui.layout(&error.detail, FontSpec::mono(10.5).with_line_height(13.0), TextOpts { max_width: Some(w - 16.0), max_lines: 3, truncate: Truncate::End, align: Align::Left });
                let box_r = rect(TEXT_X, y + 12.0, w, dl.height + 12.0);
                ui.fill_bordered(box_r, 8.0, t.text_field_bg, t.separator, 1.0);
                ui.text(&dl, pt(box_r.x + 8.0, box_r.y + 6.0), t.secondary);
                let can_retry = retry.is_some();
                let items: Vec<(&str, bool, bool)> = if can_retry { vec![("Close", false, true), ("Retry", true, true)] } else { vec![("Close", true, true)] };
                match buttons_right(ui, id.with("b"), by, &items) {
                    Some(0) => act(UpdateAction::Close),
                    Some(_) => act(UpdateAction::Retry),
                    None => {}
                }
                if enter {
                    act(if can_retry { UpdateAction::Retry } else { UpdateAction::Close });
                }
                if esc {
                    act(UpdateAction::Close);
                }
            }
        }
        out
    }

    /// The release notes in a scrolling box.
    fn draw_notes(&mut self, ui: &mut Ui, id: Id, r: Rect, blocks: &[Block]) {
        let t = ui.theme.clone();
        ui.fill_bordered(r, 8.0, t.text_field_bg, t.separator, 1.0);
        let inner = r.inset(1.0);
        let tw = inner.w - 28.0;
        // Lay everything out once to know the height.
        struct Item {
            y: f32,
            x: f32,
            layout: Arc<TextLayout>,
            bullet: Option<String>,
            code: bool,
        }
        let mut items = Vec::new();
        let mut y = 12.0;
        for (i, b) in blocks.iter().enumerate() {
            match b {
                Block::Heading { level, spans } => {
                    if i > 0 {
                        y += 6.0;
                    }
                    let size = match level {
                        1 => 15.0,
                        2 => 13.5,
                        _ => 12.5,
                    };
                    let (text, em) = flatten(spans, true);
                    let layout = ui.p.res.text.layout_emphasized(&text, FontSpec::bold(size), wrap_opts(tw), em);
                    items.push(Item { y, x: 0.0, bullet: None, code: false, layout: layout.clone() });
                    y += layout.height + 6.0;
                }
                Block::Paragraph(spans) => {
                    let (text, em) = flatten(spans, false);
                    let layout = ui.p.res.text.layout_emphasized(&text, FontSpec::regular(12.0), wrap_opts(tw), em);
                    items.push(Item { y, x: 0.0, bullet: None, code: false, layout: layout.clone() });
                    y += layout.height + 8.0;
                }
                Block::Bullet { depth, marker, spans } => {
                    let indent = 6.0 + *depth as f32 * 16.0;
                    let (text, em) = flatten(spans, false);
                    let layout = ui.p.res.text.layout_emphasized(&text, FontSpec::regular(12.0), wrap_opts(tw - indent - 14.0), em);
                    let bullet = match marker {
                        Some(n) => format!("{n}."),
                        None => "•".to_string(),
                    };
                    items.push(Item { y, x: indent + 14.0, bullet: Some(bullet), code: false, layout: layout.clone() });
                    y += layout.height + 4.0;
                }
                Block::Code(text) => {
                    let layout = ui.layout(text, FontSpec::mono(11.0).with_line_height(14.0), TextOpts { max_width: Some(tw - 16.0), max_lines: 0, truncate: Truncate::None, align: Align::Left });
                    items.push(Item { y, x: 8.0, bullet: None, code: true, layout: layout.clone() });
                    y += layout.height + 14.0;
                }
                Block::Rule => y += 8.0,
            }
        }
        if blocks.is_empty() {
            let l = ui.layout("No release notes were provided for this version.", FontSpec::regular(12.0), TextOpts::unbounded());
            ui.text(&l, pt(inner.x + 14.0, inner.y + 12.0), t.secondary);
        }
        let content_h = y + 8.0;
        self.notes.update(ui, id, inner, gfx::Size::new(inner.w, content_h.max(inner.h)));
        let off = self.notes.offset().y;
        ui.push_clip(inner, 7.0);
        for it in &items {
            let top = inner.y + it.y - off;
            let x = inner.x + 14.0 + it.x;
            let hh = it.layout.height;
            if top + hh < inner.y - 4.0 || top > inner.bottom() + 4.0 {
                continue;
            }
            if it.code {
                ui.fill(rect(inner.x + 12.0, top - 4.0, tw + 4.0, hh + 8.0), 6.0, t.control_fill);
            }
            if let Some(b) = &it.bullet {
                let bl = ui.layout(b, FontSpec::regular(12.0), TextOpts::unbounded());
                ui.text(&bl, pt(x - 4.0 - bl.width.max(8.0), top), t.secondary);
            }
            ui.text(&it.layout, Point { x, y: top }, t.label);
        }
        ui.pop_clip();
        let _: Color = t.label;
    }
}

fn wrap_opts(w: f32) -> TextOpts {
    TextOpts { max_width: Some(w.max(40.0)), max_lines: 0, truncate: Truncate::None, align: Align::Left }
}

/// Text of the spans, with the byte ranges of bold and code spans (`all` makes everything bold).
fn flatten(spans: &[Span], all: bool) -> (String, Vec<(usize, usize)>) {
    let mut text = String::new();
    let mut em = Vec::new();
    for s in spans {
        let start = text.len();
        text.push_str(&s.text);
        if !all && (s.bold || s.code) && text.len() > start {
            em.push((start, text.len()));
        }
    }
    (text, em)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flatten_marks_bold_and_code_ranges() {
        let spans = update::notes::inline("a **b** `c` d");
        let (text, em) = flatten(&spans, false);
        assert_eq!(text, "a b c d");
        assert_eq!(em, vec![(2, 3), (4, 5)]);
        let (_, all) = flatten(&spans, true);
        assert!(all.is_empty(), "headings are bold as a whole");
    }

    #[test]
    fn window_heights_leave_room_for_the_content() {
        assert!(height(&Model::Checking) < height(&Model::Failed { error: update::Error::new(update::ErrorKind::Network, "x", "y"), retry: None, offer: None }));
        assert!(height(&Model::UpToDate { current: "1".into(), latest: None }) >= 200);
    }
}
