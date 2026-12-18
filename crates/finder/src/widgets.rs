//! Standard controls measured from macOS 26 (see `reference/SPEC.md`, "Settings window"):
//! checkbox, pop-up button, switch, slider, segmented control, push button, text field, and a
//! plain window frame with a centered title for utility windows (Settings, View Options).

use gfx::{Color, FontSpec, Rect, TextOpts, Truncate, pt, rect};
use ui::anim::Spring;
use ui::{EditResponse, EditStyle, Id, Sense, TextEdit, Ui};

use crate::chrome::symbol;

/// Checkbox: 16 pt rounded box, 13 pt label 6 pt after it. Returns true when toggled.
/// `mixed` draws the dash (mixed state) instead of a check.
pub fn checkbox(ui: &mut Ui, id: Id, x: f32, y: f32, label: &str, checked: bool, enabled: bool) -> bool {
    checkbox_ex(ui, id, x, y, 16.0, label, if checked { 1 } else { 0 }, enabled)
}

/// Checkbox with an explicit size (tables use 14 pt) and state 0 off, 1 on, 2 mixed.
#[allow(clippy::too_many_arguments)]
pub fn checkbox_ex(ui: &mut Ui, id: Id, x: f32, y: f32, size: f32, label: &str, state: u8, enabled: bool) -> bool {
    let t = ui.theme.clone();
    let l = if label.is_empty() { None } else { Some(ui.layout(label, FontSpec::regular(13.0), TextOpts::unbounded())) };
    let lw = l.as_ref().map(|l| 6.0 + l.width).unwrap_or(0.0);
    let r = ui.interact(id, rect(x, y, size + lw, size.max(18.0)), if enabled { Sense::CLICK } else { Sense::BLOCK });
    let br = rect(x, y + (size.max(18.0) - size) * 0.5, size, size);
    let alpha = if enabled { 1.0 } else { 0.45 };
    if state > 0 {
        let fill = if r.held { t.accent.mul_alpha(0.8) } else { t.accent };
        ui.fill(br, size * 0.25, fill.mul_alpha(alpha));
        if state == 2 {
            ui.fill(rect(br.center().x - size * 0.22, br.center().y - 1.0, size * 0.44, 2.0), 1.0, Color::WHITE.mul_alpha(alpha));
        } else {
            symbol(ui, "checkmark", br.center(), size * 0.62, Color::WHITE.mul_alpha(alpha));
        }
    } else {
        let fill = if r.held { t.control_fill_pressed } else { t.control_fill };
        if t.is_dark() {
            ui.fill(br, size * 0.25, fill.mul_alpha(alpha));
        } else {
            // Light mode: white box with a gray rim.
            ui.fill_bordered(br, size * 0.25, if r.held { fill } else { Color::WHITE }, Color::rgba(0.0, 0.0, 0.0, 0.22 * alpha), 1.0);
        }
    }
    if let Some(l) = l {
        ui.text(&l, pt(br.right() + 6.0, br.center().y - l.height * 0.5), t.label.mul_alpha(alpha));
    }
    enabled && r.clicked
}

/// Pop-up button: 24 pt tall, label (with an optional symbol) and up/down chevrons at the right.
/// Returns the button rect when pressed (to anchor the menu).
pub fn popup(ui: &mut Ui, id: Id, r: Rect, label: &str, sym: Option<&str>) -> Option<Rect> {
    let t = ui.theme.clone();
    let resp = ui.interact(id, r, Sense::CLICK);
    ui.fill(r, 7.0, if resp.held { t.control_fill_pressed } else { t.control_fill });
    let mut x = r.x + 10.0;
    if let Some(s) = sym {
        symbol(ui, s, pt(x + 7.0, r.center().y), 13.0, t.label);
        x += 22.0;
    }
    let l = ui.layout(label, FontSpec::regular(13.0), TextOpts::single_line((r.right() - 26.0 - x).max(10.0), Truncate::End));
    ui.text(&l, pt(x, r.center().y - l.height * 0.5), t.label);
    symbol(ui, "chevron.up.down", pt(r.right() - 13.0, r.center().y), 10.5, t.secondary);
    if resp.pressed { Some(r) } else { None }
}

/// Mini switch for table rows: 26 × 15 pt track, 13 pt knob. `enabled` false dims it and
/// ignores clicks. Returns true when toggled.
pub fn mini_switch(ui: &mut Ui, id: Id, x: f32, y: f32, on: bool, enabled: bool) -> bool {
    let t = ui.theme.clone();
    let r = rect(x, y, 26.0, 15.0);
    let resp = ui.interact(id, r.expand(3.0), if enabled { Sense::CLICK } else { Sense::BLOCK });
    let k = ui.anim(id.with("k"), if on { 1.0 } else { 0.0 }, Spring::SMOOTH);
    let alpha = if enabled { 1.0 } else { 0.45 };
    let off_fill = if t.is_dark() { Color::rgba(1.0, 1.0, 1.0, 0.16) } else { Color::rgba(0.0, 0.0, 0.0, 0.12) };
    ui.fill(r, 7.5, off_fill.lerp(t.accent, k).mul_alpha(alpha));
    let kw = 13.0 + if resp.held && enabled { 2.0 } else { 0.0 };
    let knob = rect(r.x + 1.0 + (r.w - 2.0 - kw) * k, r.y + 1.0, kw, 13.0);
    ui.shadow(knob, 6.5, pt(0.0, 0.5), 1.5, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.25 * alpha));
    ui.fill(knob, 6.5, Color::WHITE.mul_alpha(if enabled { 1.0 } else { 0.8 }));
    enabled && resp.clicked
}

