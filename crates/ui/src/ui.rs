//! The immediate-mode frame context.
//!
//! Every frame a view walks its layout and calls [`Ui::interact`] for interactive regions. Hit
//! regions registered during a frame are hit-tested at the start of the next frame (the frame the
//! user is looking at), which gives correct z-order without a retained widget tree. Keyed
//! animations ([`Ui::anim`]) persist between frames and keep the window redrawing until settled.

use std::hash::{Hash, Hasher};

use ahash::{AHashMap, AHasher};
use gfx::{Affine, Color, FontSpec, Painter, Point, Rect, Size, TextLayout, TextOpts};
use platform::{CursorIcon, DndActions, MouseButton, ResizeEdge};
use std::sync::Arc;

use crate::anim::{Anim, Motion};
use crate::input::{DRAG_THRESHOLD, Input};
use crate::theme::Theme;

/// Stable identifier of an interactive element.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Id(pub u64);

impl Id {
    pub const NONE: Id = Id(0);
    pub fn new(h: impl Hash) -> Id {
        let mut s = AHasher::default();
        h.hash(&mut s);
        Id(s.finish() | 1)
    }
    pub fn with(self, h: impl Hash) -> Id {
        let mut s = AHasher::default();
        self.0.hash(&mut s);
        h.hash(&mut s);
        Id(s.finish() | 1)
    }
}

/// What an interactive region responds to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sense {
    pub click: bool,
    pub drag: bool,
    pub hover: bool,
    pub scroll: bool,
    /// Blocks hover/click from reaching regions underneath without being interactive itself.
    pub block: bool,
}

impl Sense {
    pub const CLICK: Sense = Sense { click: true, drag: false, hover: true, scroll: false, block: true };
    pub const DRAG: Sense = Sense { click: true, drag: true, hover: true, scroll: false, block: true };
    pub const HOVER: Sense = Sense { click: false, drag: false, hover: true, scroll: false, block: false };
    pub const SCROLL: Sense = Sense { click: false, drag: false, hover: false, scroll: true, block: false };
    pub const BLOCK: Sense = Sense { click: false, drag: false, hover: false, scroll: false, block: true };
}

#[derive(Clone, Copy, Debug)]
struct Hit {
    id: Id,
    rect: Rect,
    clip: Rect,
    radius: f32,
    sense: Sense,
}

impl Hit {
    fn contains(&self, p: Point) -> bool {
        if !self.clip.contains(p) || !self.rect.contains(p) {
            return false;
        }
        if self.radius <= 0.0 {
            return true;
        }
        // Rounded-rect test so round buttons are not clickable in their corners.
        let r = self.radius.min(self.rect.w * 0.5).min(self.rect.h * 0.5);
        let cx = p.x.clamp(self.rect.x + r, self.rect.right() - r);
        let cy = p.y.clamp(self.rect.y + r, self.rect.bottom() - r);
        let dx = p.x - cx;
        let dy = p.y - cy;
        dx * dx + dy * dy <= r * r
    }
}

/// Result of an interaction with a region during this frame.
#[derive(Clone, Copy, Debug, Default)]
pub struct Response {
    pub id: Id,
    pub rect: Rect,
    /// The pointer is over the region (and not captured by another element).
    pub hovered: bool,
    /// The primary button went down on the region this frame.
    pub pressed: bool,
    /// The region is held down (it captured the pointer); `pressed_inside` if still inside.
    pub held: bool,
    pub pressed_inside: bool,
    /// Primary click completed (released inside without dragging).
    pub clicked: bool,
    /// Click count of the press that started this interaction (2 = double click).
    pub click_count: u32,
    /// Secondary (right) button went down on the region: show a context menu.
    pub secondary: bool,
    pub middle: bool,
    pub drag_started: bool,
    pub dragging: bool,
    pub drag_released: bool,
    /// Pointer travel since the drag started (logical px, window space).
    pub drag_delta: Point,
    pub press_pos: Point,
}

/// Something the UI needs the platform to do after the frame.
#[derive(Debug)]
pub enum Request {
    BeginMove,
    BeginResize(ResizeEdge),
    Minimize,
    ToggleMaximize,
    SetFullscreen(bool),
    Close,
    SetClipboard(Vec<(String, Vec<u8>)>),
    /// Paste: ask for clipboard text, delivered to the focused text field.
    PasteText,
    StartDrag { data: Vec<(String, Vec<u8>)>, actions: DndActions },
    SetTitle(String),
    /// Ask the compositor to blur what is behind these window regions (logical px).
    SetBlurRegion(Vec<(f32, f32, f32, f32)>),
}

