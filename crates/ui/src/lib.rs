//! Immediate-mode UI toolkit for the MacSuite Finder: spring animations, input handling,
//! hit-testing, scrolling, text editing, theming and Liquid Glass widgets on top of `gfx`.

pub mod anim;
pub mod theme;

pub use anim::{Anim, Bezier, Motion, Spring};
pub use theme::{Accent, Appearance, Theme};
pub mod input;
pub mod menu;
pub mod scroll;
pub mod symbols;
pub mod textedit;
pub mod ui;

pub use input::{Input, KeyPress};
pub use scroll::Scroller;
pub use textedit::{EditResponse, EditStyle, TextEdit};
pub use ui::{Id, Request, Response, Sense, Ui, UiState, rounded_region};
pub mod runtime;

pub use runtime::{Gfx, WindowRuntime, timer_window};
