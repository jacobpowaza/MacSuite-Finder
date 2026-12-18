//! Per-window input state accumulated from platform events between two frames.

use gfx::Point;
use platform::{Event, Key, Modifiers, MouseButton, ScrollSource, WindowId};

/// Time window and distance for multi-clicks (macOS default double-click interval is ~500 ms).
pub const MULTI_CLICK_MS: u32 = 500;
pub const MULTI_CLICK_DIST: f32 = 5.0;
/// Pointer travel before a press turns into a drag (AppKit uses ~3-4 pt).
pub const DRAG_THRESHOLD: f32 = 4.0;

#[derive(Clone, Debug)]
pub struct KeyPress {
    pub key: Key,
    pub text: Option<String>,
    pub mods: Modifiers,
    pub repeat: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct ScrollInput {
    pub dx: f32,
    pub dy: f32,
    /// Set if any of the deltas this frame came from a touchpad / continuous device.
    pub precise: bool,
    /// The finger left the touchpad (start momentum).
    pub stop: bool,
    /// Position of the pointer when scrolling.
    pub pos: Point,
    pub any: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Input {
    pub pointer: Point,
    pub pointer_inside: bool,
    pub left_down: bool,
    pub right_down: bool,
    pub middle_down: bool,
    /// Buttons pressed / released during this frame.
    pub pressed: Vec<(MouseButton, Point)>,
    pub released: Vec<(MouseButton, Point)>,
    /// Click count of the most recent left/right press (1 = single, 2 = double...).
    pub click_count: u32,
    pub press_pos: Point,
    pub press_time: u32,
    last_click_time: u32,
    last_click_pos: Point,
    last_click_button: Option<MouseButton>,
    pub moved: bool,
    pub scroll: ScrollInput,
    pub keys: Vec<KeyPress>,
    pub mods: Modifiers,
    pub focused: bool,
    /// Something happened since the last frame (used to decide if a frame is needed).
    pub dirty: bool,
}

impl Input {
    pub fn new() -> Input {
        Input::default()
    }

    /// Returns true if the event concerned this window and was consumed.
    pub fn handle(&mut self, win: WindowId, ev: &Event) -> bool {
        match *ev {
            Event::PointerEnter { win: w, x, y } if w == win => {
                self.pointer = Point::new(x, y);
                self.pointer_inside = true;
                self.moved = true;
            }
            Event::PointerLeave { win: w } if w == win => {
                self.pointer_inside = false;
                self.moved = true;
            }
            Event::PointerMotion { win: w, x, y, .. } if w == win => {
                self.pointer = Point::new(x, y);
                self.pointer_inside = true;
                self.moved = true;
            }
            Event::PointerButton { win: w, x, y, button, pressed, time } if w == win => {
                let p = Point::new(x, y);
                self.pointer = p;
                match button {
                    MouseButton::Left => self.left_down = pressed,
                    MouseButton::Right => self.right_down = pressed,
                    MouseButton::Middle => self.middle_down = pressed,
                    _ => {}
                }
                if pressed {
                    let same = self.last_click_button == Some(button)
                        && time.wrapping_sub(self.last_click_time) <= MULTI_CLICK_MS
                        && p.distance(self.last_click_pos) <= MULTI_CLICK_DIST;
                    self.click_count = if same { self.click_count + 1 } else { 1 };
                    self.last_click_time = time;
                    self.last_click_pos = p;
                    self.last_click_button = Some(button);
                    self.press_pos = p;
                    self.press_time = time;
                    self.pressed.push((button, p));
                } else {
                    self.released.push((button, p));
                }
            }
            Event::Scroll { win: w, x, y, dx, dy, source, stop, .. } if w == win => {
                self.scroll.dx += dx;
                self.scroll.dy += dy;
                self.scroll.precise |= source != ScrollSource::Wheel;
                self.scroll.stop |= stop;
                self.scroll.pos = Point::new(x, y);
                self.scroll.any = true;
                self.pointer = Point::new(x, y);
            }
            Event::Key { win: w, ref key, ref text, pressed, repeat, mods } if w == Some(win) => {
                self.mods = mods;
                if pressed {
                    self.keys.push(KeyPress { key: key.clone(), text: text.clone(), mods, repeat });
                }
            }
            Event::ModifiersChanged(m) => {
                self.mods = m;
            }
            Event::KeyboardFocus { win: w, focused } if w == win => {
                self.focused = focused;
                if !focused {
                    self.left_down = false;
                    self.right_down = false;
                    self.middle_down = false;
                }
            }
            _ => return false,
        }
        self.dirty = true;
        true
    }

    pub fn left_pressed(&self) -> bool {
        self.pressed.iter().any(|(b, _)| *b == MouseButton::Left)
    }
    pub fn left_released(&self) -> bool {
        self.released.iter().any(|(b, _)| *b == MouseButton::Left)
    }
    pub fn right_pressed(&self) -> bool {
        self.pressed.iter().any(|(b, _)| *b == MouseButton::Right)
    }
    pub fn button_pressed(&self, b: MouseButton) -> bool {
        self.pressed.iter().any(|(x, _)| *x == b)
    }

    /// Drop per-frame state after a frame consumed it.
    pub fn end_frame(&mut self) {
        self.pressed.clear();
        self.released.clear();
        self.keys.clear();
        self.scroll = ScrollInput::default();
        self.moved = false;
        self.dirty = false;
    }
}
