//! Platform layer: windows, popups, input, clipboard, drag and drop and compositor effects.
//!
//! [`Platform`] is a facade over two backends: Wayland (smithay-client-toolkit) and X11 (x11rb,
//! behind the default `x11` cargo feature). It owns the display connection and a calloop event
//! loop. Applications implement [`App`] and receive [`Event`]s; they call back into the platform
//! to create windows and popups, request frames, change the cursor, use the clipboard, start drags
//! and so on.
//!
//! Backend selection: Wayland when `WAYLAND_DISPLAY` (or `WAYLAND_SOCKET`) connects, otherwise X11
//! through `DISPLAY`. The environment variable `MACSUITE_BACKEND=wayland|x11` forces one.
//! [`Platform::backend_name`] and [`Platform::capabilities`] report what was chosen and what the
//! running compositor or window manager supports.
//!
//! Frame pacing: [`Platform::request_redraw`] marks a window dirty. When the compositor is ready
//! for a new frame (or immediately if no frame is in flight) the app receives [`Event::Draw`]; the
//! platform has already requested the next frame callback (Wayland) or vblank notification (X11
//! Present, or a refresh-rate timer), so the app just renders and presents. Hidden windows receive
//! no frame callbacks, so animations cost nothing while minimised.

mod facade;
mod keys;
mod wayland;
#[cfg(feature = "x11")]
mod x11;

pub use facade::Platform;
pub use keys::{Key, Modifiers};

/// Mime type marking drags that originate from this process.
pub const INTERNAL_MIME: &str = "application/x-macsuite-drag";

use std::any::Any;


