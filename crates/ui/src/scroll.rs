//! macOS-style scrolling: pixel-exact touchpad tracking with rubber banding at the edges,
//! momentum (kinetic) scrolling after the fingers lift, bounce when momentum hits an edge,
//! accelerated smooth wheel scrolling and overlay scrollbars that fade out.

use gfx::{Color, Point, Rect, Size, rect};
use platform::CursorIcon;

use crate::anim::Spring;
use crate::ui::{Id, Sense, Ui};

/// Rubber band constant used by AppKit/UIKit.
const RUBBER_C: f32 = 0.55;
/// Momentum deceleration per millisecond (UIScrollView "normal" rate is 0.998).
const DECELERATION: f32 = 0.998;
/// Bounce-back / spring settle.
const BOUNCE: Spring = Spring::new(0.42, 1.0);
/// Programmatic and wheel scrolling animation.
const WHEEL: Spring = Spring::new(0.2, 1.0);
/// Scrollbar visibility after the last scroll (macOS ~ 1 s), then fades.
const SCROLLBAR_LINGER: f64 = 0.9;

/// Map an overshoot distance to the displayed rubber band offset.
pub fn rubber_band(x: f32, dim: f32) -> f32 {
    if dim <= 0.0 {
        return 0.0;
    }
    let s = x.signum();
    let a = x.abs();
    s * (1.0 - 1.0 / (a * RUBBER_C / dim + 1.0)) * dim
}