/// Horizontal slider over `r` (track centered vertically). Returns the new value while dragged.
pub fn slider(ui: &mut Ui, id: Id, r: Rect, value: f32, min: f32, max: f32) -> Option<f32> {
    let t = ui.theme.clone();
    let resp = ui.interact(id, r.inset_xy(-6.0, -6.0), Sense::DRAG);
    let frac = ((value - min) / (max - min)).clamp(0.0, 1.0);
    let ty = r.center().y;
    let track = rect(r.x, ty - 2.0, r.w, 4.0);
    ui.fill(track, 2.0, t.control_fill);
    ui.fill(rect(r.x, ty - 2.0, r.w * frac, 4.0), 2.0, t.accent);
    let kx = r.x + r.w * frac;
    let knob = rect(kx - 10.0, ty - 10.0, 20.0, 20.0);
    ui.shadow(knob, 10.0, pt(0.0, 1.0), 3.0, 0.0, Color::rgba(0.0, 0.0, 0.0, 0.3));
    ui.fill(knob, 10.0, Color::WHITE);
    if resp.held || resp.pressed {
        let f = ((ui.input.pointer.x - r.x) / r.w).clamp(0.0, 1.0);
        let v = min + f * (max - min);
        if (v - value).abs() > f32::EPSILON {
            return Some(v);
        }
    }
    None
}

/// Capsule push button; `default` draws it in the accent color.
pub fn button(ui: &mut Ui, id: Id, r: Rect, label: &str, default: bool, enabled: bool) -> bool {
    crate::panel::button(ui, id, r, label, default, enabled)
}

/// Rounded text field around a `TextEdit`. `focused` draws the focus ring and routes the caret.
pub fn text_field(ui: &mut Ui, id: Id, r: Rect, edit: &mut TextEdit, focused: bool, placeholder: &str) -> EditResponse {
    let t = ui.theme.clone();
    if focused {
        // Focus ring outside the field (the field fill is translucent, so not a fill under it).
        ui.stroke(r.expand(1.75), 7.75, t.accent.with_alpha(0.5), 3.5);
    }
    ui.fill_bordered(r, 6.0, t.text_field_bg, t.separator, 1.0);
    if edit.text.is_empty() && !placeholder.is_empty() {
        let l = ui.layout(placeholder, FontSpec::regular(13.0), TextOpts::single_line(r.w - 14.0, Truncate::End));
        ui.text(&l, pt(r.x + 7.0, r.center().y - l.height * 0.5), t.tertiary);
    }
    let st = EditStyle { font: FontSpec::regular(13.0), color: t.label, selection: t.accent.with_alpha(0.35), caret: t.label, align: gfx::Align::Left, multiline: false };
    edit.draw(ui, id, r.inset_xy(7.0, (r.h - 16.0) * 0.5), &st, focused)
}

/// 13 pt section label ("Show these items on the desktop:").
pub fn section_label(ui: &mut Ui, x: f32, y: f32, s: &str) {
    let t = ui.theme.clone();
    let l = ui.layout(s, FontSpec::regular(13.0), TextOpts::unbounded());
    ui.text(&l, pt(x, y), t.label);
}

/// Secondary help text wrapped to `w`; returns its height.
pub fn help_text(ui: &mut Ui, x: f32, y: f32, w: f32, s: &str) -> f32 {
    let t = ui.theme.clone();
    let l = ui.layout(s, FontSpec::regular(11.0).with_line_height(13.0), TextOpts { max_width: Some(w), max_lines: 0, truncate: Truncate::None, align: gfx::Align::Left });
    ui.text(&l, pt(x, y), t.secondary);
    l.height
}

/// Utility window chrome: frame, traffic lights at (16, 16) with minimize/zoom disabled, a
/// centered 15 pt bold title (baseline 19.5 pt), and a drag zone over the title bar.
pub fn utility_frame(ui: &mut Ui, title: &str, focused: bool, bar_h: f32) -> Rect {
    let t = ui.theme.clone();
    let w = ui.size.w;
    let h = ui.size.h;
    let win = rect(0.0, 0.0, w, h);
    let radius = ui::theme::metrics::WINDOW_RADIUS;
    ui.scene.clear = Color::TRANSPARENT;
    crate::chrome::window_frame(ui, win, radius);
    let drag = ui.interact(Id::new("util-drag"), rect(60.0, 0.0, w - 60.0, bar_h), Sense::DRAG);
    if drag.drag_started {
        ui.request(ui::Request::BeginMove);
    }
    let tl = ui.layout(title, FontSpec::bold(15.0), TextOpts::single_line(w - 140.0, Truncate::End));
    ui.text(&tl, pt(w * 0.5 - tl.width * 0.5, 19.5 - tl.first_baseline()), t.label);
    // Traffic lights: close live, minimize and zoom disabled.
    let close = rect(16.0 - 7.0, 16.0 - 7.0, 14.0, 14.0);
    let cr = ui.interact(Id::new("util-close"), close.expand(3.0), Sense::CLICK);
    let gray = Color::rgba(0.31, 0.32, 0.33, 1.0);
    ui.fill(close, 7.0, if focused { Color::rgb8(0xFF, 0x5F, 0x57) } else { gray });
    if cr.hovered {
        symbol(ui, "xmark", close.center(), 8.0, Color::rgba(0.0, 0.0, 0.0, 0.6));
    }
    for i in 1..3 {
        let c = rect(16.0 + 23.0 * i as f32 - 7.0, 9.0, 14.0, 14.0);
        ui.fill(c, 7.0, gray);
    }
    if cr.clicked {
        ui.request(ui::Request::Close);
    }
    win
}
