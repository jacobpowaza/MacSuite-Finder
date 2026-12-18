//! Window chrome: frame, traffic lights, Liquid Glass toolbar controls.

use gfx::{Affine, Color, FontSpec, Point, Rect, TextOpts, Truncate, pt, rect};
use platform::CursorIcon;
use ui::anim::Spring;
use ui::theme::metrics as m;
use ui::{Id, Request, Sense, Ui};

use crate::sym;

/// Draw a symbol by name, centered in `r` at `size`.
pub fn symbol(ui: &mut Ui, name: &str, center: Point, size: f32, color: Color) {
    let r = rect(center.x - size * 0.5, center.y - size * 0.5, size, size);
    match sym::get(name) {
        Some(svg) => ui.symbol(svg, r, color),
        None => {
            // Missing glyph: draw nothing visible but log once in debug builds.
            log::trace!("missing symbol {name}");
        }
    }
}

/// The window background with Tahoe's large continuous corners, rim and outline.
pub fn window_frame(ui: &mut Ui, r: Rect, radius: f32) {
    let t = ui.theme;
    ui.fill(r, radius, t.window_bg);
    // 1 pt light rim inside a 0.5 pt dark outline.
    ui.stroke(r.inset(0.5), radius - 0.5, t.window_rim.mul_alpha(0.55), 1.0);
    ui.stroke(r, radius, t.window_outline.mul_alpha(if t.is_dark() { 0.9 } else { 0.35 }), 0.5);
}

/// Close / minimize / zoom buttons. Returns true if any is hovered.
pub fn traffic_lights(ui: &mut Ui, active: bool, fullscreen: bool) {
    let group = rect(m::TRAFFIC_FIRST_CENTER - 13.0, m::TRAFFIC_FIRST_CENTER - 13.0, m::TRAFFIC_PITCH * 2.0 + 26.0, 26.0);
    let gid = Id::new("traffic");
    // The group is registered first so the buttons, registered after it, sit on top of it. Only the
    // topmost region counts as hovered, so the group is hovered between the buttons and a button
    // is hovered over its own circle: the glyphs show for either.
    let gr = ui.interact(gid, group, Sense::HOVER);
    let d = m::TRAFFIC_DIAMETER;
    let mut buttons = Vec::with_capacity(3);
    for i in 0..3 {
        let c = pt(m::TRAFFIC_FIRST_CENTER + m::TRAFFIC_PITCH * i as f32, m::TRAFFIC_FIRST_CENTER);
        let r = rect(c.x - d * 0.5, c.y - d * 0.5, d, d);
        let resp = ui.interact_rounded(gid.with(i), r.inset(-2.0), 9.0, Sense::CLICK);
        buttons.push((r, resp));
    }
    let show_glyphs = gr.hovered || buttons.iter().any(|(_, r)| r.hovered || r.held);
    let colors = [Color::hex(0xFF5F57), Color::hex(0xFEBC2E), Color::hex(0x28C840)];
    let dark = ui.is_dark();
    for (i, (r, resp)) in buttons.iter().enumerate() {
        let r = *r;
        let enabled = !(fullscreen && i == 1);
        let lit = (active || show_glyphs) && enabled;
        let mut fill = if lit {
            colors[i]
        } else if dark {
            Color::rgba(1.0, 1.0, 1.0, 0.18)
        } else {
            Color::rgba(0.0, 0.0, 0.0, 0.14)
        };
        if resp.held && resp.pressed_inside && enabled {
            fill = fill.lerp(Color::BLACK, 0.22);
        }
        ui.fill(r, d * 0.5, fill);
        ui.stroke(r.inset(-0.25), d * 0.5 + 0.25, Color::rgba(0.0, 0.0, 0.0, if lit { 0.18 } else { 0.06 }), 0.5);
        if show_glyphs && enabled {
            let g = Color::rgba(0.0, 0.0, 0.0, 0.55);
            let svg = [TL_CLOSE, TL_MIN, if fullscreen { TL_UNZOOM } else { TL_ZOOM }][i];
            ui.symbol(svg, r, g);
        }
        if resp.clicked && enabled {
            match i {
                0 => ui.request(Request::Close),
                1 => ui.request(Request::Minimize),
                _ => ui.request(Request::SetFullscreen(!fullscreen)),
            }
        }
    }
}

// Traffic light glyphs, drawn on the 14 pt button (viewBox matches the button).
const TL_CLOSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 14"><path d="M4.3 4.3l5.4 5.4M9.7 4.3l-5.4 5.4" stroke="#000" stroke-width="1.25" stroke-linecap="round"/></svg>"##;
const TL_MIN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 14"><path d="M3.6 7h6.8" stroke="#000" stroke-width="1.3" stroke-linecap="round"/></svg>"##;
const TL_ZOOM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 14"><path d="M4 4h4.6L4 8.6z M10 10H5.4L10 5.4z" fill="#000"/></svg>"##;
const TL_UNZOOM: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 14 14"><path d="M7 7H2.9L7 2.9z M7 7h4.1L7 11.1z" fill="#000"/></svg>"##;