/// Identifier of a window, popup or drag icon surface.
pub type WindowId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CursorIcon {
    Default,
    Pointer,
    Text,
    Grab,
    Grabbing,
    Copy,
    Alias,
    NotAllowed,
    Move,
    EwResize,
    NsResize,
    NeswResize,
    NwseResize,
    ColResize,
    RowResize,
    Wait,
    Progress,
    ContextMenu,
    Crosshair,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
    Other(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollSource {
    /// Discrete mouse wheel steps.
    Wheel,
    /// Touchpad / continuous source: deltas are pixel exact and a `stop` arrives at the end.
    Finger,
    Continuous,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WindowState {
    pub activated: bool,
    pub fullscreen: bool,
    pub maximized: bool,
    pub resizing: bool,
    pub tiled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResizeEdge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Drag and drop actions (bit set).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DndActions {
    pub copy: bool,
    pub move_: bool,
    pub ask: bool,
}

impl DndActions {
    pub const COPY: DndActions = DndActions { copy: true, move_: false, ask: false };
    pub const MOVE: DndActions = DndActions { copy: false, move_: true, ask: false };
    pub const ALL: DndActions = DndActions { copy: true, move_: true, ask: true };
    pub const NONE: DndActions = DndActions { copy: false, move_: false, ask: false };
}

/// How a popup is positioned relative to its anchor rectangle (logical px in the parent).
#[derive(Clone, Copy, Debug)]
pub struct PopupPlacement {
    pub anchor: (f32, f32, f32, f32),
    pub size: (u32, u32),
    /// Where the popup goes relative to the anchor.
    pub gravity: Gravity,
    /// Offset added after placement.
    pub offset: (i32, i32),
    /// Take an explicit grab (menus): the compositor dismisses the popup on outside clicks.
    pub grab: bool,
    /// Transparent margin (logical px) around the popup content inside its surface, for drop
    /// shadows. Placement uses the content size; the surface is `size + 2 * margin`.
    pub margin: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gravity {
    /// Below the anchor, left edges aligned (pull-down menus, popovers).
    Below,
    /// Below the anchor, horizontally centered.
    BelowCentered,
    /// Above the anchor, left edges aligned (a bar floating over a window's top edge).
    Above,
    /// To the bottom right of the anchor point (context menus, submenus).
    BottomRight,
    /// To the right of the anchor, top aligned (submenus).
    Right,
    /// Centered on the anchor.
    Center,
}

#[derive(Debug)]
pub enum Event {
    /// The window was (re)configured. Size is in logical px; `scale` is device px per logical px.
    Configure { win: WindowId, width: u32, height: u32, scale: f32, state: WindowState },
    /// Draw and present now. The next frame callback has already been requested.
    Draw { win: WindowId },
    CloseRequested { win: WindowId },
    /// A popup was dismissed by the compositor (outside click, Escape on grab...).
    PopupDone { win: WindowId },
    PointerEnter { win: WindowId, x: f32, y: f32 },
    PointerLeave { win: WindowId },
    PointerMotion { win: WindowId, x: f32, y: f32, time: u32 },
    PointerButton { win: WindowId, x: f32, y: f32, button: MouseButton, pressed: bool, time: u32 },
    Scroll { win: WindowId, x: f32, y: f32, dx: f32, dy: f32, source: ScrollSource, stop: bool, time: u32 },
    Key { win: Option<WindowId>, key: Key, text: Option<String>, pressed: bool, repeat: bool, mods: Modifiers },
    ModifiersChanged(Modifiers),
    KeyboardFocus { win: WindowId, focused: bool },
    DndEnter { win: WindowId, x: f32, y: f32, mime_types: Vec<String>, internal: bool },
    DndMotion { win: WindowId, x: f32, y: f32 },
    DndLeave { win: WindowId },
    /// Dropped. The data arrives later as [`Event::DropData`].
    DndDrop { win: WindowId, x: f32, y: f32, action: DndActions },
    DropData { win: WindowId, mime: String, data: Vec<u8>, action: DndActions },
    /// Our drag source: the drop was accepted and finished (`dropped`), or cancelled.
    DragSourceEnded { dropped: bool, action: DndActions },
    /// Clipboard content we asked for.
    ClipboardData { mime: String, data: Vec<u8>, request: u64 },
    ClipboardMimes { mimes: Vec<String> },
    Timer { id: u64 },
    /// Message posted by a [`Waker`] from another thread.
    User(Box<dyn Any + Send>),
    /// The global light/dark preference or accent changed.
    OutputsChanged,
    /// Answer to [`Platform::export_handle`]: a handle other processes (for example XDG desktop
    /// portals) can use to parent their dialogs to this window, in the portal's
    /// `wayland:HANDLE` / `x11:XID` notation.
    WindowHandleExported { win: WindowId, handle: String },
}

/// The application side of the event loop.
pub trait App {
    fn event(&mut self, p: &mut Platform, ev: Event);
    /// Called once per loop iteration after events were delivered.
    fn idle(&mut self, _p: &mut Platform) {}
    fn should_exit(&self) -> bool;
}

/// Thread-safe handle to post messages into the event loop.
#[derive(Clone)]
pub struct Waker {
    tx: calloop::channel::Sender<Box<dyn Any + Send>>,
}

impl Waker {
    pub fn send<T: Any + Send>(&self, msg: T) {
        let _ = self.tx.send(Box::new(msg));
    }
    pub fn send_boxed(&self, msg: Box<dyn Any + Send>) {
        let _ = self.tx.send(msg);
    }
}

/// What the running backend and compositor / window manager support. Detected at runtime; values
/// may change while running (for example when a compositing manager starts on X11), so query
/// again after [`Event::OutputsChanged`] if it matters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Capabilities {
    /// [`Platform::set_blur_region`] has a visible effect (ext-background-effect, KDE blur, or
    /// `_KDE_NET_WM_BLUR_BEHIND_REGION` on X11 when announced by the compositor).
    pub blur: bool,
    /// The application draws its own window frame and the compositor / window manager adds no
    /// server-side border (xdg-decoration agreed on client-side mode, or `_MOTIF_WM_HINTS`).
    pub client_side_decorations: bool,
    /// The compositor reports fractional scale factors per window (wp-fractional-scale-v1).
    pub fractional_scale: bool,
    /// Popups are positioned, constrained and dismissed by the compositor (xdg_popup). When false
    /// the platform emulates them (override-redirect windows and pointer grabs on X11).
    pub popups_native: bool,
    /// Per-pixel transparency is composited (always on Wayland; on X11 when a compositing manager
    /// owns `_NET_WM_CM_Sn` and a 32-bit visual exists). Without it, transparent window corners
    /// and shadow margins show black.
    pub transparency: bool,
    /// Cursor shapes come from the compositor (wp-cursor-shape-v1) rather than the Xcursor theme.
    pub cursor_shape: bool,
    /// [`Platform::activate`] can raise and focus windows (xdg-activation-v1, `_NET_ACTIVE_WINDOW`).
    pub activation: bool,
    /// [`Platform::set_parent_foreign`] / [`Platform::export_handle`] work (xdg-foreign-v2 on
    /// Wayland, always on X11).
    pub foreign_parent: bool,
    /// Pixel-precise scrolling from touchpads (always on Wayland; XInput 2.1+ on X11).
    pub smooth_scroll: bool,
    /// [`Event::Draw`] is paced by the display (frame callbacks, X11 Present) instead of a timer.
    pub vsync_frame_clock: bool,
    /// [`Platform::begin_move`] / [`Platform::begin_resize`] are handled by the window manager.
    /// When false (X11 window managers without `_NET_WM_MOVERESIZE`) the platform moves and
    /// resizes the window itself.
    pub interactive_move: bool,
}

/// Description of a new toplevel window.
#[derive(Clone, Debug)]
pub struct WindowOptions {
    pub title: String,
    pub app_id: String,
    pub width: u32,
    pub height: u32,
    pub min_size: (u32, u32),
    /// Request a modal relationship (xdg-dialog) with this parent.
    pub parent: Option<WindowId>,
    pub modal: bool,
    /// Where to place the window, in root (screen) pixels. Honoured on X11 only; Wayland
    /// compositors choose placement themselves. Clamped onto a connected monitor.
    pub position: Option<(i32, i32)>,
}

