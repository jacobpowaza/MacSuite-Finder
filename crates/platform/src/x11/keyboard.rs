//! Keyboard: the server's XKB keymap through xkbcommon-x11, modifier state from XKB state
//! events, and compose sequences from the locale's compose table.

use crate::keys::{Key, Modifiers};
use std::ffi::OsString;
use x11rb::xcb_ffi::XCBConnection;
use xkbcommon::xkb;
use xkbcommon::xkb::compose;

pub(super) struct Keyboard {
    ctx: xkb::Context,
    keymap: xkb::Keymap,
    state: xkb::State,
    pub(super) device_id: i32,
    compose: Option<compose::State>,
}

/// The result of a key press or release.
pub(super) struct KeyResult {
    pub key: Key,
    pub text: Option<String>,
}

fn locale() -> OsString {
    for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
        if let Some(v) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return v;
        }
    }
    OsString::from("C")
}

impl Keyboard {
    /// Set up the XKB extension and load the core keyboard's keymap. `None` when the server has
    /// no usable XKB (then key events are not translated).
    pub(super) fn new(conn: &XCBConnection) -> Option<Keyboard> {
        let (mut major, mut minor, mut base_event, mut base_error) = (0u16, 0u16, 0u8, 0u8);
        let ok = xkb::x11::setup_xkb_extension(
            conn,
            xkb::x11::MIN_MAJOR_XKB_VERSION,
            xkb::x11::MIN_MINOR_XKB_VERSION,
            xkb::x11::SetupXkbExtensionFlags::NoFlags,
            &mut major,
            &mut minor,
            &mut base_event,
            &mut base_error,
        );
        if !ok {
            log::warn!("x11: the XKB extension is not available; keyboard input is limited");
            return None;
        }
        let device_id = xkb::x11::get_core_keyboard_device_id(conn);
        if device_id < 0 {
            log::warn!("x11: no core keyboard device");
            return None;
        }
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let (keymap, state) = Self::load(&ctx, conn, device_id)?;
        let compose = compose::Table::new_from_locale(&ctx, &locale(), compose::COMPILE_NO_FLAGS)
            .ok()
            .map(|t| compose::State::new(&t, compose::STATE_NO_FLAGS));
        Some(Keyboard { ctx, keymap, state, device_id, compose })
    }

    fn load(ctx: &xkb::Context, conn: &XCBConnection, device_id: i32) -> Option<(xkb::Keymap, xkb::State)> {
        let keymap = xkb::x11::keymap_new_from_device(ctx, conn, device_id, xkb::KEYMAP_COMPILE_NO_FLAGS);
        if keymap.get_raw_ptr().is_null() {
            log::warn!("x11: cannot read the keymap of keyboard {device_id}");
            return None;
        }
        let state = xkb::x11::state_new_from_device(&keymap, conn, device_id);
        if state.get_raw_ptr().is_null() {
            return None;
        }
        Some((keymap, state))
    }

    /// The keymap changed (layout switch, new keyboard): reload it from the server.
    pub(super) fn reload(&mut self, conn: &XCBConnection) {
        let id = xkb::x11::get_core_keyboard_device_id(conn);
        if id >= 0 {
            self.device_id = id;
        }
        if let Some((keymap, state)) = Self::load(&self.ctx, conn, self.device_id) {
            self.keymap = keymap;
            self.state = state;
        }
    }

    pub(super) fn update_mask(&mut self, depressed: u32, latched: u32, locked: u32, dg: i32, lg: i32, kg: i32) {
        self.state.update_mask(depressed, latched, locked, dg as u32, lg as u32, kg as u32);
    }

    pub(super) fn modifiers(&self) -> Modifiers {
        let on = |name: &str| self.state.mod_name_is_active(name, xkb::STATE_MODS_EFFECTIVE);
        Modifiers {
            shift: on(xkb::MOD_NAME_SHIFT),
            ctrl: on(xkb::MOD_NAME_CTRL),
            alt: on(xkb::MOD_NAME_ALT),
            logo: on(xkb::MOD_NAME_LOGO),
            caps: on(xkb::MOD_NAME_CAPS),
        }
    }

    /// Translate a key press (with compose handling) or release.
    pub(super) fn key(&mut self, keycode: u8, pressed: bool) -> KeyResult {
        let kc = xkb::Keycode::new(u32::from(keycode));
        let mut sym = self.state.key_get_one_sym(kc);
        let mut text = None;
        let mut composed = false;
        if pressed {
            if let Some(c) = &mut self.compose
                && c.feed(sym) == compose::FeedResult::Accepted {
                    match c.status() {
                        compose::Status::Composing => {
                            // Dead key or first key of a sequence: no text yet.
                            return KeyResult { key: Key::from_keysym(sym), text: None };
                        }
                        compose::Status::Composed => {
                            text = c.utf8();
                            if let Some(s) = c.keysym() {
                                sym = s;
                            }
                            c.reset();
                            composed = true;
                        }
                        compose::Status::Cancelled => {
                            c.reset();
                            return KeyResult { key: Key::from_keysym(sym), text: None };
                        }
                        compose::Status::Nothing => {}
                    }
                }
            if !composed {
                let t = self.state.key_get_utf8(kc);
                if !t.is_empty() {
                    text = Some(t);
                }
            }
        }
        let text = text.filter(|t| !t.chars().all(|c| c.is_control()));
        KeyResult { key: Key::from_keysym(sym), text }
    }

    /// Whether the keymap marks the key as auto-repeating.
    pub(super) fn repeats(&self, keycode: u8) -> bool {
        self.keymap.key_repeats(xkb::Keycode::new(u32::from(keycode)))
    }
}
