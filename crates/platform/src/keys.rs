//! Keyboard keys and modifiers.

use smithay_client_toolkit::seat::keyboard::Keysym;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Char(char),
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Insert,
    F(u8),
    Menu,
    Shift,
    Control,
    Alt,
    Super,
    CapsLock,
    Unknown(u32),
}

/// Modifier state. `cmd` is the platform "command" modifier: on Linux this is Control by default
/// (Super is reserved for the compositor), configurable by the application.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub logo: bool,
    pub caps: bool,
}

impl Modifiers {
    pub fn none(&self) -> bool {
        !self.shift && !self.ctrl && !self.alt && !self.logo
    }
}

impl Key {
    pub(crate) fn from_keysym(sym: Keysym) -> Key {
        match sym {
            Keysym::Return | Keysym::KP_Enter => Key::Enter,
            Keysym::Escape => Key::Escape,
            Keysym::Tab | Keysym::ISO_Left_Tab => Key::Tab,
            Keysym::BackSpace => Key::Backspace,
            Keysym::Delete | Keysym::KP_Delete => Key::Delete,
            Keysym::space => Key::Space,
            Keysym::Left | Keysym::KP_Left => Key::Left,
            Keysym::Right | Keysym::KP_Right => Key::Right,
            Keysym::Up | Keysym::KP_Up => Key::Up,
            Keysym::Down | Keysym::KP_Down => Key::Down,
            Keysym::Home | Keysym::KP_Home => Key::Home,
            Keysym::End | Keysym::KP_End => Key::End,
            Keysym::Page_Up | Keysym::KP_Page_Up => Key::PageUp,
            Keysym::Page_Down | Keysym::KP_Page_Down => Key::PageDown,
            Keysym::Insert => Key::Insert,
            Keysym::Menu => Key::Menu,
            Keysym::Shift_L | Keysym::Shift_R => Key::Shift,
            Keysym::Control_L | Keysym::Control_R => Key::Control,
            Keysym::Alt_L | Keysym::Alt_R | Keysym::ISO_Level3_Shift => Key::Alt,
            Keysym::Super_L | Keysym::Super_R | Keysym::Meta_L | Keysym::Meta_R => Key::Super,
            Keysym::Caps_Lock => Key::CapsLock,
            s => {
                let raw = s.raw();
                if (Keysym::F1.raw()..=Keysym::F24.raw()).contains(&raw) {
                    return Key::F((raw - Keysym::F1.raw() + 1) as u8);
                }
                match s.key_char() {
                    // Normalize letters to lowercase so shortcuts match regardless of shift.
                    Some(c) if !c.is_control() => Key::Char(c.to_ascii_lowercase()),
                    _ => Key::Unknown(raw),
                }
            }
        }
    }
}
