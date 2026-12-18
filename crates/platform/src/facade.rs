//! [`Platform`]: one API over the Wayland and X11 backends.

use crate::keys::Modifiers;
use crate::wayland;
#[cfg(feature = "x11")]
use crate::x11;
use crate::{
    App, Capabilities, CursorIcon, DndActions, PopupPlacement, ResizeEdge, Waker, WindowId, WindowOptions,
    WindowState,
};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::time::Duration;

pub(crate) enum Backend {
    Wayland(Box<wayland::Backend>),
    #[cfg(feature = "x11")]
    X11(Box<x11::Backend>),
}

/// The windowing platform: owns the display connection and the event loop.
pub struct Platform {
    pub(crate) backend: Backend,
}

macro_rules! dispatch {
    ($self:ident, $b:ident => $e:expr) => {
        match &$self.backend {
            Backend::Wayland($b) => $e,
            #[cfg(feature = "x11")]
            Backend::X11($b) => $e,
        }
    };
}

macro_rules! dispatch_mut {
    ($self:ident, $b:ident => $e:expr) => {
        match &mut $self.backend {
            Backend::Wayland($b) => $e,
            #[cfg(feature = "x11")]
            Backend::X11($b) => $e,
        }
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Wayland,
    X11,
}

impl Platform {
    /// Connect to the display server, build the app with `init` and run until it asks to exit.
    ///
    /// Wayland is used when `WAYLAND_DISPLAY` connects, X11 through `DISPLAY` otherwise;
    /// `MACSUITE_BACKEND=wayland|x11` forces a backend.
    pub fn run<A: App>(init: impl FnOnce(&mut Platform) -> Result<A, String>) -> Result<(), String> {
        let forced = match std::env::var("MACSUITE_BACKEND").ok().as_deref().map(str::trim) {
            None | Some("") | Some("auto") => None,
            Some(v) if v.eq_ignore_ascii_case("wayland") => Some(Choice::Wayland),
            Some(v) if v.eq_ignore_ascii_case("x11") || v.eq_ignore_ascii_case("xorg") => Some(Choice::X11),
            Some(v) => return Err(format!("MACSUITE_BACKEND={v}: expected \"wayland\" or \"x11\"")),
        };
        match forced {
            Some(Choice::Wayland) => {
                let conn = wayland::connect()?;
                wayland::run(conn, init)
            }
            Some(Choice::X11) => run_x11(init),
            None => match wayland::connect() {
                Ok(conn) => wayland::run(conn, init),
                Err(wayland_err) => {
                    if std::env::var_os("DISPLAY").is_some_and(|d| !d.is_empty()) {
                        log::info!("{wayland_err}; using X11");
                        run_x11(init)
                    } else {
                        Err(format!("{wayland_err}, and DISPLAY is not set"))
                    }
                }
            },
        }
    }

    pub(crate) fn deliver<A: App>(&mut self, app: &mut A) {
        while let Some(ev) = dispatch_mut!(self, b => b.events.pop_front()) {
            app.event(self, ev);
        }
    }

    /// `"wayland"` or `"x11"`.
    pub fn backend_name(&self) -> &'static str {
        match &self.backend {
            Backend::Wayland(_) => "wayland",
            #[cfg(feature = "x11")]
            Backend::X11(_) => "x11",
        }
    }

    /// What the running compositor / window manager supports.
    pub fn capabilities(&self) -> Capabilities {
        dispatch!(self, b => b.capabilities())
    }

    pub fn waker(&self) -> Waker {
        dispatch!(self, b => b.waker())
    }

    pub fn quit(&mut self) {
        dispatch_mut!(self, b => b.quit())
    }

    // ------------------------------------------------------------------ windows

    pub fn create_window(&mut self, o: &WindowOptions) -> WindowId {
        dispatch_mut!(self, b => b.create_window(o))
    }

    /// The window's top-left in root (screen) pixels, or `None` where the compositor
    /// doesn't expose it (Wayland).
    pub fn window_position(&self, id: WindowId) -> Option<(i32, i32)> {
        dispatch!(self, b => b.window_position(id))
    }

    /// Create a popup attached to `parent` (a toplevel or another popup).
    pub fn create_popup(&mut self, parent: WindowId, pl: &PopupPlacement) -> Option<WindowId> {
        dispatch_mut!(self, b => b.create_popup(parent, pl))
    }

    pub fn destroy(&mut self, id: WindowId) {
        dispatch_mut!(self, b => b.destroy(id))
    }

    pub fn exists(&self, id: WindowId) -> bool {
        dispatch!(self, b => b.exists(id))
    }

    pub fn is_popup(&self, id: WindowId) -> bool {
        dispatch!(self, b => b.is_popup(id))
    }

    pub fn request_redraw(&mut self, id: WindowId) {
        dispatch_mut!(self, b => b.request_redraw(id))
    }

    /// The app could not present after a Draw: make sure the next frame still arrives.
    pub fn draw_skipped(&mut self, id: WindowId) {
        dispatch_mut!(self, b => b.draw_skipped(id))
    }

    pub fn window_size(&self, id: WindowId) -> Option<(u32, u32, f32)> {
        dispatch!(self, b => b.window_size(id))
    }

    pub fn window_state(&self, id: WindowId) -> WindowState {
        dispatch!(self, b => b.window_state(id))
    }

    /// Raw handles for creating a GPU surface.
    pub fn raw_handles(&self, id: WindowId) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        dispatch!(self, b => b.raw_handles(id))
    }

    pub fn set_title(&self, id: WindowId, title: &str) {
        dispatch!(self, b => b.set_title(id, title))
    }

    /// Resize a toplevel from the client side (see the backends).
    pub fn request_size(&mut self, id: WindowId, w: u32, h: u32) {
        dispatch_mut!(self, b => b.request_size(id, w, h))
    }

    pub fn set_min_size(&self, id: WindowId, w: u32, h: u32) {
        dispatch!(self, b => b.set_min_size(id, w, h))
    }

    /// Set the window geometry (the part of the surface that is the "window", excluding shadows).
    pub fn set_geometry(&self, id: WindowId, x: u32, y: u32, w: u32, h: u32) {
        dispatch!(self, b => b.set_geometry(id, x, y, w, h))
    }

    /// Start an interactive move; call while handling the pointer button press.
    pub fn begin_move(&self, id: WindowId) {
        dispatch!(self, b => b.begin_move(id))
    }

    /// Start an interactive resize; call while handling the pointer button press.
    pub fn begin_resize(&self, id: WindowId, edge: ResizeEdge) {
        dispatch!(self, b => b.begin_resize(id, edge))
    }

    pub fn minimize(&self, id: WindowId) {
        dispatch!(self, b => b.minimize(id))
    }

    pub fn set_fullscreen(&self, id: WindowId, on: bool) {
        dispatch!(self, b => b.set_fullscreen(id, on))
    }

    pub fn set_maximized(&self, id: WindowId, on: bool) {
        dispatch!(self, b => b.set_maximized(id, on))
    }

    /// Ask the compositor to blur what is behind these regions (logical px). Empty = none.
    pub fn set_blur_region(&mut self, id: WindowId, rects: &[(f32, f32, f32, f32)]) {
        dispatch_mut!(self, b => b.set_blur_region(id, rects))
    }

    /// Whether [`Platform::set_blur_region`] has an effect (same as `capabilities().blur`).
    pub fn has_background_effect(&self) -> bool {
        dispatch!(self, b => b.has_background_effect())
    }

    /// Restrict input to these regions (logical px). Used for windows with transparent margins.
    pub fn set_input_region(&self, id: WindowId, rects: Option<&[(f32, f32, f32, f32)]>) {
        dispatch!(self, b => b.set_input_region(id, rects))
    }

    /// Raise and focus a toplevel window (xdg-activation on Wayland, `_NET_ACTIVE_WINDOW` on X11).
    /// The compositor may refuse (focus stealing prevention) and mark the window urgent instead.
    pub fn activate(&mut self, id: WindowId) {
        dispatch_mut!(self, b => b.activate(id))
    }

    /// Make a toplevel a child (transient / dialog) of another process' window, given as a portal
    /// handle: `wayland:HANDLE` (an xdg-foreign-v2 exported handle) or `x11:XID` (hexadecimal).
    /// Returns whether the handle could be used with the running backend.
    pub fn set_parent_foreign(&mut self, id: WindowId, handle: &str) -> bool {
        dispatch_mut!(self, b => b.set_parent_foreign(id, handle))
    }

    /// Export a toplevel so other processes can parent dialogs to it. The handle arrives as
    /// [`Event::WindowHandleExported`] (`wayland:HANDLE` or `x11:XID`). It stays valid until the
    /// window is destroyed. Nothing arrives when the compositor lacks xdg-foreign-v2.
    pub fn export_handle(&mut self, id: WindowId) {
        dispatch_mut!(self, b => b.export_handle(id))
    }

    // ------------------------------------------------------------------ input

    pub fn set_cursor(&mut self, icon: CursorIcon) {
        dispatch_mut!(self, b => b.set_cursor(icon))
    }

    pub fn modifiers(&self) -> Modifiers {
        dispatch!(self, b => b.modifiers())
    }

    pub fn pointer_position(&self) -> (Option<WindowId>, f32, f32) {
        dispatch!(self, b => b.pointer_position())
    }

    pub fn keyboard_focus(&self) -> Option<WindowId> {
        dispatch!(self, b => b.keyboard_focus())
    }

    // ------------------------------------------------------------------ timers

    /// Fire [`Event::Timer`] with `id` after `after`. Re-arming an id replaces it.
    pub fn set_timer(&mut self, id: u64, after: Duration) {
        dispatch_mut!(self, b => b.set_timer(id, after))
    }

    pub fn cancel_timer(&mut self, id: u64) {
        dispatch_mut!(self, b => b.cancel_timer(id))
    }

    // ------------------------------------------------------------------ clipboard

    /// Offer data on the clipboard: list of (mime, bytes).
    pub fn set_clipboard(&mut self, data: Vec<(String, Vec<u8>)>) {
        dispatch_mut!(self, b => b.set_clipboard(data))
    }

    /// Mime types currently on the clipboard.
    pub fn clipboard_mimes(&self) -> Vec<String> {
        dispatch!(self, b => b.clipboard_mimes())
    }

    /// Read clipboard content of `mime`; delivered as [`Event::ClipboardData`].
    pub fn request_clipboard(&mut self, mime: &str, request: u64) {
        dispatch_mut!(self, b => b.request_clipboard(mime, request))
    }

    // ------------------------------------------------------------------ drag and drop

    /// Start dragging from `origin`. `icon` is a surface created with [`Platform::create_drag_icon`].
    pub fn start_drag(&mut self, origin: WindowId, data: Vec<(String, Vec<u8>)>, actions: DndActions, icon: Option<WindowId>) {
        dispatch_mut!(self, b => b.start_drag(origin, data, actions, icon))
    }

    /// Create a surface to use as drag icon; it is drawn like any window.
    pub fn create_drag_icon(&mut self, w: u32, h: u32, hotspot: (i32, i32)) -> WindowId {
        dispatch_mut!(self, b => b.create_drag_icon(w, h, hotspot))
    }

    /// While a drag hovers our window: which mime we accept and the actions (allowed, preferred).
    pub fn dnd_accept(&mut self, accept: Option<(&str, DndActions, DndActions)>) {
        dispatch_mut!(self, b => b.dnd_accept(accept))
    }
}

#[cfg(feature = "x11")]
fn run_x11<A: App>(init: impl FnOnce(&mut Platform) -> Result<A, String>) -> Result<(), String> {
    x11::run(init)
}

#[cfg(not(feature = "x11"))]
fn run_x11<A: App>(_init: impl FnOnce(&mut Platform) -> Result<A, String>) -> Result<(), String> {
    Err("this build has no X11 support (the platform crate's `x11` feature is disabled)".to_string())
}