/// Approximate a rounded rectangle with horizontal 1 px strips (for wl_region based APIs such
/// as compositor blur and input regions, which only accept rectangles).
pub fn rounded_region(r: Rect, radius: f32) -> Vec<(f32, f32, f32, f32)> {
    let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0).round();
    let mut v = Vec::with_capacity(rad as usize * 2 + 1);
    let n = rad as i32;
    for i in 0..n {
        // Row i from the top: inset so the strip stays inside the circle.
        let y = i as f32 + 0.5;
        let dy = rad - y;
        let inset = (rad - (rad * rad - dy * dy).max(0.0).sqrt()).ceil();
        v.push((r.x + inset, r.y + i as f32, r.w - inset * 2.0, 1.0));
        v.push((r.x + inset, r.bottom() - i as f32 - 1.0, r.w - inset * 2.0, 1.0));
    }
    v.push((r.x, r.y + rad, r.w, r.h - rad * 2.0));
    v
}

#[derive(Clone, Copy, Debug)]
struct AnimEntry {
    anim: Anim,
    seen: u64,
}

/// Persistent per-window UI state.
pub struct UiState {
    hits: Vec<Hit>,
    prev_hits: Vec<Hit>,
    pub hovered: Option<Id>,
    pub active: Option<Id>,
    active_button: Option<MouseButton>,
    active_dragging: bool,
    pub focus: Option<Id>,
    pub scroll_target: Option<Id>,
    anims: AHashMap<Id, AnimEntry>,
    frame: u64,
    pub cursor: CursorIcon,
    pub requests: Vec<Request>,
    animating: bool,
    /// Ask for another frame even without input (e.g. caret blink, spinner).
    redraw_after: Option<f64>,
    pub time: f64,
    pub dt: f32,
    /// Pending text that was pasted into the focused field.
    pub pasted: Option<String>,
    /// Mixed into every id this frame (see [`Ui::set_id_salt`]); 0 = none.
    id_salt: u64,
}

impl Default for UiState {
    fn default() -> Self {
        Self::new()
    }
}

impl UiState {
    pub fn new() -> UiState {
        UiState {
            hits: Vec::with_capacity(256),
            prev_hits: Vec::with_capacity(256),
            hovered: None,
            active: None,
            active_button: None,
            active_dragging: false,
            focus: None,
            scroll_target: None,
            anims: AHashMap::default(),
            frame: 0,
            cursor: CursorIcon::Default,
            requests: Vec::new(),
            animating: false,
            redraw_after: None,
            time: 0.0,
            dt: 0.0,
            pasted: None,
            id_salt: 0,
        }
    }

    /// Prepare for a frame: hit-test last frame's regions against the current pointer.
    pub fn begin(&mut self, input: &Input, time: f64) {
        self.dt = if self.frame == 0 { 0.0 } else { ((time - self.time) as f32).clamp(0.0, 0.25) };
        self.time = time;
        self.frame += 1;
        std::mem::swap(&mut self.hits, &mut self.prev_hits);
        self.hits.clear();
        self.hovered = None;
        self.scroll_target = None;
        if input.pointer_inside {
            for h in self.prev_hits.iter().rev() {
                if (h.sense.hover || h.sense.click || h.sense.block) && h.contains(input.pointer) {
                    if h.sense.hover || h.sense.click {
                        self.hovered = Some(h.id);
                    }
                    break;
                }
            }
        }
        if input.scroll.any {
            for h in self.prev_hits.iter().rev() {
                if h.sense.scroll && h.contains(input.scroll.pos) {
                    self.scroll_target = Some(h.id);
                    break;
                }
            }
        }
        // Presses on nothing clear the active element.
        if !input.pressed.is_empty() && self.active.is_some() {
            let still = match self.active_button {
                Some(MouseButton::Left) => input.left_down,
                Some(MouseButton::Right) => input.right_down,
                Some(MouseButton::Middle) => input.middle_down,
                _ => false,
            };
            if !still {
                self.active = None;
            }
        }
        self.animating = false;
        self.cursor = CursorIcon::Default;
        self.id_salt = 0;
    }

    /// Finish a frame: garbage collect animations that were not used and resolve releases.
    pub fn end(&mut self, input: &Input) {
        let frame = self.frame;
        self.anims.retain(|_, e| e.seen + 2 >= frame);
        let released = match self.active_button {
            Some(MouseButton::Left) => !input.left_down,
            Some(MouseButton::Right) => !input.right_down,
            Some(MouseButton::Middle) => !input.middle_down,
            _ => true,
        };
        if self.active.is_some() && released {
            self.active = None;
            self.active_dragging = false;
        }
    }

