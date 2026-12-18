//! Alerts shown as sheets over a browser window (rename conflicts, delete confirmation, errors).
//!
//! Layout follows the macOS 26 alert: a rounded glass panel centered on the window, the app or
//! caution icon on top, a bold title, a smaller message, and capsule buttons (side by side when
//! there are two, stacked when there are more). Return chooses the default button, Escape the
//! cancel button.

use gfx::{Align, Color, FontSpec, Point, Rect, TextOpts, Truncate, pt, rect};
use platform::Key;
use ui::anim::Spring;
use ui::{Id, Sense, Ui};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlertIcon {
    /// The app icon (informational).
    App,
    /// Caution triangle (destructive or irreversible actions).
    Caution,
}

#[derive(Clone, Debug)]
pub struct Alert<K> {
    pub kind: K,
    pub title: String,
    pub message: String,
    pub buttons: Vec<String>,
    /// Index of the default (accent) button, chosen by Return.
    pub default: Option<usize>,
    /// Index of the button chosen by Escape.
    pub cancel: Option<usize>,
    /// Button drawn in red (e.g. "Delete").
    pub destructive: Option<usize>,
    pub icon: AlertIcon,
    /// Optional "Do this for all" style checkbox.
    pub checkbox: Option<(String, bool)>,
    /// Technical detail behind a "Show Details" disclosure (error output, for example).
    pub details: Option<String>,
    details_open: bool,
    opened: Option<f64>,
    closing: Option<(f64, usize)>,
}

/// The user's answer: button index and the checkbox state.
pub struct AlertAnswer<K> {
    pub kind: K,
    pub button: usize,
    pub checked: bool,
}

const W: f32 = 272.0;
const PAD: f32 = 20.0;
const BTN_H: f32 = 30.0;
const RADIUS: f32 = 26.0;
const CLOSE_SECS: f64 = 0.16;
/// Most lines of details shown (error output is cut to its first lines anyway).
const DETAIL_LINES: usize = 12;

impl<K: Clone> Alert<K> {
    pub fn new(kind: K, title: impl Into<String>, message: impl Into<String>) -> Alert<K> {
        Alert {
            kind,
            title: title.into(),
            message: message.into(),
            buttons: vec!["OK".into()],
            default: Some(0),
            cancel: Some(0),
            destructive: None,
            icon: AlertIcon::App,
            checkbox: None,
            details: None,
            details_open: false,
            opened: None,
            closing: None,
        }
    }

    /// Buttons in display order (macOS 26: cancel first/left, default last/right).
    pub fn buttons(mut self, b: &[&str], default: Option<usize>, cancel: Option<usize>) -> Self {
        self.buttons = b.iter().map(|s| s.to_string()).collect();
        self.default = default;
        self.cancel = cancel;
        self
    }

    pub fn caution(mut self) -> Self {
        self.icon = AlertIcon::Caution;
        self
    }

    pub fn destructive(mut self, i: usize) -> Self {
        self.destructive = Some(i);
        self
    }

    pub fn checkbox(mut self, label: impl Into<String>) -> Self {
        self.checkbox = Some((label.into(), false));
        self
    }

    /// Put `text` under a "Show Details" disclosure (closed at first). Empty text adds nothing.
    pub fn details(mut self, text: impl Into<String>) -> Self {
        let t = text.into();
        self.details = (!t.trim().is_empty()).then_some(t);
        self
    }

    fn details_layout(&self, ui: &mut Ui) -> Option<std::sync::Arc<gfx::TextLayout>> {
        let d = self.details.as_ref().filter(|_| self.details_open)?;
        Some(ui.layout(d, FontSpec::mono(11.0).with_line_height(14.0), TextOpts { max_width: Some(W - PAD * 2.0 - 16.0), max_lines: DETAIL_LINES, truncate: Truncate::End, align: Align::Left }))
    }

