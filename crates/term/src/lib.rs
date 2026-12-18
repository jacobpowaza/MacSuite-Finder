//! Terminal engine behind the Finder terminal drawer (design spec §2).
//!
//! A [`Session`] runs the user's shell in a PTY with one I/O thread and a full VT emulator
//! (`alacritty_terminal`) with scrollback. The UI draws [`Snapshot`]s, feeds keys through the
//! [`keys`] encoder, and keeps the shell's folder in step with the browser through
//! [`Session::cd`] and [`TermEvent::CwdChanged`]. Nothing runs until [`Session::spawn`].

pub mod keys;
mod osc7;
pub mod palette;
mod pty;
mod session;
pub mod snapshot;

pub use keys::{Key, KeyMode, Mods, cd_command, encode_key, encode_paste, shell_quote};
pub use palette::{Palette, Rgb};
pub use session::{
    CdStatus, DEFAULT_SCROLLBACK, GridSize, SelectionKind, Session, SessionOptions, TermError, TermEvent,
};
pub use snapshot::{Cell, CellFlags, Cursor, CursorShape, Row, Snapshot};