    /// Whether another frame is needed right away (animations running).
    pub fn wants_frame(&self) -> bool {
        self.animating
    }

    /// Seconds until a deferred redraw is wanted, if any.
    pub fn redraw_in(&self) -> Option<f64> {
        self.redraw_after.map(|t| (t - self.time).max(0.0))
    }

    pub fn take_redraw_deadline(&mut self) -> Option<f64> {
        self.redraw_after.take()
    }
}

/// Per-frame UI context.
pub struct Ui<'a> {
    pub p: Painter<'a>,
    pub st: &'a mut UiState,
    pub input: &'a Input,
    pub theme: &'a Theme,
    /// Window size in logical px.
    pub size: Size,
}

impl<'a> std::ops::Deref for Ui<'a> {
    type Target = Painter<'a>;
    fn deref(&self) -> &Painter<'a> {
        &self.p
    }
}
impl<'a> std::ops::DerefMut for Ui<'a> {
    fn deref_mut(&mut self) -> &mut Painter<'a> {
        &mut self.p
    }
}

impl<'a> Ui<'a> {
    pub fn new(p: Painter<'a>, st: &'a mut UiState, input: &'a Input, theme: &'a Theme, size: Size) -> Ui<'a> {
        Ui { p, st, input, theme, size }
    }

    pub fn time(&self) -> f64 {
        self.st.time
    }

    /// Scope the ids of everything drawn next: every id given to `interact`, `scroll_region`,
    /// the keyed animations and focus is mixed with `salt` (0 = no salt), so the same widget
    /// code can be drawn twice in one window (e.g. two side-by-side file panes) without the
    /// two copies sharing hover, press, scroll or animation state. Returns the previous salt
    /// so callers can restore it. Reset at the start of every frame.
    pub fn set_id_salt(&mut self, salt: u64) -> u64 {
        std::mem::replace(&mut self.st.id_salt, salt)
    }

    /// The id as registered this frame (with the current salt applied).
    pub fn salted(&self, id: Id) -> Id {
        if self.st.id_salt == 0 || id == Id::NONE { id } else { id.with(self.st.id_salt) }
    }
    pub fn dt(&self) -> f32 {
        self.st.dt
    }

    /// Pointer position in the coordinate space of the current transform.
    pub fn pointer(&self) -> Point {
        let m = self.p.transform();
        match m.inverse() {
            Some(inv) => inv.apply(self.input.pointer),
            None => self.input.pointer,
        }
    }

    fn window_rect(&self, r: Rect) -> Rect {
        let m = self.p.transform();
        if m == Affine::IDENTITY { r } else { m.bounds(&r) }
    }

    /// Register a region without reading interactions (blocks regions below).
    pub fn block(&mut self, r: Rect) {
        let rect = self.window_rect(r);
        let clip = self.p.clip_rect();
        self.st.hits.push(Hit { id: Id::NONE, rect, clip, radius: 0.0, sense: Sense::BLOCK });
    }

    /// Register a scrollable region; returns true if it receives this frame's scroll input.
    pub fn scroll_region(&mut self, id: Id, r: Rect) -> bool {
        let id = self.salted(id);
        let rect = self.window_rect(r);
        let clip = self.p.clip_rect();
        self.st.hits.push(Hit { id, rect, clip, radius: 0.0, sense: Sense::SCROLL });
        self.st.scroll_target == Some(id)
    }

    pub fn interact(&mut self, id: Id, r: Rect, sense: Sense) -> Response {
        self.interact_rounded(id, r, 0.0, sense)
    }

    /// Interact with a rounded region (pointer outside the rounded corners does not hit).
    pub fn interact_rounded(&mut self, id: Id, r: Rect, radius: f32, sense: Sense) -> Response {
        let id = self.salted(id);
        let rect = self.window_rect(r);
        let clip = self.p.clip_rect();
        let hit = Hit { id, rect, clip, radius, sense };
        self.st.hits.push(hit);
        let input = self.input;
        let mut resp = Response { id, rect: r, ..Default::default() };

        let is_active = self.st.active == Some(id);
        let over = self.st.hovered == Some(id);
        resp.hovered = over && (self.st.active.is_none() || is_active);

        if over && self.st.active.is_none() || over && is_active {
            for (b, pos) in &input.pressed {
                match b {
                    MouseButton::Left if sense.click || sense.drag => {
                        self.st.active = Some(id);
                        self.st.active_button = Some(MouseButton::Left);
                        self.st.active_dragging = false;
                        resp.pressed = true;
                        resp.press_pos = *pos;
                    }
                    MouseButton::Right if sense.click => {
                        resp.secondary = true;
                        resp.press_pos = *pos;
                    }
                    MouseButton::Middle if sense.click => {
                        resp.middle = true;
                        resp.press_pos = *pos;
                    }
                    _ => {}
                }
            }
        }

        if self.st.active == Some(id) && self.st.active_button == Some(MouseButton::Left) {
            resp.held = input.left_down || input.left_released();
            resp.pressed_inside = hit.contains(input.pointer);
            resp.click_count = input.click_count;
            resp.press_pos = input.press_pos;
            let travel = input.pointer - input.press_pos;
            if sense.drag && !self.st.active_dragging && travel.length() >= DRAG_THRESHOLD && input.left_down {
                self.st.active_dragging = true;
                resp.drag_started = true;
            }
            if self.st.active_dragging {
                resp.dragging = input.left_down;
                resp.drag_delta = travel;
            }
            if input.left_released() {
                if self.st.active_dragging {
                    resp.drag_released = true;
                } else if resp.pressed_inside {
                    resp.clicked = true;
                }
            }
        } else if resp.pressed {
            resp.click_count = input.click_count;
        }
        resp
    }

    /// Request a mouse cursor for this frame (last call wins).
    /// Text pasted into the focused field since the last frame (see `Request::PasteText`).
    pub fn take_paste(&mut self) -> Option<String> {
        self.st.pasted.take()
    }

    pub fn set_cursor(&mut self, c: CursorIcon) {
        self.st.cursor = c;
    }

    pub fn request(&mut self, r: Request) {
        self.st.requests.push(r);
    }

    pub fn has_focus(&self, id: Id) -> bool {
        self.st.focus == Some(self.salted(id))
    }
    pub fn focus(&mut self, id: Id) {
        self.st.focus = Some(self.salted(id));
    }
    pub fn clear_focus(&mut self) {
        self.st.focus = None;
    }

    /// Keyed animated value. Creates the value at `target` the first time it is seen.
    pub fn anim(&mut self, id: Id, target: f32, motion: impl Into<Motion>) -> f32 {
        let id = self.salted(id);
        let frame = self.st.frame;
        let dt = self.st.dt;
        let e = self.st.anims.entry(id).or_insert(AnimEntry { anim: Anim::new(target), seen: frame });
        if e.seen != frame {
            e.anim.set_target(target, motion.into());
            e.anim.step(dt);
            e.seen = frame;
        } else {
            e.anim.set_target(target, motion.into());
        }
        if !e.anim.is_settled() || e.anim.value != e.anim.target {
            self.st.animating = true;
        }
        e.anim.value
    }

    /// Keyed animation from an explicit start value (used for appear transitions).
    pub fn anim_from(&mut self, id: Id, from: f32, target: f32, motion: impl Into<Motion>) -> f32 {
        let sid = self.salted(id);
        if !self.st.anims.contains_key(&sid) {
            let frame = self.st.frame;
            self.st.anims.insert(sid, AnimEntry { anim: Anim::new(from), seen: frame.wrapping_sub(1) });
        }
        self.anim(id, target, motion)
    }

    pub fn anim_bool(&mut self, id: Id, on: bool, motion: impl Into<Motion>) -> f32 {
        self.anim(id, if on { 1.0 } else { 0.0 }, motion)
    }

    /// Set an animation's value immediately (e.g. when a list is reloaded).
    pub fn anim_snap(&mut self, id: Id, v: f32) {
        let id = self.salted(id);
        let frame = self.st.frame;
        self.st.anims.insert(id, AnimEntry { anim: Anim::new(v), seen: frame });
    }

    /// Give an animation an initial velocity (e.g. scroll flings).
    pub fn anim_kick(&mut self, id: Id, velocity: f32) {
        let id = self.salted(id);
        if let Some(e) = self.st.anims.get_mut(&id) {
            e.anim.velocity = velocity;
            self.st.animating = true;
        }
    }

    /// Keep redrawing (e.g. while a progress spinner is visible).
    pub fn animate_continuously(&mut self) {
        self.st.animating = true;
    }

    /// Redraw after `secs` without any input (caret blink).
    pub fn redraw_in(&mut self, secs: f64) {
        let t = self.st.time + secs;
        self.st.redraw_after = Some(match self.st.redraw_after {
            Some(x) => x.min(t),
            None => t,
        });
    }

    pub fn text_layout(&mut self, s: &str, font: FontSpec, opts: TextOpts) -> Arc<TextLayout> {
        self.p.layout(s, font, opts)
    }

    pub fn is_dark(&self) -> bool {
        self.theme.is_dark()
    }

    pub fn accent(&self) -> Color {
        self.theme.accent
    }
}