    fn layout_height(&self, ui: &mut Ui) -> (f32, std::sync::Arc<gfx::TextLayout>, std::sync::Arc<gfx::TextLayout>) {
        let tw = W - PAD * 2.0;
        let title = ui.layout(&self.title, FontSpec::bold(13.0), TextOpts { max_width: Some(tw), max_lines: 0, truncate: Truncate::None, align: Align::Center });
        let msg = ui.layout(&self.message, FontSpec::regular(11.0).with_line_height(14.0), TextOpts { max_width: Some(tw), max_lines: 0, truncate: Truncate::None, align: Align::Center });
        let mut h = PAD + 64.0 + 14.0 + title.height;
        if !self.message.is_empty() {
            h += 8.0 + msg.height;
        }
        if self.checkbox.is_some() {
            h += 12.0 + 18.0;
        }
        if self.details.is_some() {
            h += 10.0 + 18.0;
            if let Some(d) = self.details_layout(ui) {
                h += 8.0 + d.height + 12.0;
            }
        }
        let rows = if self.buttons.len() <= 2 { 1 } else { self.buttons.len() };
        h += 18.0 + rows as f32 * BTN_H + (rows.saturating_sub(1)) as f32 * 8.0 + PAD;
        (h, title, msg)
    }

    /// Draw over `win` (window coordinates). Returns the answer once the close animation ended.
    pub fn ui(&mut self, ui: &mut Ui, win: Rect) -> Option<AlertAnswer<K>> {
        let now = ui.time();
        // The key or click that opened the alert belongs to the frame that opened it.
        let first_frame = self.opened.is_none();
        let opened = *self.opened.get_or_insert(now);
        let id = Id::new("alert");
        let t = ui.theme.clone();

        // Block everything underneath and dim the window slightly.
        ui.interact(id.with("scrim"), win, Sense::CLICK);
        let appear = ui.anim_from(id.with("appear"), 0.0, if self.closing.is_some() { 0.0 } else { 1.0 }, Spring::QUICK);
        let _ = opened;
        ui.fill(win, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.18 * appear));

        let (h, title, msg) = self.layout_height(ui);
        let scale = 0.92 + 0.08 * appear;
        let base = rect(win.center().x - W * 0.5, win.center().y - h * 0.5 - 20.0, W, h);
        let panel = base.scale_about_center(scale);
        ui.push_opacity(appear.clamp(0.0, 1.0));
        ui.shadow(panel, RADIUS, pt(0.0, 18.0), 34.0, 0.0, Color::rgba(0.0, 0.0, 0.0, if t.is_dark() { 0.55 } else { 0.28 }));
        let mut g = t.glass_menu();
        g.tint = t.menu_fill.with_alpha(0.92);
        ui.glass(panel, RADIUS, &g);
        ui.glass_barrier();
        ui.fill_bordered(panel, RADIUS, Color::TRANSPARENT, t.menu_rim, 1.0);

        let ox = panel.x;
        let mut y = panel.y + PAD;
        let icon_r = rect(panel.center().x - 32.0, y, 64.0, 64.0);
        let dark = t.is_dark();
        match self.icon {
            AlertIcon::App => ui.svg(crate::icons::by_name("app-icon", dark), icon_r, 1.0),
            AlertIcon::Caution => {
                ui.svg(crate::icons::by_name("caution", dark), icon_r, 1.0);
                ui.svg(crate::icons::by_name("app-icon", dark), rect(icon_r.right() - 30.0, icon_r.bottom() - 30.0, 30.0, 30.0), 1.0);
            }
        }
        y += 64.0 + 14.0;
        ui.text(&title, pt(ox + PAD + (W - PAD * 2.0 - title.width) * 0.5, y), t.label);
        y += title.height;
        if !self.message.is_empty() {
            y += 8.0;
            ui.text(&msg, pt(ox + PAD + (W - PAD * 2.0 - msg.width) * 0.5, y), t.label);
            y += msg.height;
        }
        if let Some((label, checked)) = &mut self.checkbox {
            y += 12.0;
            let l = ui.layout(label, FontSpec::regular(12.0), TextOpts::single_line(W - PAD * 2.0 - 24.0, Truncate::End));
            let total = 16.0 + 6.0 + l.width;
            let bx = panel.center().x - total * 0.5;
            let br = rect(bx, y + 1.0, 16.0, 16.0);
            let r = ui.interact(id.with("check"), rect(bx, y, total, 18.0), Sense::CLICK);
            if r.clicked {
                *checked = !*checked;
            }
            if *checked {
                ui.fill(br, 4.0, t.accent);
                crate::chrome::symbol(ui, "checkmark", br.center(), 10.0, Color::WHITE);
            } else {
                ui.fill_bordered(br, 4.0, t.control_fill, t.separator, 1.0);
            }
            ui.text(&l, pt(bx + 22.0, y + (18.0 - l.height) * 0.5), t.label);
            y += 18.0;
        }
        if self.details.is_some() {
            // Disclosure: chevron and "Show Details" / "Hide Details", centered.
            y += 10.0;
            let label = if self.details_open { "Hide Details" } else { "Show Details" };
            let l = ui.layout(label, FontSpec::regular(12.0), TextOpts::unbounded());
            let total = 12.0 + 4.0 + l.width;
            let dx = panel.center().x - total * 0.5;
            let r = ui.interact(id.with("details"), rect(dx - 4.0, y - 1.0, total + 8.0, 20.0), Sense::CLICK);
            if r.clicked {
                self.details_open = !self.details_open;
            }
            let col = if r.held { t.accent.mul_alpha(0.7) } else { t.accent };
            crate::chrome::symbol(ui, if self.details_open { "chevron.down" } else { "chevron.right" }, pt(dx + 6.0, y + 9.0), 9.0, col);
            ui.text(&l, pt(dx + 16.0, y + (18.0 - l.height) * 0.5), col);
            y += 18.0;
            if let Some(d) = self.details_layout(ui) {
                y += 8.0;
                let br = rect(ox + PAD, y, W - PAD * 2.0, d.height + 12.0);
                ui.fill_bordered(br, 8.0, t.text_field_bg, t.separator, 1.0);
                ui.text(&d, pt(br.x + 8.0, br.y + 6.0), t.label);
                y += br.h;
            }
        }
        y += 18.0;