/// Inverse of [`rubber_band`].
pub fn rubber_band_inv(y: f32, dim: f32) -> f32 {
    if dim <= 0.0 {
        return 0.0;
    }
    let s = y.signum();
    let a = y.abs().min(dim * 0.999);
    s * (dim / (1.0 - a / dim) - dim) / RUBBER_C
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Phase {
    Idle,
    /// Fingers on the touchpad.
    Tracking,
    Momentum,
    /// Settling toward `target` with a spring (bounce back, wheel, programmatic).
    Spring { target: f32, spring: Spring },
}

/// One scroll axis.
#[derive(Clone, Debug)]
pub struct Axis {
    /// Displayed offset (may be outside `0..=max` while rubber banding).
    pub pos: f32,
    vel: f32,
    /// Unbounded tracking position while the fingers are down.
    raw: f32,
    phase: Phase,
    pub max: f32,
    dim: f32,
    samples: Vec<(f64, f32)>,
    wheel_last: f64,
    wheel_accel: f32,
}

impl Default for Axis {
    fn default() -> Self {
        Axis { pos: 0.0, vel: 0.0, raw: 0.0, phase: Phase::Idle, max: 0.0, dim: 0.0, samples: Vec::new(), wheel_last: 0.0, wheel_accel: 1.0 }
    }
}

impl Axis {
    fn clamp(&self, v: f32) -> f32 {
        v.clamp(0.0, self.max.max(0.0))
    }

    fn overshoot(&self) -> f32 {
        if self.pos < 0.0 {
            self.pos
        } else if self.pos > self.max {
            self.pos - self.max
        } else {
            0.0
        }
    }

    fn set_bounds(&mut self, max: f32, dim: f32) {
        self.max = max.max(0.0);
        self.dim = dim;
        if self.phase == Phase::Idle && self.pos != self.clamp(self.pos) {
            // Content shrank: settle smoothly into range.
            self.phase = Phase::Spring { target: self.clamp(self.pos), spring: BOUNCE };
        }
    }

    fn track(&mut self, delta: f32, now: f64) {
        if self.phase != Phase::Tracking {
            // Fingers down: catch the content where it is, convert displayed overshoot back.
            let over = self.overshoot();
            self.raw = if over < 0.0 {
                rubber_band_inv(over, self.dim)
            } else if over > 0.0 {
                self.max + rubber_band_inv(over, self.dim)
            } else {
                self.pos
            };
            self.phase = Phase::Tracking;
            self.samples.clear();
            self.vel = 0.0;
        }
        self.raw += delta;
        self.pos = if self.raw < 0.0 {
            rubber_band(self.raw, self.dim)
        } else if self.raw > self.max {
            self.max + rubber_band(self.raw - self.max, self.dim)
        } else {
            self.raw
        };
        self.samples.push((now, delta));
        self.samples.retain(|(t, _)| now - *t <= 0.1);
    }

    fn release(&mut self, now: f64) {
        if self.phase != Phase::Tracking {
            return;
        }
        self.samples.retain(|(t, _)| now - *t <= 0.1);
        let v = if self.samples.len() >= 2 {
            let span = (now - self.samples[0].0).max(1.0 / 120.0) as f32;
            let sum: f32 = self.samples.iter().skip(1).map(|(_, d)| d).sum();
            sum / span
        } else {
            0.0
        };
        self.samples.clear();
        if self.overshoot() != 0.0 {
            self.vel = 0.0;
            self.phase = Phase::Spring { target: self.clamp(self.pos), spring: BOUNCE };
        } else if v.abs() > 60.0 {
            self.vel = v.clamp(-12000.0, 12000.0);
            self.phase = Phase::Momentum;
        } else {
            self.phase = Phase::Idle;
        }
    }

    fn wheel(&mut self, delta: f32, now: f64) {
        // Accelerate fast consecutive wheel steps like macOS does.
        let gap = now - self.wheel_last;
        self.wheel_accel = if gap < 0.06 { (self.wheel_accel * 1.35).min(6.0) } else if gap < 0.2 { self.wheel_accel.max(1.0) } else { 1.0 };
        self.wheel_last = now;
        let base = match self.phase {
            Phase::Spring { target, .. } => target,
            _ => self.pos,
        };
        let target = self.clamp(base + delta * self.wheel_accel);
        if target != base || self.pos != target {
            self.phase = Phase::Spring { target, spring: WHEEL };
        }
    }

    fn scroll_to(&mut self, target: f32, animated: bool) {
        let target = self.clamp(target);
        if animated {
            self.phase = Phase::Spring { target, spring: Spring::new(0.45, 1.0) };
        } else {
            self.pos = target;
            self.vel = 0.0;
            self.phase = Phase::Idle;
        }
    }

    /// Advance physics; returns true while moving.
    fn step(&mut self, dt: f32) -> bool {
        match self.phase {
            Phase::Idle | Phase::Tracking => false,
            Phase::Momentum => {
                let ms = dt * 1000.0;
                let decay = DECELERATION.powf(ms);
                // Exact integral of v * decay^t over the frame.
                let k = DECELERATION.ln() * 1000.0;
                let dist = if k.abs() > 1e-6 { self.vel * (decay - 1.0) / k } else { self.vel * dt };
                self.pos += dist;
                self.vel *= decay;
                if self.pos < 0.0 || self.pos > self.max {
                    // Hit the edge: bounce with the remaining velocity.
                    let target = self.clamp(self.pos);
                    self.phase = Phase::Spring { target, spring: BOUNCE };
                    true
                } else if self.vel.abs() < 8.0 {
                    self.vel = 0.0;
                    self.phase = Phase::Idle;
                    false
                } else {
                    true
                }
            }
            Phase::Spring { target, spring } => {
                let (x, v) = spring.step(self.pos - target, self.vel, dt);
                self.pos = target + x;
                self.vel = v;
                if x.abs() < 0.05 && v.abs() < 5.0 {
                    self.pos = target;
                    self.vel = 0.0;
                    self.phase = Phase::Idle;
                    false
                } else {
                    true
                }
            }
        }
    }

    pub fn is_moving(&self) -> bool {
        self.phase != Phase::Idle
    }
}

/// Scroll state of one scrollable area.
#[derive(Clone, Debug, Default)]
pub struct Scroller {
    pub x: Axis,
    pub y: Axis,
    pub content: Size,
    pub viewport: Rect,
    last_scroll: f64,
    knob_drag: Option<(bool, f32, f32)>,
    pub horizontal: bool,
    pub vertical: bool,
}

impl Scroller {
    pub fn new() -> Scroller {
        Scroller { vertical: true, ..Default::default() }
    }
    pub fn horizontal() -> Scroller {
        Scroller { horizontal: true, ..Default::default() }
    }

    /// Displayed scroll offset (content origin = viewport origin - offset).
    pub fn offset(&self) -> Point {
        Point::new(if self.horizontal { self.x.pos } else { 0.0 }, if self.vertical { self.y.pos } else { 0.0 })
    }

    /// Handle input and advance physics. Call once per frame before drawing the content.
    pub fn update(&mut self, ui: &mut Ui, id: Id, viewport: Rect, content: Size) {
        self.viewport = viewport;
        self.content = content;
        self.x.set_bounds(content.w - viewport.w, viewport.w);
        self.y.set_bounds(content.h - viewport.h, viewport.h);
        let now = ui.time();
        if ui.scroll_region(id, viewport) {
            let s = ui.input.scroll;
            let (mut dx, mut dy) = (s.dx, s.dy);
            // Shift + wheel scrolls horizontally (macOS behaviour for mice).
            if !s.precise && ui.input.mods.shift && dx == 0.0 {
                dx = dy;
                dy = 0.0;
            }
            // Lock to the dominant axis for single-axis scrollers.
            if !self.horizontal {
                dx = 0.0;
            }
            if !self.vertical {
                if dx == 0.0 {
                    dx = dy;
                }
                dy = 0.0;
            }
            if s.precise {
                if dx != 0.0 && self.content.w > viewport.w {
                    self.x.track(dx, now);
                }
                if dy != 0.0 {
                    self.y.track(dy, now);
                }
                if s.stop {
                    self.x.release(now);
                    self.y.release(now);
                }
            } else {
                if dx != 0.0 {
                    self.x.wheel(dx, now);
                }
                if dy != 0.0 {
                    self.y.wheel(dy, now);
                }
            }
            if dx != 0.0 || dy != 0.0 {
                self.last_scroll = now;
            }
        } else if ui.input.scroll.stop {
            self.x.release(now);
            self.y.release(now);
        }
        let dt = ui.dt();
        let mx = self.x.step(dt);
        let my = self.y.step(dt);
        if mx || my || self.x.phase == Phase::Tracking || self.y.phase == Phase::Tracking {
            self.last_scroll = now;
            ui.animate_continuously();
        }
        // Keep the tracking state sane if no stop event ever arrives (e.g. a wheel-like device
        // reporting as continuous): release after a pause.
        if (self.y.phase == Phase::Tracking || self.x.phase == Phase::Tracking) && now - self.last_scroll > 0.15 && !ui.input.scroll.any {
            self.x.release(now);
            self.y.release(now);
        }
    }

    pub fn is_moving(&self) -> bool {
        self.x.is_moving() || self.y.is_moving()
    }

    pub fn scroll_to_y(&mut self, y: f32, animated: bool) {
        self.y.scroll_to(y, animated);
    }
    pub fn scroll_to_x(&mut self, x: f32, animated: bool) {
        self.x.scroll_to(x, animated);
    }

    /// Scroll the minimum amount so `r` (content coordinates) is visible, keeping `margin`.
    pub fn ensure_visible(&mut self, r: Rect, top_inset: f32, bottom_inset: f32, animated: bool) {
        let vh = self.viewport.h;
        let y = self.y.pos;
        if r.y - top_inset < y {
            self.y.scroll_to(r.y - top_inset, animated);
        } else if r.bottom() + bottom_inset > y + vh {
            self.y.scroll_to(r.bottom() + bottom_inset - vh, animated);
        }
        let vw = self.viewport.w;
        if self.horizontal {
            let x = self.x.pos;
            if r.x < x {
                self.x.scroll_to(r.x, animated);
            } else if r.right() > x + vw {
                self.x.scroll_to(r.right() - vw, animated);
            }
        }
    }

    /// Draw overlay scrollbars (and handle knob dragging / track clicks). `insets` shrink the
    /// track area (top, bottom) so the bar avoids toolbars that float over the content.
    pub fn scrollbars(&mut self, ui: &mut Ui, id: Id, insets: (f32, f32)) {
        let now = ui.time();
        let vp = self.viewport;
        let recently = now - self.last_scroll < SCROLLBAR_LINGER;
        if self.vertical && self.content.h > vp.h + 0.5 {
            let track = rect(vp.right() - 16.0, vp.y + insets.0, 16.0, vp.h - insets.0 - insets.1);
            let tid = id.with("vbar");
            let r = ui.interact(tid, track, Sense::DRAG);
            let hover = r.hovered || r.held;
            let visible = recently || hover || self.knob_drag.is_some();
            if visible {
                ui.redraw_in(SCROLLBAR_LINGER - (now - self.last_scroll) + 0.01);
            }
            let alpha = ui.anim_bool(tid.with("a"), visible, if visible { Spring::QUICK } else { Spring::new(0.35, 1.0) });
            let wide = ui.anim_bool(tid.with("w"), hover, Spring::QUICK);
            let thick = 7.0 + 4.0 * wide;
            let total = self.content.h.max(1.0);
            let th = track.h - 4.0;
            let over = self.y.overshoot().abs();
            let mut len = (vp.h / total * th).max(32.0).min(th);
            len = (len - over * 0.6).max(10.0);
            let max = self.y.max.max(1.0);
            let frac = (self.y.pos / max).clamp(0.0, 1.0);
            let ky = track.y + 2.0 + (th - len) * frac;
            if r.pressed {
                let knob = rect(track.x, ky, track.w, len);
                if knob.contains(ui.pointer()) {
                    self.knob_drag = Some((true, ui.pointer().y, self.y.pos));
                } else {
                    // Click in the track jumps by a page toward the click (macOS default).
                    let page = vp.h - 24.0;
                    let dir = if ui.pointer().y < ky { -1.0 } else { 1.0 };
                    self.y.scroll_to(self.y.pos + dir * page, true);
                    self.last_scroll = now;
                }
            }
            if r.held {
                if let Some((true, start_y, start_pos)) = self.knob_drag {
                    let d = ui.pointer().y - start_y;
                    let per_px = max / (th - len).max(1.0);
                    self.y.scroll_to(start_pos + d * per_px, false);
                    self.last_scroll = now;
                }
            } else if matches!(self.knob_drag, Some((true, ..))) {
                self.knob_drag = None;
            }
            if alpha > 0.005 {
                let dark = ui.is_dark();
                if wide > 0.01 {
                    let tc = if dark { Color::rgba(1.0, 1.0, 1.0, 0.06) } else { Color::rgba(0.0, 0.0, 0.0, 0.04) };
                    ui.fill(rect(track.right() - thick - 4.0, track.y, thick + 4.0, track.h), 0.0, tc.mul_alpha(alpha * wide));
                }
                let kc = if dark { Color::rgba(1.0, 1.0, 1.0, 0.45) } else { Color::rgba(0.0, 0.0, 0.0, 0.42) };
                let kr = rect(track.right() - thick - 2.0, ky, thick, len);
                ui.fill(kr, thick * 0.5, kc.mul_alpha(alpha));
            }
            if hover {
                ui.set_cursor(CursorIcon::Default);
            }
        }
        if self.horizontal && self.content.w > vp.w + 0.5 {
            let track = rect(vp.x, vp.bottom() - 16.0 - insets.1, vp.w, 16.0);
            let tid = id.with("hbar");
            let r = ui.interact(tid, track, Sense::DRAG);
            let hover = r.hovered || r.held;
            let visible = recently || hover || self.knob_drag.is_some();
            if visible {
                ui.redraw_in(SCROLLBAR_LINGER - (now - self.last_scroll) + 0.01);
            }
            let alpha = ui.anim_bool(tid.with("a"), visible, if visible { Spring::QUICK } else { Spring::new(0.35, 1.0) });
            let wide = ui.anim_bool(tid.with("w"), hover, Spring::QUICK);
            let thick = 7.0 + 4.0 * wide;
            let tw = track.w - 4.0;
            let over = self.x.overshoot().abs();
            let len = ((vp.w / self.content.w.max(1.0) * tw).max(32.0).min(tw) - over * 0.6).max(10.0);
            let max = self.x.max.max(1.0);
            let frac = (self.x.pos / max).clamp(0.0, 1.0);
            let kx = track.x + 2.0 + (tw - len) * frac;
            if r.pressed {
                let knob = rect(kx, track.y, len, track.h);
                if knob.contains(ui.pointer()) {
                    self.knob_drag = Some((false, ui.pointer().x, self.x.pos));
                } else {
                    let page = vp.w - 24.0;
                    let dir = if ui.pointer().x < kx { -1.0 } else { 1.0 };
                    self.x.scroll_to(self.x.pos + dir * page, true);
                    self.last_scroll = now;
                }
            }
            if r.held {
                if let Some((false, start_x, start_pos)) = self.knob_drag {
                    let d = ui.pointer().x - start_x;
                    let per_px = max / (tw - len).max(1.0);
                    self.x.scroll_to(start_pos + d * per_px, false);
                    self.last_scroll = now;
                }
            } else if matches!(self.knob_drag, Some((false, ..))) {
                self.knob_drag = None;
            }
            if alpha > 0.005 {
                let dark = ui.is_dark();
                let kc = if dark { Color::rgba(1.0, 1.0, 1.0, 0.45) } else { Color::rgba(0.0, 0.0, 0.0, 0.42) };
                ui.fill(rect(kx, track.bottom() - thick - 2.0, len, thick), thick * 0.5, kc.mul_alpha(alpha));
            }
        }
    }

    /// Mark activity so scrollbars flash (e.g. when a view appears, macOS flashes them).
    pub fn flash(&mut self, now: f64) {
        self.last_scroll = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rubber_band_inverse() {
        for x in [-300.0f32, -10.0, 0.0, 5.0, 120.0, 900.0] {
            let y = rubber_band(x, 600.0);
            assert!(y.abs() < 600.0);
            let back = rubber_band_inv(y, 600.0);
            assert!((back - x).abs() < 0.05 * x.abs().max(1.0), "{x} -> {y} -> {back}");
        }
    }

    #[test]
    fn momentum_stops_and_stays_in_bounds() {
        let mut a = Axis::default();
        a.set_bounds(5000.0, 600.0);
        let mut t = 0.0;
        for _ in 0..10 {
            t += 1.0 / 120.0;
            a.track(20.0, t);
        }
        a.release(t + 0.001);
        assert_eq!(a.phase, Phase::Momentum);
        let mut n = 0;
        while a.step(1.0 / 144.0) {
            n += 1;
            assert!(n < 144 * 10);
        }
        assert!(a.pos >= 0.0 && a.pos <= 5000.0);
    }

    #[test]
    fn bounce_returns_to_edge() {
        let mut a = Axis::default();
        a.set_bounds(1000.0, 600.0);
        let mut t = 0.0;
        for _ in 0..30 {
            t += 1.0 / 120.0;
            a.track(-15.0, t);
        }
        assert!(a.pos < 0.0 && a.pos > -600.0);
        a.release(t);
        let mut n = 0;
        while a.step(1.0 / 60.0) {
            n += 1;
            assert!(n < 600);
        }
        assert_eq!(a.pos, 0.0);
    }
}