/// A Liquid Glass capsule background. `press` (0..1) adds the interactive glow.
pub fn glass_capsule(ui: &mut Ui, r: Rect, press: f32) {
    let mut g = ui.theme.glass_control();
    if press > 0.0 {
        let glow = if ui.is_dark() { Color::rgba(1.0, 1.0, 1.0, 0.10 * press) } else { Color::rgba(1.0, 1.0, 1.0, 0.25 * press) };
        g.glow = glow;
    }
    // Soft contact shadow under floating glass.
    let sh = if ui.is_dark() { 0.28 } else { 0.10 };
    ui.shadow(r, r.h * 0.5, pt(0.0, 2.0), 6.0, -1.0, Color::rgba(0.0, 0.0, 0.0, sh));
    ui.glass(r, r.h * 0.5, &g);
}

pub struct SegItem<'a> {
    pub symbol: &'a str,
    pub enabled: bool,
    pub tooltip: &'a str,
    /// Width of this segment.
    pub width: f32,
    /// Draw a small chevron after the symbol (pull-down).
    pub chevron: bool,
}

/// One glass capsule containing several icon buttons. Returns the index clicked, if any, and
/// the index pressed for menus (`menu` is reported on mouse-down like macOS pull-downs).
pub struct SegResult {
    pub clicked: Option<usize>,
    pub pressed: Option<usize>,
    pub rects: Vec<Rect>,
}

/// Capsule of toolbar buttons. `selected` highlights one segment with a lighter pill (view
/// switcher). `dividers` draws hairlines between segments (back/forward).
pub fn capsule_group(ui: &mut Ui, id: Id, x: f32, y: f32, items: &[SegItem], selected: Option<usize>, dividers: bool) -> SegResult {
    let h = m::TOOLBAR_CONTROL_H;
    let w: f32 = items.iter().map(|i| i.width).sum();
    let r = rect(x, y, w, h);
    // Press state for the whole capsule drives the glass glow and a slight scale (Liquid Glass
    // interactive response).
    let mut any_held = false;
    let mut rects = Vec::with_capacity(items.len());
    let mut cx = x;
    for it in items {
        rects.push(rect(cx, y, it.width, h));
        cx += it.width;
    }
    let mut res = SegResult { clicked: None, pressed: None, rects: rects.clone() };
    let mut resps = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let resp = ui.interact(id.with(i), rects[i], if it.enabled { Sense::CLICK } else { Sense::BLOCK });
        if resp.held && resp.pressed_inside {
            any_held = true;
        }
        if resp.clicked {
            res.clicked = Some(i);
        }
        if resp.pressed {
            res.pressed = Some(i);
        }
        resps.push(resp);
    }
    let press = ui.anim_bool(id.with("press"), any_held, Spring::GLASS_PRESS);
    let scale = 1.0 + 0.04 * press;
    let c = r.center();
    ui.push_transform(Affine::scale_about(scale, c));
    glass_capsule(ui, r, press);
    let dark = ui.is_dark();
    if let Some(s) = selected {
        let sr = rects[s].inset_xy(3.0, 3.0);
        let fill = if dark { Color::rgba(1.0, 1.0, 1.0, 0.14) } else { Color::rgba(0.0, 0.0, 0.0, 0.08) };
        ui.fill(sr, sr.h * 0.5, fill);
    }
    for (i, it) in items.iter().enumerate() {
        let rr = rects[i];
        let held = resps[i].held && resps[i].pressed_inside;
        let base = ui.theme.label;
        let mut col = if it.enabled { base } else { base.mul_alpha(0.35) };
        if held {
            col = col.mul_alpha(0.7);
        }
        let mut center = rr.center();
        if it.chevron {
            center.x -= 5.0;
            symbol(ui, "chevron.down", pt(rr.right() - 13.0, rr.center().y + 0.5), 9.0, col.mul_alpha(0.8));
        }
        symbol(ui, it.symbol, center, 17.0, col);
        if dividers && i + 1 < items.len() {
            let sep = if dark { Color::rgba(1.0, 1.0, 1.0, 0.12) } else { Color::rgba(0.0, 0.0, 0.0, 0.10) };
            ui.fill(rect(rr.right() - 0.25, rr.y + 10.0, 0.5, rr.h - 20.0), 0.0, sep);
        }
        if resps[i].hovered && !it.tooltip.is_empty() {
            ui.set_cursor(CursorIcon::Default);
        }
    }
    ui.pop_transform();
    res
}

/// Window title in the toolbar (15 pt bold), truncated to `max_w`.
pub fn title(ui: &mut Ui, s: &str, x: f32, center_y: f32, max_w: f32) -> f32 {
    let font = FontSpec::bold(15.0);
    let l = ui.layout(s, font, TextOpts::single_line(max_w.max(10.0), Truncate::End));
    let y = center_y - l.height * 0.5;
    let col = ui.theme.label;
    ui.text(&l, pt(x, y), col);
    l.width
}