        let mut chosen = None;
        let n = self.buttons.len();
        let rects: Vec<Rect> = if n <= 2 {
            let bw = (W - PAD * 2.0 - 8.0 * (n as f32 - 1.0)) / n as f32;
            (0..n).map(|i| rect(ox + PAD + i as f32 * (bw + 8.0), y, bw, BTN_H)).collect()
        } else {
            (0..n).map(|i| rect(ox + PAD, y + i as f32 * (BTN_H + 8.0), W - PAD * 2.0, BTN_H)).collect()
        };
        for (i, (label, r)) in self.buttons.iter().zip(&rects).enumerate() {
            let resp = ui.interact(id.with(("btn", i)), *r, Sense::CLICK);
            let is_default = self.default == Some(i);
            let press = ui.anim(id.with(("press", i)), if resp.held { 1.0 } else { 0.0 }, Spring::QUICK);
            let (fill, text) = if is_default {
                (t.accent, Color::WHITE)
            } else {
                (t.control_fill, if self.destructive == Some(i) { t.sys.red } else { t.label })
            };
            let fill = if resp.held { fill.mul_alpha(0.8) } else { fill };
            ui.fill(r.scale_about_center(1.0 + press * 0.03), BTN_H * 0.5, fill);
            let l = ui.layout(label, FontSpec::regular(13.0), TextOpts::single_line(r.w - 16.0, Truncate::End));
            ui.text(&l, pt(r.center().x - l.width * 0.5, r.center().y - l.height * 0.5), text);
            if resp.clicked {
                chosen = Some(i);
            }
        }
        ui.pop_opacity();

        let keys = if first_frame { Vec::new() } else { ui.input.keys.clone() };
        for k in keys {
            match k.key {
                Key::Enter => chosen = chosen.or(self.default),
                Key::Escape => chosen = chosen.or(self.cancel),
                Key::Char('.') if crate::keymap::command_chord(&k, '.') => chosen = chosen.or(self.cancel),
                _ => {}
            }
        }
        if self.closing.is_none()
            && let Some(b) = chosen
        {
            self.closing = Some((now, b));
        }
        if let Some((t0, b)) = self.closing {
            if now - t0 >= CLOSE_SECS {
                return Some(AlertAnswer { kind: self.kind.clone(), button: b, checked: self.checkbox.as_ref().is_some_and(|c| c.1) });
            }
            ui.animate_continuously();
        }
        if appear < 0.999 {
            ui.animate_continuously();
        }
        let _: Point = pt(0.0, 0.0);
        None
    }
}
