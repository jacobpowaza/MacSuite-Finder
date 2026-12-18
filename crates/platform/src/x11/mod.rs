//! The X11 backend of [`Platform`](crate::Platform), built on x11rb (libxcb) and xkbcommon-x11.
//!
//! - Windows use a 32-bit ARGB visual when one exists, so rounded corners and shadow margins are
//!   transparent under a compositing manager; `_MOTIF_WM_HINTS` removes the WM frame because the
//!   application draws its own chrome.
//! - Popups are override-redirect windows placed like xdg_popup (anchor rect, gravity, offset,
//!   flip / slide constrained to the RandR monitor) with an owner-events pointer + keyboard grab;
//!   a click outside all of our windows dismisses the grabbing popups with [`Event::PopupDone`].
//! - Input goes through XInput 2 (precise scrolling) when available, else core events.
//! - Frames are paced by Present `NotifyMSC` (one notification per vblank), or by a timer at the
//!   monitor's refresh rate when Present is missing.
//! - The scale factor comes from `Xft.dpi` (re-read when the resource database changes), or
//!   from `MACSUITE_SCALE`.

mod atoms;
mod dnd;
mod keyboard;
mod pointer;
mod selection;

use crate::facade::{Backend as Facade, Platform};
use crate::keys::Modifiers;
use crate::{
    App, Capabilities, CursorIcon, Event, Gravity, MouseButton, PopupPlacement, ResizeEdge, ScrollSource, Waker,
    WindowId, WindowOptions, WindowState,
};
use atoms::Atoms;
use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, Interest, LoopHandle, Mode, PostAction, RegistrationToken};
use keyboard::Keyboard;
use pointer::{fp1616, Xi2};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, XcbDisplayHandle, XcbWindowHandle};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroU32;
use std::os::fd::AsFd;
use std::ptr::NonNull;
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::present::{self, ConnectionExt as _};
use x11rb::protocol::randr::{self, ConnectionExt as _};
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::sync::{self, ConnectionExt as _};
use x11rb::protocol::xfixes::{self, ConnectionExt as _};
use x11rb::protocol::xinput::{self, ConnectionExt as _};
use x11rb::protocol::xkb::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    self, Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageEvent, ConfigureWindowAux, ConnectionExt as _,
    CreateWindowAux, EventMask, GrabMode, GrabStatus, PropMode, Window, WindowClass,
};
use x11rb::protocol::Event as XEvent;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::xcb_ffi::XCBConnection;
use x11rb::{CURRENT_TIME, NONE};

/// Core events selected on every window. Pointer events are added when XInput 2 is missing.
fn base_events() -> EventMask {
    EventMask::EXPOSURE
        | EventMask::STRUCTURE_NOTIFY
        | EventMask::PROPERTY_CHANGE
        | EventMask::FOCUS_CHANGE
        | EventMask::KEY_PRESS
        | EventMask::KEY_RELEASE
}

fn core_pointer_events() -> EventMask {
    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::ENTER_WINDOW | EventMask::LEAVE_WINDOW
}

/// Pixels per wheel detent, matching the Wayland backend.
const WHEEL_STEP_PX: f32 = 10.0;
/// Pixels per touchpad scroll unit (libinput's default scroll distance).
const TOUCHPAD_UNIT_PX: f32 = 15.0;
/// Touchpad scrolling has no end marker on X11: emit `stop` after this much silence.
const SCROLL_STOP_AFTER: Duration = Duration::from_millis(70);

/// `_NET_WM_MOVERESIZE` directions.
const MOVERESIZE_MOVE: u32 = 8;

/// Internal timer ids (outside the application's id space, which uses `Event::Timer`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum InternalTimer {
    ScrollStop,
    GrabRetry,
    Frame(WindowId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Toplevel,
    Popup { parent: WindowId, grab: bool },
    Icon { hotspot: (i32, i32) },
}

struct XWin {
    xid: Window,
    kind: Kind,
    /// Logical size.
    width: u32,
    height: u32,
    /// Device pixel size as last configured.
    phys: (u32, u32),
    configured: bool,
    mapped: bool,
    ever_mapped: bool,
    redraw: bool,
    frame_pending: bool,
    frame_requested_at: Instant,
    present_eid: Option<u32>,
    state: WindowState,
    net_state: Vec<Atom>,
    x_focused: bool,
    margin: u32,
    /// Window geometry inside the surface (logical px), from `set_geometry`.
    geometry: Cell<Option<(u32, u32, u32, u32)>>,
    #[allow(clippy::type_complexity)]
    input_rects: RefCell<Option<Vec<(f32, f32, f32, f32)>>>,
    min_size: (u32, u32),
    sync_counter: Option<u32>,
    sync_pending: Option<(i32, u32)>,
    sync_after_draw: Option<(i32, u32)>,
    blur: Vec<(f32, f32, f32, f32)>,
    cursor: Option<CursorIcon>,
    /// Popups and icons: root position of the window origin (device px).
    root_pos: (i32, i32),
}

#[derive(Clone, Copy, Debug)]
struct Monitor {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    refresh_mhz: u32,
}

/// Client-side move / resize for window managers without `_NET_WM_MOVERESIZE`.
#[derive(Clone, Copy, Debug)]
struct ManualOp {
    win: WindowId,
    edge: Option<ResizeEdge>,
    start_root: (i32, i32),
    start: (i32, i32, i32, i32),
}

#[derive(Default)]
struct Extensions {
    present: bool,
    shape: bool,
    xfixes: bool,
    randr: bool,
    sync: bool,
}

pub(crate) struct Backend {
    conn: XCBConnection,
    screen_num: usize,
    root: Window,
    atoms: Atoms,
    visual: u32,
    depth: u8,
    colormap: u32,
    argb: bool,
    /// Hidden window owning selections and acting as XDND source window.
    util_win: Window,
    loop_handle: LoopHandle<'static, Backend>,
    waker: Waker,
    pub(crate) events: VecDeque<Event>,

    windows: HashMap<WindowId, XWin>,
    by_xid: HashMap<Window, WindowId>,
    next_id: WindowId,

    scale: f32,
    scale_forced: bool,
    monitors: Vec<Monitor>,
    ext: Extensions,
    xi2: Option<Xi2>,
    kbd: Option<Keyboard>,
    cursor_handle: Option<x11rb::cursor::Handle>,
    cursors: HashMap<CursorIcon, u32>,
    cursor: CursorIcon,

    wm_name: String,
    wm_supported: HashSet<Atom>,
    cm_atom: Atom,
    compositing: bool,
    blur_supported: bool,
    net_active: Window,

    pointer_focus: Option<WindowId>,
    pointer_pos: (f32, f32),
    last_time: u32,
    press_root: (i32, i32),
    press_button: u8,
    keyboard_focus: Option<WindowId>,
    mods: Modifiers,
    keys_down: HashSet<u8>,

    grabs: Vec<WindowId>,
    grab_retries: u32,
    manual: Cell<Option<ManualOp>>,
    scroll_stop_win: Option<WindowId>,
    internal_timers: HashMap<InternalTimer, RegistrationToken>,

    sel: selection::Selections,
    dnd: dnd::DndState,

    timers: HashMap<u64, RegistrationToken>,
    startup_id: Option<String>,
    exit: bool,
    fatal: Option<String>,
}

fn x11(p: &mut Platform) -> &mut Backend {
    match &mut p.backend {
        Facade::X11(b) => b,
        #[allow(unreachable_patterns)]
        _ => unreachable!("x11::run drives an X11 platform"),
    }
}

fn err(e: impl std::fmt::Display) -> String {
    format!("X11: {e}")
}

/// Run the application on the X server named by `DISPLAY`.
pub(crate) fn run<A: App>(init: impl FnOnce(&mut Platform) -> Result<A, String>) -> Result<(), String> {
    let (conn, screen_num) = XCBConnection::connect(None).map_err(|e| format!("cannot connect to X11: {e}"))?;
    let mut event_loop: EventLoop<'static, Backend> = EventLoop::try_new().map_err(err)?;
    let loop_handle = event_loop.handle();
    let fd = conn.as_fd().try_clone_to_owned().map_err(err)?;
    loop_handle
        .insert_source(Generic::new(fd, Interest::READ, Mode::Level), |_, _, b: &mut Backend| {
            b.drain();
            Ok(PostAction::Continue)
        })
        .map_err(err)?;
    let (tx, rx) = calloop::channel::channel::<Box<dyn std::any::Any + Send>>();
    loop_handle
        .insert_source(rx, |ev, _, b: &mut Backend| {
            if let calloop::channel::Event::Msg(m) = ev {
                b.events.push_back(Event::User(m));
            }
        })
        .map_err(err)?;
    let startup_id = crate::wayland::take_env("DESKTOP_STARTUP_ID");
    // A Wayland activation token is useless here but must not leak to child processes.
    let _ = crate::wayland::take_env("XDG_ACTIVATION_TOKEN");
    let b = Backend::new(conn, screen_num, loop_handle, Waker { tx }, startup_id)?;
    let mut p = Platform { backend: Facade::X11(Box::new(b)) };
    let mut app = init(&mut p)?;
    loop {
        x11(&mut p).drain();
        p.deliver(&mut app);
        app.idle(&mut p);
        x11(&mut p).schedule_draws();
        p.deliver(&mut app);
        let b = x11(&mut p);
        b.after_deliver();
        if let Some(e) = b.fatal.take() {
            return Err(e);
        }
        if app.should_exit() || b.exit {
            break;
        }
        let _ = b.conn.flush();
        // Replies read while flushing or waiting may have queued events without making the
        // socket readable again: handle them before sleeping.
        b.drain();
        if !b.events.is_empty() {
            continue;
        }
        let timeout = b.dispatch_timeout();
        if let Err(e) = event_loop.dispatch(timeout, b) {
            log::error!("event loop: {e}");
            return Err(e.to_string());
        }
    }
    x11(&mut p).shutdown();
    Ok(())
}

fn find_argb_visual(screen: &xproto::Screen) -> Option<u32> {
    for d in &screen.allowed_depths {
        if d.depth != 32 {
            continue;
        }
        for v in &d.visuals {
            if v.class == xproto::VisualClass::TRUE_COLOR && v.red_mask == 0xff0000 && v.green_mask == 0xff00 && v.blue_mask == 0xff {
                return Some(v.visual_id);
            }
        }
    }
    None
}

impl Backend {
    fn new(conn: XCBConnection, screen_num: usize, loop_handle: LoopHandle<'static, Backend>, waker: Waker, startup_id: Option<String>) -> Result<Backend, String> {
        let atoms = Atoms::new(&conn).map_err(err)?.reply().map_err(err)?;
        let screen = conn.setup().roots[screen_num].clone();
        let root = screen.root;

        // Prefetch extension information so events of every extension we use can be parsed.
        for name in [
            present::X11_EXTENSION_NAME,
            randr::X11_EXTENSION_NAME,
            shape::X11_EXTENSION_NAME,
            sync::X11_EXTENSION_NAME,
            xfixes::X11_EXTENSION_NAME,
            xinput::X11_EXTENSION_NAME,
            xkb::X11_EXTENSION_NAME,
            x11rb::protocol::render::X11_EXTENSION_NAME,
        ] {
            conn.prefetch_extension_information(name).map_err(err)?;
        }
        let has = |name: &'static str| conn.extension_information(name).ok().flatten().is_some();
        let mut ext = Extensions::default();
        if has(present::X11_EXTENSION_NAME) {
            ext.present = conn.present_query_version(1, 2).ok().and_then(|c| c.reply().ok()).is_some();
        }
        if has(randr::X11_EXTENSION_NAME) {
            ext.randr = conn.randr_query_version(1, 5).ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.major_version > 1 || r.minor_version >= 2);
        }
        if has(shape::X11_EXTENSION_NAME) {
            ext.shape = conn.shape_query_version().ok().and_then(|c| c.reply().ok()).is_some_and(|r| r.major_version > 1 || r.minor_version >= 1);
        }
        if has(xfixes::X11_EXTENSION_NAME) {
            ext.xfixes = conn.xfixes_query_version(5, 0).ok().and_then(|c| c.reply().ok()).is_some();
        }
        if has(sync::X11_EXTENSION_NAME) {
            ext.sync = conn.sync_initialize(3, 1).ok().and_then(|c| c.reply().ok()).is_some();
        }
        let xi2 = Xi2::new(&conn);
        let kbd = Keyboard::new(&conn);

        // Visual: 32-bit ARGB when available.
        let (visual, depth, colormap, argb) = match find_argb_visual(&screen) {
            Some(v) => {
                let cmap = conn.generate_id().map_err(err)?;
                conn.create_colormap(xproto::ColormapAlloc::NONE, cmap, root, v).map_err(err)?;
                (v, 32u8, cmap, true)
            }
            None => (screen.root_visual, screen.root_depth, screen.default_colormap, false),
        };

        // Hidden utility window: selection owner, XDND source window, startup-notification sender.
        let util_win = conn.generate_id().map_err(err)?;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            util_win,
            root,
            -100,
            -100,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE).override_redirect(1),
        )
        .map_err(err)?;

        let cm_atom = conn
            .intern_atom(false, format!("_NET_WM_CM_S{screen_num}").as_bytes())
            .map_err(err)?
            .reply()
            .map_err(err)?
            .atom;

        conn.change_window_attributes(root, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE)).map_err(err)?;
        if ext.randr {
            let _ = conn.randr_select_input(root, randr::NotifyMask::SCREEN_CHANGE | randr::NotifyMask::CRTC_CHANGE | randr::NotifyMask::OUTPUT_CHANGE);
        }
        if ext.xfixes {
            let mask = xfixes::SelectionEventMask::SET_SELECTION_OWNER
                | xfixes::SelectionEventMask::SELECTION_WINDOW_DESTROY
                | xfixes::SelectionEventMask::SELECTION_CLIENT_CLOSE;
            let _ = conn.xfixes_select_selection_input(util_win, atoms.CLIPBOARD, mask);
            let _ = conn.xfixes_select_selection_input(util_win, cm_atom, mask);
        }
        if let Some(xi) = &xi2 {
            let mask = xinput::EventMask {
                deviceid: pointer::ALL_DEVICES,
                mask: vec![xinput::XIEventMask::HIERARCHY | xinput::XIEventMask::DEVICE_CHANGED],
            };
            let _ = conn.xinput_xi_select_events(root, &[mask]);
            log::debug!("x11: XInput 2 master pointer {}", xi.master_pointer);
        }
        if let Some(k) = &kbd {
            let all = xkb::EventType::NEW_KEYBOARD_NOTIFY | xkb::EventType::MAP_NOTIFY | xkb::EventType::STATE_NOTIFY;
            let parts = xkb::MapPart::from(0xffu16);
            let _ = conn.xkb_select_events(k.device_id as u16, xkb::EventType::from(0u16), all, parts, parts, &xkb::SelectEventsAux::new());
            // Detectable auto-repeat: repeated presses without synthetic releases.
            let flag = xkb::PerClientFlag::DETECTABLE_AUTO_REPEAT;
            let _ = conn.xkb_per_client_flags(
                xkb::ID::USE_CORE_KBD.into(),
                flag,
                flag,
                xkb::BoolCtrl::from(0u32),
                xkb::BoolCtrl::from(0u32),
                xkb::BoolCtrl::from(0u32),
            );
        }

        let db = x11rb::resource_manager::new_from_default(&conn).ok();
        let cursor_handle = db.as_ref().and_then(|db| x11rb::cursor::Handle::new(&conn, screen_num, db).ok()?.reply().ok());

        let mut b = Backend {
            conn,
            screen_num,
            root,
            atoms,
            visual,
            depth,
            colormap,
            argb,
            util_win,
            loop_handle,
            waker,
            events: VecDeque::new(),
            windows: HashMap::new(),
            by_xid: HashMap::new(),
            next_id: 1,
            scale: 1.0,
            scale_forced: false,
            monitors: Vec::new(),
            ext,
            xi2,
            kbd,
            cursor_handle,
            cursors: HashMap::new(),
            cursor: CursorIcon::Default,
            wm_name: String::new(),
            wm_supported: HashSet::new(),
            cm_atom,
            compositing: false,
            blur_supported: false,
            net_active: NONE,
            pointer_focus: None,
            pointer_pos: (0.0, 0.0),
            last_time: CURRENT_TIME,
            press_root: (0, 0),
            press_button: 0,
            keyboard_focus: None,
            mods: Modifiers::default(),
            keys_down: HashSet::new(),
            grabs: Vec::new(),
            grab_retries: 0,
            manual: Cell::new(None),
            scroll_stop_win: None,
            internal_timers: HashMap::new(),
            sel: selection::Selections::default(),
            dnd: dnd::DndState::default(),
            timers: HashMap::new(),
            startup_id,
            exit: false,
            fatal: None,
        };
        b.scale = b.read_scale(db.as_ref());
        b.refresh_monitors();
        b.refresh_wm();
        b.refresh_compositing();
        b.refresh_blur_support();
        b.refresh_active_window();
        b.sel.init(&b.conn, &b.atoms, b.util_win);
        let owner = b.conn.get_selection_owner(b.atoms.CLIPBOARD).ok().and_then(|c| c.reply().ok()).map(|r| r.owner).unwrap_or(NONE);
        if owner != NONE {
            b.sel.refresh_targets(&b.conn, &b.atoms, b.util_win, CURRENT_TIME);
        }
        log::info!(
            "x11: wm={:?} argb={} compositing={} present={} xi2={} xkb={} randr={} shape={} xfixes={} sync={} blur={} scale={}",
            b.wm_name,
            b.argb,
            b.compositing,
            b.ext.present,
            b.xi2.is_some(),
            b.kbd.is_some(),
            b.ext.randr,
            b.ext.shape,
            b.ext.xfixes,
            b.ext.sync,
            b.blur_supported,
            b.scale
        );
        let _ = b.conn.flush();
        Ok(b)
    }

    fn read_scale(&mut self, db: Option<&x11rb::resource_manager::Database>) -> f32 {
        if let Some(s) = std::env::var("MACSUITE_SCALE").ok().and_then(|v| v.trim().parse::<f32>().ok()).filter(|s| s.is_finite() && *s > 0.0) {
            self.scale_forced = true;
            return s.clamp(0.5, 4.0);
        }
        let dpi = db.and_then(|db| db.get_value::<f32>("Xft.dpi", "").ok().flatten()).filter(|d| *d > 0.0);
        match dpi {
            Some(d) => (d / 96.0).clamp(0.5, 4.0),
            None => 1.0,
        }
    }

    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            blur: self.blur_supported,
            client_side_decorations: true,
            fractional_scale: false,
            popups_native: false,
            transparency: self.argb && self.compositing,
            cursor_shape: false,
            activation: self.wm_supported.contains(&self.atoms._NET_ACTIVE_WINDOW),
            foreign_parent: true,
            smooth_scroll: self.xi2.is_some(),
            vsync_frame_clock: self.ext.present,
            interactive_move: self.wm_supported.contains(&self.atoms._NET_WM_MOVERESIZE),
        }
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    pub fn quit(&mut self) {
        self.exit = true;
    }

    fn dispatch_timeout(&self) -> Option<Duration> {
        let mut t: Option<Duration> = None;
        if self.windows.values().any(|w| w.redraw) {
            t = Some(Duration::from_millis(50));
        }
        if self.sel.busy() || self.dnd.busy() {
            t = Some(t.map_or(Duration::from_millis(250), |v| v.min(Duration::from_millis(250))));
        }
        t
    }

    // ------------------------------------------------------------------ environment

    fn get_prop32(&self, win: Window, prop: Atom, ty: impl Into<Atom>) -> Option<Vec<u32>> {
        let r = self.conn.get_property(false, win, prop, ty, 0, 4096).ok()?.reply().ok()?;
        Some(r.value32()?.collect())
    }

    fn refresh_wm(&mut self) {
        self.wm_supported.clear();
        self.wm_name.clear();
        if let Some(v) = self.get_prop32(self.root, self.atoms._NET_SUPPORTED, AtomEnum::ATOM) {
            self.wm_supported.extend(v);
        }
        let check = self.get_prop32(self.root, self.atoms._NET_SUPPORTING_WM_CHECK, AtomEnum::WINDOW).and_then(|v| v.first().copied());
        if let Some(w) = check
            && let Some(r) = self.conn.get_property(false, w, self.atoms._NET_WM_NAME, self.atoms.UTF8_STRING, 0, 256).ok().and_then(|c| c.reply().ok()) {
                self.wm_name = String::from_utf8_lossy(&r.value).into_owned();
            }
    }

    fn refresh_compositing(&mut self) {
        let owner = self.conn.get_selection_owner(self.cm_atom).ok().and_then(|c| c.reply().ok()).map(|r| r.owner).unwrap_or(NONE);
        self.compositing = owner != NONE;
    }

    /// KWin's blur effect (and compositors imitating it) announce support by setting the
    /// `_KDE_NET_WM_BLUR_BEHIND_REGION` property on the root window.
    fn refresh_blur_support(&mut self) {
        let props = self.conn.list_properties(self.root).ok().and_then(|c| c.reply().ok()).map(|r| r.atoms).unwrap_or_default();
        self.blur_supported = props.contains(&self.atoms._KDE_NET_WM_BLUR_BEHIND_REGION);
    }

    fn refresh_active_window(&mut self) {
        let prev = self.net_active;
        self.net_active = self.get_prop32(self.root, self.atoms._NET_ACTIVE_WINDOW, AtomEnum::WINDOW).and_then(|v| v.first().copied()).unwrap_or(NONE);
        if prev != self.net_active {
            let ids: Vec<WindowId> = self.windows.iter().filter(|(_, w)| w.kind == Kind::Toplevel).map(|(id, _)| *id).collect();
            for id in ids {
                self.update_activated(id);
            }
        }
    }

    fn uses_net_active(&self) -> bool {
        self.wm_supported.contains(&self.atoms._NET_ACTIVE_WINDOW)
    }

    fn update_activated(&mut self, id: WindowId) {
        let net = self.uses_net_active();
        let active = self.net_active;
        let focused = self.atoms._NET_WM_STATE_FOCUSED;
        let Some(w) = self.windows.get_mut(&id) else { return };
        let activated = if w.net_state.contains(&focused) {
            true
        } else if net && active != NONE {
            active == w.xid
        } else {
            w.x_focused
        };
        if w.state.activated != activated {
            w.state.activated = activated;
            if w.configured {
                self.push_configure(id);
            }
        }
    }

    fn refresh_monitors(&mut self) {
        let mut mons = Vec::new();
        if self.ext.randr
            && let Some(res) = self.conn.randr_get_screen_resources_current(self.root).ok().and_then(|c| c.reply().ok()) {
                let cookies: Vec<_> = res.crtcs.iter().filter_map(|&c| self.conn.randr_get_crtc_info(c, res.config_timestamp).ok()).collect();
                for c in cookies {
                    let Ok(info) = c.reply() else { continue };
                    if info.mode == NONE || info.width == 0 || info.height == 0 {
                        continue;
                    }
                    let refresh_mhz = res
                        .modes
                        .iter()
                        .find(|m| m.id == info.mode)
                        .map(|m| {
                            let total = u64::from(m.htotal) * u64::from(m.vtotal);
                            (u64::from(m.dot_clock) * 1000).checked_div(total).map_or(60_000, |v| v as u32)
                        })
                        .unwrap_or(60_000);
                    mons.push(Monitor { x: info.x.into(), y: info.y.into(), w: info.width.into(), h: info.height.into(), refresh_mhz });
                }
            }
        if mons.is_empty() {
            let s = &self.conn.setup().roots[self.screen_num];
            mons.push(Monitor { x: 0, y: 0, w: s.width_in_pixels.into(), h: s.height_in_pixels.into(), refresh_mhz: 60_000 });
        }
        self.monitors = mons;
    }

    fn monitor_at(&self, x: i32, y: i32) -> Monitor {
        self.monitors
            .iter()
            .copied()
            .find(|m| x >= m.x && y >= m.y && x < m.x + m.w && y < m.y + m.h)
            .or_else(|| {
                self.monitors.iter().copied().min_by_key(|m| {
                    let cx = x.clamp(m.x, m.x + m.w - 1);
                    let cy = y.clamp(m.y, m.y + m.h - 1);
                    (i64::from(cx - x)).pow(2) + (i64::from(cy - y)).pow(2)
                })
            })
            .unwrap_or(Monitor { x: 0, y: 0, w: 1920, h: 1080, refresh_mhz: 60_000 })
    }

    fn root_origin(&self, xid: Window) -> (i32, i32) {
        self.conn
            .translate_coordinates(xid, self.root, 0, 0)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| (i32::from(r.dst_x), i32::from(r.dst_y)))
            .unwrap_or((0, 0))
    }

    fn frame_interval_for(&self, id: WindowId) -> Duration {
        let (x, y) = self.windows.get(&id).map(|w| {
            let o = if matches!(w.kind, Kind::Toplevel) { self.root_origin(w.xid) } else { w.root_pos };
            (o.0 + w.phys.0 as i32 / 2, o.1 + w.phys.1 as i32 / 2)
        }).unwrap_or((0, 0));
        let mhz = self.monitor_at(x, y).refresh_mhz.clamp(20_000, 500_000);
        Duration::from_micros(1_000_000_000 / u64::from(mhz))
    }

    // ------------------------------------------------------------------ windows

    fn alloc_id(&mut self) -> WindowId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn phys(&self, v: u32) -> u32 {
        ((v as f32) * self.scale).round().max(1.0) as u32
    }

    fn logical(&self, v: u32) -> u32 {
        ((v as f32) / self.scale).round().max(1.0) as u32
    }

    fn create_xwindow(&mut self, x: i32, y: i32, pw: u32, ph: u32, override_redirect: bool) -> Option<Window> {
        let xid = self.conn.generate_id().ok()?;
        let mut mask = base_events();
        if self.xi2.is_none() {
            mask |= core_pointer_events();
        }
        let aux = CreateWindowAux::new()
            .background_pixel(0)
            .border_pixel(0)
            .colormap(self.colormap)
            .bit_gravity(xproto::Gravity::NORTH_WEST)
            .event_mask(mask)
            .override_redirect(u32::from(override_redirect));
        self.conn
            .create_window(
                self.depth,
                xid,
                self.root,
                x.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
                y.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
                pw.clamp(1, u16::MAX.into()) as u16,
                ph.clamp(1, u16::MAX.into()) as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                self.visual,
                &aux,
            )
            .ok()?;
        if let Some(xi) = &self.xi2 {
            let m = xinput::EventMask {
                deviceid: pointer::ALL_MASTER_DEVICES,
                mask: vec![
                    xinput::XIEventMask::BUTTON_PRESS
                        | xinput::XIEventMask::BUTTON_RELEASE
                        | xinput::XIEventMask::MOTION
                        | xinput::XIEventMask::ENTER
                        | xinput::XIEventMask::LEAVE,
                ],
            };
            let _ = xi;
            let _ = self.conn.xinput_xi_select_events(xid, &[m]);
        }
        let pid = std::process::id();
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, self.atoms._NET_WM_PID, AtomEnum::CARDINAL, &[pid]);
        if let Some(host) = hostname() {
            let _ = self.conn.change_property8(PropMode::REPLACE, xid, AtomEnum::WM_CLIENT_MACHINE, AtomEnum::STRING, host.as_bytes());
        }
        Some(xid)
    }

    fn new_xwin(&mut self, id: WindowId, xid: Window, kind: Kind, w: u32, h: u32) {
        let present_eid = if self.ext.present {
            self.conn.generate_id().ok().filter(|&eid| self.conn.present_select_input(eid, xid, present::EventMask::COMPLETE_NOTIFY).is_ok())
        } else {
            None
        };
        let phys = (self.phys(w), self.phys(h));
        self.by_xid.insert(xid, id);
        self.windows.insert(
            id,
            XWin {
                xid,
                kind,
                width: w,
                height: h,
                phys,
                configured: false,
                mapped: false,
                ever_mapped: false,
                redraw: true,
                frame_pending: false,
                frame_requested_at: Instant::now(),
                present_eid,
                state: WindowState::default(),
                net_state: Vec::new(),
                x_focused: false,
                margin: 0,
                geometry: Cell::new(None),
                input_rects: RefCell::new(None),
                min_size: (0, 0),
                sync_counter: None,
                sync_pending: None,
                sync_after_draw: None,
                blur: Vec::new(),
                cursor: None,
                root_pos: (0, 0),
            },
        );
    }

    fn set_utf8(&self, xid: Window, prop: Atom, s: &str) {
        let _ = self.conn.change_property8(PropMode::REPLACE, xid, prop, self.atoms.UTF8_STRING, s.as_bytes());
    }

    fn set_window_type(&self, xid: Window, ty: Atom) {
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, self.atoms._NET_WM_WINDOW_TYPE, AtomEnum::ATOM, &[ty]);
    }

    fn set_title_props(&self, xid: Window, title: &str) {
        self.set_utf8(xid, self.atoms._NET_WM_NAME, title);
        self.set_utf8(xid, self.atoms._NET_WM_ICON_NAME, title);
        let latin1: Vec<u8> = title.chars().map(|c| if (c as u32) < 256 { c as u32 as u8 } else { b'?' }).collect();
        let _ = self.conn.change_property8(PropMode::REPLACE, xid, AtomEnum::WM_NAME, AtomEnum::STRING, &latin1);
        let _ = self.conn.change_property8(PropMode::REPLACE, xid, AtomEnum::WM_ICON_NAME, AtomEnum::STRING, &latin1);
    }

    pub fn window_position(&self, id: WindowId) -> Option<(i32, i32)> {
        let w = self.windows.get(&id).filter(|w| matches!(w.kind, Kind::Toplevel))?;
        Some(self.root_origin(w.xid))
    }

    /// Keep a requested origin where the title area stays reachable: its top-left within a
    /// connected monitor (a saved position may belong to a display that is gone).
    fn clamp_origin(&self, (x, y): (i32, i32), (pw, ph): (u32, u32)) -> (i32, i32) {
        let m = self.monitor_at(x + pw as i32 / 2, y + ph as i32 / 2);
        let max_x = (m.x + m.w - pw as i32).max(m.x);
        let max_y = (m.y + m.h - ph as i32).max(m.y);
        (x.clamp(m.x, max_x), y.clamp(m.y, max_y))
    }

    pub fn create_window(&mut self, o: &WindowOptions) -> WindowId {
        let id = self.alloc_id();
        let (pw, ph) = (self.phys(o.width.max(1)), self.phys(o.height.max(1)));
        let origin = o.position.map(|p| self.clamp_origin(p, (pw, ph)));
        let (ox, oy) = origin.unwrap_or((0, 0));
        let Some(xid) = self.create_xwindow(ox, oy, pw, ph, false) else {
            log::error!("x11: cannot create window");
            return id;
        };
        let a = &self.atoms;
        self.set_title_props(xid, &o.title);
        // WM_CLASS: instance from the program name (ICCCM), class = application id so window
        // managers can match the desktop entry (StartupWMClass).
        let instance = std::env::args_os()
            .next()
            .and_then(|a| std::path::Path::new(&a).file_name().map(|f| f.to_string_lossy().into_owned()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| o.app_id.clone());
        let mut class = Vec::new();
        class.extend_from_slice(instance.as_bytes());
        class.push(0);
        class.extend_from_slice(o.app_id.as_bytes());
        class.push(0);
        let _ = self.conn.change_property8(PropMode::REPLACE, xid, AtomEnum::WM_CLASS, AtomEnum::STRING, &class);
        let mut protocols = vec![a.WM_DELETE_WINDOW, a._NET_WM_PING];
        let mut counter = None;
        if self.ext.sync
            && let Ok(c) = self.conn.generate_id()
                && self.conn.sync_create_counter(c, sync::Int64 { hi: 0, lo: 0 }).is_ok() {
                    let _ = self.conn.change_property32(PropMode::REPLACE, xid, a._NET_WM_SYNC_REQUEST_COUNTER, AtomEnum::CARDINAL, &[c]);
                    protocols.push(a._NET_WM_SYNC_REQUEST);
                    counter = Some(c);
                }
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, a.WM_PROTOCOLS, AtomEnum::ATOM, &protocols);
        // _MOTIF_WM_HINTS: flags = MWM_HINTS_DECORATIONS, decorations = 0: no WM frame.
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, a._MOTIF_WM_HINTS, a._MOTIF_WM_HINTS, &[2, 0, 0, 0, 0]);
        let parent_xid = o.parent.and_then(|p| self.windows.get(&p)).map(|w| w.xid);
        let mut net_state = Vec::new();
        if let Some(px) = parent_xid {
            let _ = self.conn.change_property32(PropMode::REPLACE, xid, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[px]);
            if o.modal {
                net_state.push(a._NET_WM_STATE_MODAL);
            }
            self.set_window_type(xid, a._NET_WM_WINDOW_TYPE_DIALOG);
        } else {
            self.set_window_type(xid, a._NET_WM_WINDOW_TYPE_NORMAL);
        }
        if !net_state.is_empty() {
            let _ = self.conn.change_property32(PropMode::REPLACE, xid, a._NET_WM_STATE, AtomEnum::ATOM, &net_state);
        }
        let mut hints = x11rb::properties::WmHints::new();
        hints.input = Some(true);
        hints.initial_state = Some(x11rb::properties::WmHintsState::Normal);
        let _ = hints.set(&self.conn, xid);
        let min = (self.phys(o.min_size.0.max(1)), self.phys(o.min_size.1.max(1)));
        let mut size_hints = x11rb::properties::WmSizeHints::new();
        size_hints.min_size = Some((min.0 as i32, min.1 as i32));
        size_hints.size = Some((x11rb::properties::WmSizeHintsSpecification::ProgramSpecified, pw as i32, ph as i32));
        if let Some((x, y)) = origin {
            // UserSpecified: window managers honour it instead of cascading the window.
            size_hints.position = Some((x11rb::properties::WmSizeHintsSpecification::UserSpecified, x, y));
        }
        let _ = size_hints.set_normal_hints(&self.conn, xid);
        if let Some(sid) = &self.startup_id {
            self.set_utf8(xid, a._NET_STARTUP_ID, sid);
        }
        let _ = self.conn.change_property32(PropMode::REPLACE, xid, a.XdndAware, AtomEnum::ATOM, &[dnd::XDND_VERSION]);
        self.new_xwin(id, xid, Kind::Toplevel, o.width.max(1), o.height.max(1));
        if let Some(w) = self.windows.get_mut(&id) {
            w.net_state = net_state;
            w.sync_counter = counter;
            w.min_size = o.min_size;
            w.configured = true;
        }
        let _ = self.conn.map_window(xid);
        self.push_configure(id);
        id
    }

    /// Placement of a popup like xdg_positioner with flip + slide constraint adjustment.
    /// Returns the root position (device px) of the popup's content origin.
    fn place_popup(&self, parent: WindowId, pl: &PopupPlacement) -> Option<(i32, i32)> {
        let pw = self.windows.get(&parent)?;
        let s = self.scale;
        // Anchor rect relative to the parent's window geometry, in device px from the parent's origin.
        let (gx, gy) = match pw.kind {
            Kind::Popup { .. } => (pw.margin, pw.margin),
            _ => pw.geometry.get().map(|g| (g.0, g.1)).unwrap_or((0, 0)),
        };
        let origin = match pw.kind {
            Kind::Toplevel => self.root_origin(pw.xid),
            _ => pw.root_pos,
        };
        let (ax, ay, aw, ah) = pl.anchor;
        let ax = origin.0 as f32 + (ax + gx as f32) * s;
        let ay = origin.1 as f32 + (ay + gy as f32) * s;
        let aw = (aw * s).max(1.0);
        let ah = (ah * s).max(1.0);
        let w = pl.size.0.max(1) as f32 * s;
        let h = pl.size.1.max(1) as f32 * s;
        let off = (pl.offset.0 as f32 * s, pl.offset.1 as f32 * s);
        // (anchor point, gravity) per axis: -1 = left/top, 0 = center, 1 = right/bottom.
        let (anchor, gravity) = match pl.gravity {
            Gravity::Below => ((-1, 1), (1, 1)),
            Gravity::BelowCentered => ((0, 1), (0, 1)),
            Gravity::Above => ((-1, -1), (1, -1)),
            Gravity::BottomRight => ((-1, -1), (1, 1)),
            Gravity::Right => ((1, -1), (1, 1)),
            Gravity::Center => ((0, 0), (0, 0)),
        };
        let pos = |start: f32, len: f32, size: f32, a: i32, g: i32, o: f32| -> f32 {
            let p = start + (a + 1) as f32 / 2.0 * len;
            let p = match g {
                1 => p,
                -1 => p - size,
                _ => p - size / 2.0,
            };
            p + o
        };
        let mon = self.monitor_at((ax + aw / 2.0) as i32, (ay + ah / 2.0) as i32);
        let (mx0, my0, mx1, my1) = (mon.x as f32, mon.y as f32, (mon.x + mon.w) as f32, (mon.y + mon.h) as f32);
        let axis = |start: f32, len: f32, size: f32, a: i32, g: i32, o: f32, lo: f32, hi: f32| -> f32 {
            let p = pos(start, len, size, a, g, o);
            if p >= lo && p + size <= hi {
                return p;
            }
            // Flip.
            if g != 0 {
                let f = pos(start, len, size, -a, -g, -o);
                if f >= lo && f + size <= hi {
                    return f;
                }
            }
            // Slide.
            if size >= hi - lo {
                lo
            } else {
                p.clamp(lo, hi - size)
            }
        };
        let x = axis(ax, aw, w, anchor.0, gravity.0, off.0, mx0, mx1);
        let y = axis(ay, ah, h, anchor.1, gravity.1, off.1, my0, my1);
        Some((x.round() as i32, y.round() as i32))
    }

    pub fn create_popup(&mut self, parent: WindowId, pl: &PopupPlacement) -> Option<WindowId> {
        if matches!(self.windows.get(&parent)?.kind, Kind::Icon { .. }) {
            return None;
        }
        let (cx, cy) = self.place_popup(parent, pl)?;
        let m = pl.margin;
        let (lw, lh) = (pl.size.0.max(1) + 2 * m, pl.size.1.max(1) + 2 * m);
        let (pw, ph) = (self.phys(lw), self.phys(lh));
        let pm = (m as f32 * self.scale).round() as i32;
        let (x, y) = (cx - pm, cy - pm);
        let xid = self.create_xwindow(x, y, pw, ph, true)?;
        let a = &self.atoms;
        let ty = if !pl.grab {
            a._NET_WM_WINDOW_TYPE_TOOLTIP
        } else if matches!(pl.gravity, Gravity::Below | Gravity::BelowCentered) {
            a._NET_WM_WINDOW_TYPE_DROPDOWN_MENU
        } else {
            a._NET_WM_WINDOW_TYPE_POPUP_MENU
        };
        self.set_window_type(xid, ty);
        if let Some(pxid) = self.windows.get(&parent).map(|w| w.xid) {
            let _ = self.conn.change_property32(PropMode::REPLACE, xid, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[pxid]);
        }
        if m > 0 {
            // The popup draws its own shadow in the margin: ask picom/compton not to add one.
            let _ = self.conn.change_property32(PropMode::REPLACE, xid, a._COMPTON_SHADOW, AtomEnum::CARDINAL, &[0]);
        }
        let id = self.alloc_id();
        self.new_xwin(id, xid, Kind::Popup { parent, grab: pl.grab }, lw, lh);
        if let Some(w) = self.windows.get_mut(&id) {
            w.margin = m;
            w.root_pos = (x, y);
            w.configured = true;
        }
        let _ = self.conn.map_window(xid);
        let _ = self.conn.configure_window(xid, &ConfigureWindowAux::new().stack_mode(xproto::StackMode::ABOVE));
        self.push_configure(id);
        if pl.grab {
            self.grabs.push(id);
            self.grab_retries = 0;
            self.grab_top();
        }
        Some(id)
    }

    /// Grab pointer and keyboard for the topmost grabbing popup (owner events: our own windows
    /// keep receiving events normally, everything else is reported to the popup).
    fn grab_top(&mut self) {
        let Some(&top) = self.grabs.last() else { return };
        let Some(xid) = self.windows.get(&top).map(|w| w.xid) else { return };
        let pointer_ok = if let Some(xi) = &self.xi2 {
            let mask = u32::from(
                xinput::XIEventMask::BUTTON_PRESS
                    | xinput::XIEventMask::BUTTON_RELEASE
                    | xinput::XIEventMask::MOTION
                    | xinput::XIEventMask::ENTER
                    | xinput::XIEventMask::LEAVE,
            );
            self.conn
                .xinput_xi_grab_device(xid, CURRENT_TIME, NONE, xi.master_pointer, GrabMode::ASYNC, GrabMode::ASYNC, xinput::GrabOwner::OWNER, &[mask])
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.status == GrabStatus::SUCCESS)
        } else {
            self.conn
                .grab_pointer(true, xid, core_pointer_events(), GrabMode::ASYNC, GrabMode::ASYNC, NONE, NONE, CURRENT_TIME)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.status == GrabStatus::SUCCESS)
        };
        let kbd_ok = self
            .conn
            .grab_keyboard(true, xid, CURRENT_TIME, GrabMode::ASYNC, GrabMode::ASYNC)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some_and(|r| r.status == GrabStatus::SUCCESS);
        if pointer_ok && kbd_ok {
            self.cancel_internal(InternalTimer::GrabRetry);
            // The topmost grabbing popup has keyboard focus, as with xdg_popup grabs.
            if self.keyboard_focus != Some(top) {
                if let Some(old) = self.keyboard_focus {
                    self.events.push_back(Event::KeyboardFocus { win: old, focused: false });
                }
                self.keyboard_focus = Some(top);
                self.events.push_back(Event::KeyboardFocus { win: top, focused: true });
            }
            return;
        }
        // Another client (often the WM finishing its own grab) holds the devices: retry briefly.
        if self.grab_retries < 20 {
            self.grab_retries += 1;
            self.set_internal(InternalTimer::GrabRetry, Duration::from_millis(15));
        } else {
            log::warn!("x11: cannot grab input for popup {top}");
        }
    }

    fn ungrab(&self) {
        if let Some(xi) = &self.xi2 {
            let _ = self.conn.xinput_xi_ungrab_device(CURRENT_TIME, xi.master_pointer);
        }
        let _ = self.conn.ungrab_pointer(CURRENT_TIME);
        let _ = self.conn.ungrab_keyboard(CURRENT_TIME);
    }

    /// An outside click: dismiss every grabbing popup, topmost first.
    fn dismiss_popups(&mut self) {
        let grabs = std::mem::take(&mut self.grabs);
        self.ungrab();
        for id in grabs.into_iter().rev() {
            self.events.push_back(Event::PopupDone { win: id });
        }
    }

    pub fn destroy(&mut self, id: WindowId) {
        let Some(w) = self.windows.remove(&id) else { return };
        self.by_xid.remove(&w.xid);
        self.cancel_internal(InternalTimer::Frame(id));
        if let Some(c) = w.sync_counter {
            let _ = self.conn.sync_destroy_counter(c);
        }
        let _ = self.conn.destroy_window(w.xid);
        if self.pointer_focus == Some(id) {
            self.pointer_focus = None;
        }
        if self.scroll_stop_win == Some(id) {
            self.scroll_stop_win = None;
            self.cancel_internal(InternalTimer::ScrollStop);
        }
        let was_grab = self.grabs.contains(&id);
        self.grabs.retain(|g| *g != id);
        if self.keyboard_focus == Some(id) {
            self.keyboard_focus = None;
            // Focus returns to the next grabbing popup, or to the toplevel holding X focus.
            let next = self.grabs.last().copied().or_else(|| {
                self.windows.iter().find(|(_, w)| w.kind == Kind::Toplevel && w.x_focused).map(|(id, _)| *id)
            });
            if let Some(n) = next {
                self.keyboard_focus = Some(n);
                self.events.push_back(Event::KeyboardFocus { win: n, focused: true });
            }
        }
        if was_grab {
            if self.grabs.is_empty() {
                self.ungrab();
                self.cancel_internal(InternalTimer::GrabRetry);
            } else {
                self.grab_retries = 0;
                self.grab_top();
            }
        }
        self.dnd.window_destroyed(id);
    }

    pub fn exists(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }

    pub fn is_popup(&self, id: WindowId) -> bool {
        matches!(self.windows.get(&id).map(|w| w.kind), Some(Kind::Popup { .. }))
    }

    pub fn request_redraw(&mut self, id: WindowId) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.redraw = true;
        }
    }

    pub fn draw_skipped(&mut self, id: WindowId) {
        // Nothing was presented: allow the next Draw immediately instead of waiting for vblank.
        if let Some(w) = self.windows.get_mut(&id) {
            w.frame_pending = false;
        }
    }

    pub fn window_size(&self, id: WindowId) -> Option<(u32, u32, f32)> {
        self.windows.get(&id).map(|w| (w.width, w.height, self.scale))
    }

    pub fn window_state(&self, id: WindowId) -> WindowState {
        self.windows.get(&id).map(|w| w.state).unwrap_or_default()
    }

    pub fn raw_handles(&self, id: WindowId) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let w = self.windows.get(&id)?;
        let conn = NonNull::new(self.conn.get_raw_xcb_connection())?;
        let mut wh = XcbWindowHandle::new(NonZeroU32::new(w.xid)?);
        wh.visual_id = NonZeroU32::new(self.visual);
        Some((RawDisplayHandle::Xcb(XcbDisplayHandle::new(Some(conn), self.screen_num as i32)), RawWindowHandle::Xcb(wh)))
    }

    pub fn set_title(&self, id: WindowId, title: &str) {
        if let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) {
            self.set_title_props(w.xid, title);
        }
    }

    /// Resize a toplevel from the client side (fixed min = max size, so window managers keep it).
    pub fn request_size(&mut self, id: WindowId, w: u32, h: u32) {
        let Some(win) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return };
        let (pw, ph) = (self.phys(w.max(1)), self.phys(h.max(1)));
        let mut hints = x11rb::properties::WmSizeHints::new();
        hints.min_size = Some((pw as i32, ph as i32));
        hints.max_size = Some((pw as i32, ph as i32));
        let _ = hints.set_normal_hints(&self.conn, win.xid);
        let _ = self.conn.configure_window(win.xid, &ConfigureWindowAux::new().width(pw).height(ph));
        let _ = self.conn.flush();
    }

    pub fn set_min_size(&self, id: WindowId, w: u32, h: u32) {
        let Some(win) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return };
        let mut hints = x11rb::properties::WmSizeHints::new();
        hints.min_size = Some((self.phys(w.max(1)) as i32, self.phys(h.max(1)) as i32));
        let _ = hints.set_normal_hints(&self.conn, win.xid);
    }

    /// The visible window inside the surface: published as `_GTK_FRAME_EXTENTS` so window
    /// managers (Mutter, KWin) snap, tile and place by the visible frame, not the shadow.
    pub fn set_geometry(&self, id: WindowId, x: u32, y: u32, w: u32, h: u32) {
        let Some(win) = self.windows.get(&id) else { return };
        if win.kind != Kind::Toplevel {
            return;
        }
        let s = self.scale;
        let px = |v: u32| (v as f32 * s).round() as u32;
        let left = px(x);
        let top = px(y);
        let right = win.phys.0.saturating_sub(px(x + w));
        let bottom = win.phys.1.saturating_sub(px(y + h));
        if left == 0 && top == 0 && right == 0 && bottom == 0 {
            let _ = self.conn.delete_property(win.xid, self.atoms._GTK_FRAME_EXTENTS);
            let _ = self.conn.delete_property(win.xid, self.atoms._COMPTON_SHADOW);
        } else {
            let _ = self.conn.change_property32(PropMode::REPLACE, win.xid, self.atoms._GTK_FRAME_EXTENTS, AtomEnum::CARDINAL, &[left, right, top, bottom]);
            let _ = self.conn.change_property32(PropMode::REPLACE, win.xid, self.atoms._COMPTON_SHADOW, AtomEnum::CARDINAL, &[0]);
        }
        // Remembered for anchoring popups relative to the visible window.
        win.geometry.set(Some((x, y, w, h)));
    }

    fn send_root_message(&self, window: Window, ty: Atom, data: [u32; 5]) {
        let ev = ClientMessageEvent::new(32, window, ty, data);
        let _ = self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev);
    }

    fn moveresize(&self, id: WindowId, edge: Option<ResizeEdge>) {
        let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return };
        if self.wm_supported.contains(&self.atoms._NET_WM_MOVERESIZE) {
            let dir = match edge {
                None => MOVERESIZE_MOVE,
                Some(ResizeEdge::TopLeft) => 0,
                Some(ResizeEdge::Top) => 1,
                Some(ResizeEdge::TopRight) => 2,
                Some(ResizeEdge::Right) => 3,
                Some(ResizeEdge::BottomRight) => 4,
                Some(ResizeEdge::Bottom) => 5,
                Some(ResizeEdge::BottomLeft) => 6,
                Some(ResizeEdge::Left) => 7,
            };
            // The WM must be able to grab the pointer: release our implicit button grab first.
            self.ungrab();
            let button = if self.press_button == 0 { 1 } else { u32::from(self.press_button) };
            self.send_root_message(w.xid, self.atoms._NET_WM_MOVERESIZE, [self.press_root.0 as u32, self.press_root.1 as u32, dir, button, 1]);
            let _ = self.conn.flush();
        } else {
            let o = self.root_origin(w.xid);
            self.manual.set(Some(ManualOp {
                win: id,
                edge,
                start_root: self.press_root,
                start: (o.0, o.1, w.phys.0 as i32, w.phys.1 as i32),
            }));
        }
    }

    pub fn begin_move(&self, id: WindowId) {
        self.moveresize(id, None);
    }

    pub fn begin_resize(&self, id: WindowId, edge: ResizeEdge) {
        self.moveresize(id, Some(edge));
    }

    /// Continue a client-side move / resize at root position (x, y).
    fn manual_motion(&mut self, x: i32, y: i32) -> bool {
        let Some(op) = self.manual.get() else { return false };
        let Some(w) = self.windows.get(&op.win) else {
            self.manual.set(None);
            return false;
        };
        let (dx, dy) = (x - op.start_root.0, y - op.start_root.1);
        let (sx, sy, sw, sh) = op.start;
        let (minw, minh) = (self.phys(w.min_size.0.max(1)) as i32, self.phys(w.min_size.1.max(1)) as i32);
        let (mut nx, mut ny, mut nw, mut nh) = (sx, sy, sw, sh);
        match op.edge {
            None => {
                nx = sx + dx;
                ny = sy + dy;
            }
            Some(e) => {
                let (left, right, top, bottom) = match e {
                    ResizeEdge::Left => (true, false, false, false),
                    ResizeEdge::Right => (false, true, false, false),
                    ResizeEdge::Top => (false, false, true, false),
                    ResizeEdge::Bottom => (false, false, false, true),
                    ResizeEdge::TopLeft => (true, false, true, false),
                    ResizeEdge::TopRight => (false, true, true, false),
                    ResizeEdge::BottomLeft => (true, false, false, true),
                    ResizeEdge::BottomRight => (false, true, false, true),
                };
                if right {
                    nw = (sw + dx).max(minw);
                }
                if bottom {
                    nh = (sh + dy).max(minh);
                }
                if left {
                    nw = (sw - dx).max(minw);
                    nx = sx + sw - nw;
                }
                if top {
                    nh = (sh - dy).max(minh);
                    ny = sy + sh - nh;
                }
            }
        }
        let aux = ConfigureWindowAux::new().x(nx).y(ny).width(nw.max(1) as u32).height(nh.max(1) as u32);
        let _ = self.conn.configure_window(w.xid, &aux);
        true
    }

    pub fn minimize(&self, id: WindowId) {
        if let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) {
            // ICCCM: WM_CHANGE_STATE with IconicState.
            self.send_root_message(w.xid, self.atoms.WM_CHANGE_STATE, [3, 0, 0, 0, 0]);
        }
    }

    fn change_net_state(&self, id: WindowId, on: bool, a: Atom, b: Atom) {
        let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return };
        if !w.ever_mapped {
            // Before mapping, the client sets _NET_WM_STATE itself (EWMH).
            let mut st = w.net_state.clone();
            for atom in [a, b].into_iter().filter(|&x| x != NONE) {
                st.retain(|&x| x != atom);
                if on {
                    st.push(atom);
                }
            }
            let _ = self.conn.change_property32(PropMode::REPLACE, w.xid, self.atoms._NET_WM_STATE, AtomEnum::ATOM, &st);
            return;
        }
        self.send_root_message(w.xid, self.atoms._NET_WM_STATE, [u32::from(on), a, b, 1, 0]);
    }

    pub fn set_fullscreen(&self, id: WindowId, on: bool) {
        self.change_net_state(id, on, self.atoms._NET_WM_STATE_FULLSCREEN, NONE);
    }

    pub fn set_maximized(&self, id: WindowId, on: bool) {
        self.change_net_state(id, on, self.atoms._NET_WM_STATE_MAXIMIZED_VERT, self.atoms._NET_WM_STATE_MAXIMIZED_HORZ);
    }

    fn device_rects(&self, rects: &[(f32, f32, f32, f32)]) -> Vec<xproto::Rectangle> {
        let s = self.scale;
        rects
            .iter()
            .filter(|r| r.2 > 0.0 && r.3 > 0.0)
            .map(|&(x, y, w, h)| {
                let x0 = (x * s).round();
                let y0 = (y * s).round();
                let x1 = ((x + w) * s).round();
                let y1 = ((y + h) * s).round();
                xproto::Rectangle {
                    x: x0.clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    y: y0.clamp(i16::MIN as f32, i16::MAX as f32) as i16,
                    width: (x1 - x0).clamp(0.0, u16::MAX as f32) as u16,
                    height: (y1 - y0).clamp(0.0, u16::MAX as f32) as u16,
                }
            })
            .collect()
    }

    /// `_KDE_NET_WM_BLUR_BEHIND_REGION`: honoured by KWin and compositors that implement it.
    pub fn set_blur_region(&mut self, id: WindowId, rects: &[(f32, f32, f32, f32)]) {
        let Some(w) = self.windows.get(&id) else { return };
        let xid = w.xid;
        if rects.is_empty() {
            let _ = self.conn.delete_property(xid, self.atoms._KDE_NET_WM_BLUR_BEHIND_REGION);
        } else {
            let data: Vec<u32> = self
                .device_rects(rects)
                .iter()
                .flat_map(|r| [r.x as i32 as u32, r.y as i32 as u32, u32::from(r.width), u32::from(r.height)])
                .collect();
            if data.is_empty() {
                let _ = self.conn.delete_property(xid, self.atoms._KDE_NET_WM_BLUR_BEHIND_REGION);
            } else {
                let _ = self.conn.change_property32(PropMode::REPLACE, xid, self.atoms._KDE_NET_WM_BLUR_BEHIND_REGION, AtomEnum::CARDINAL, &data);
            }
        }
        if let Some(w) = self.windows.get_mut(&id) {
            w.blur = rects.to_vec();
        }
    }

    pub fn has_background_effect(&self) -> bool {
        self.blur_supported
    }

    pub fn set_input_region(&self, id: WindowId, rects: Option<&[(f32, f32, f32, f32)]>) {
        let Some(w) = self.windows.get(&id) else { return };
        if self.ext.shape {
            match rects {
                None => {
                    let _ = self.conn.shape_mask(shape::SO::SET, shape::SK::INPUT, w.xid, 0, 0, NONE);
                }
                Some(rs) => {
                    let r = self.device_rects(rs);
                    let _ = self.conn.shape_rectangles(shape::SO::SET, shape::SK::INPUT, xproto::ClipOrdering::UNSORTED, w.xid, 0, 0, &r);
                }
            }
        }
        // Remembered for outside-click detection of popups.
        *w.input_rects.borrow_mut() = rects.map(|r| r.to_vec());
    }

    pub fn activate(&mut self, id: WindowId) {
        let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return };
        let xid = w.xid;
        let current = self.windows.values().find(|w| w.kind == Kind::Toplevel && w.state.activated).map(|w| w.xid).unwrap_or(NONE);
        if !w.mapped {
            let _ = self.conn.map_window(xid);
        }
        self.send_root_message(xid, self.atoms._NET_ACTIVE_WINDOW, [1, self.last_time, current, 0, 0]);
    }

    pub fn set_parent_foreign(&mut self, id: WindowId, handle: &str) -> bool {
        let Some(hex) = handle.strip_prefix("x11:") else {
            log::info!("set_parent_foreign: {handle:?} is not an X11 handle");
            return false;
        };
        let hex = hex.trim_start_matches("0x");
        let Ok(parent) = u32::from_str_radix(hex, 16) else { return false };
        let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) else { return false };
        if parent == NONE {
            return false;
        }
        let _ = self.conn.change_property32(PropMode::REPLACE, w.xid, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[parent]);
        self.set_window_type(w.xid, self.atoms._NET_WM_WINDOW_TYPE_DIALOG);
        true
    }

    pub fn export_handle(&mut self, id: WindowId) {
        if let Some(w) = self.windows.get(&id).filter(|w| w.kind == Kind::Toplevel) {
            let handle = format!("x11:{:x}", w.xid);
            self.events.push_back(Event::WindowHandleExported { win: id, handle });
        }
    }

    fn push_configure(&mut self, id: WindowId) {
        let scale = self.scale;
        if let Some(w) = self.windows.get_mut(&id) {
            w.redraw = true;
            self.events.push_back(Event::Configure { win: id, width: w.width, height: w.height, scale, state: w.state });
        }
    }

    // ------------------------------------------------------------------ frames

    fn schedule_draws(&mut self) {
        let now = Instant::now();
        let mut draws = Vec::new();
        for (id, w) in self.windows.iter_mut() {
            if !w.redraw || !w.configured || !w.mapped {
                continue;
            }
            // Recover from a vblank notification that never arrived.
            if w.frame_pending && now.duration_since(w.frame_requested_at) > Duration::from_millis(250) {
                w.frame_pending = false;
            }
            if w.frame_pending {
                continue;
            }
            w.redraw = false;
            w.frame_pending = true;
            w.frame_requested_at = now;
            if let Some(v) = w.sync_pending.take() {
                w.sync_after_draw = Some(v);
            }
            draws.push(*id);
        }
        for id in draws {
            let present = self.windows.get(&id).map(|w| (w.xid, w.present_eid.is_some()));
            match present {
                Some((xid, true)) => {
                    // Notify at the next vblank: msc % 1 == 0 strictly after the current one.
                    let _ = self.conn.present_notify_msc(xid, 0, 0, 1, 0);
                }
                Some((_, false)) => {
                    let iv = self.frame_interval_for(id);
                    self.set_internal(InternalTimer::Frame(id), iv);
                }
                None => continue,
            }
            self.events.push_back(Event::Draw { win: id });
        }
    }

    /// After the app handled a batch of events: acknowledge WM sync requests for windows that
    /// drew, and answer XDND positions the app did not answer itself.
    fn after_deliver(&mut self) {
        for w in self.windows.values_mut() {
            if let (Some((hi, lo)), Some(c)) = (w.sync_after_draw.take(), w.sync_counter) {
                let _ = self.conn.sync_set_counter(c, sync::Int64 { hi, lo });
            }
        }
        self.dnd_flush_status();
        self.sel.check_timeouts(&mut self.events);
        self.sel.pump(&self.conn, &self.atoms, self.util_win);
        for done in self.sel.take_finished() {
            self.drop_data_arrived(done);
        }
        self.dnd_check_timeouts();
    }

    // ------------------------------------------------------------------ input

    fn load_cursor(&mut self, icon: CursorIcon) -> u32 {
        if let Some(&c) = self.cursors.get(&icon) {
            return c;
        }
        let names: &[&str] = match icon {
            CursorIcon::Default => &["default", "left_ptr"],
            CursorIcon::Pointer => &["pointer", "hand2", "hand1"],
            CursorIcon::Text => &["text", "xterm"],
            CursorIcon::Grab => &["grab", "openhand", "hand1"],
            CursorIcon::Grabbing => &["grabbing", "closedhand", "fleur"],
            CursorIcon::Copy => &["copy", "dnd-copy"],
            CursorIcon::Alias => &["alias", "dnd-link"],
            CursorIcon::NotAllowed => &["not-allowed", "crossed_circle", "forbidden"],
            CursorIcon::Move => &["move", "fleur", "dnd-move"],
            CursorIcon::EwResize => &["ew-resize", "sb_h_double_arrow", "h_double_arrow"],
            CursorIcon::NsResize => &["ns-resize", "sb_v_double_arrow", "v_double_arrow"],
            CursorIcon::NeswResize => &["nesw-resize", "fd_double_arrow", "bottom_left_corner"],
            CursorIcon::NwseResize => &["nwse-resize", "bd_double_arrow", "bottom_right_corner"],
            CursorIcon::ColResize => &["col-resize", "sb_h_double_arrow"],
            CursorIcon::RowResize => &["row-resize", "sb_v_double_arrow"],
            CursorIcon::Wait => &["wait", "watch"],
            CursorIcon::Progress => &["progress", "left_ptr_watch", "watch"],
            CursorIcon::ContextMenu => &["context-menu", "left_ptr"],
            CursorIcon::Crosshair => &["crosshair", "cross"],
        };
        let mut cursor = NONE;
        if let Some(h) = &self.cursor_handle {
            for n in names {
                if let Ok(c) = h.load_cursor(&self.conn, n)
                    && c != NONE {
                        cursor = c;
                        break;
                    }
            }
        }
        self.cursors.insert(icon, cursor);
        cursor
    }

    fn apply_cursor_to(&mut self, id: WindowId) {
        let icon = self.cursor;
        if self.windows.get(&id).is_none_or(|w| w.cursor == Some(icon)) {
            return;
        }
        let c = self.load_cursor(icon);
        if let Some(w) = self.windows.get_mut(&id) {
            w.cursor = Some(icon);
            let _ = self.conn.change_window_attributes(w.xid, &ChangeWindowAttributesAux::new().cursor(c));
        }
    }

    pub fn set_cursor(&mut self, icon: CursorIcon) {
        if self.cursor == icon {
            return;
        }
        self.cursor = icon;
        if let Some(id) = self.pointer_focus {
            self.apply_cursor_to(id);
        }
    }

    pub fn modifiers(&self) -> Modifiers {
        self.mods
    }

    pub fn pointer_position(&self) -> (Option<WindowId>, f32, f32) {
        (self.pointer_focus, self.pointer_pos.0, self.pointer_pos.1)
    }

    pub fn keyboard_focus(&self) -> Option<WindowId> {
        self.keyboard_focus
    }

    // ------------------------------------------------------------------ timers

    pub fn set_timer(&mut self, id: u64, after: Duration) {
        self.cancel_timer(id);
        let tok = self.loop_handle.insert_source(Timer::from_duration(after), move |_, _, b: &mut Backend| {
            b.timers.remove(&id);
            b.events.push_back(Event::Timer { id });
            TimeoutAction::Drop
        });
        if let Ok(t) = tok {
            self.timers.insert(id, t);
        }
    }

    pub fn cancel_timer(&mut self, id: u64) {
        if let Some(t) = self.timers.remove(&id) {
            self.loop_handle.remove(t);
        }
    }

    fn set_internal(&mut self, which: InternalTimer, after: Duration) {
        self.cancel_internal(which);
        let tok = self.loop_handle.insert_source(Timer::from_duration(after), move |_, _, b: &mut Backend| {
            b.internal_timers.remove(&which);
            b.internal_timer(which);
            TimeoutAction::Drop
        });
        if let Ok(t) = tok {
            self.internal_timers.insert(which, t);
        }
    }

    fn cancel_internal(&mut self, which: InternalTimer) {
        if let Some(t) = self.internal_timers.remove(&which) {
            self.loop_handle.remove(t);
        }
    }

    fn internal_timer(&mut self, which: InternalTimer) {
        match which {
            InternalTimer::ScrollStop => {
                if let Some(win) = self.scroll_stop_win.take()
                    && self.windows.contains_key(&win) {
                        let (x, y) = self.pointer_pos;
                        self.events.push_back(Event::Scroll { win, x, y, dx: 0.0, dy: 0.0, source: ScrollSource::Finger, stop: true, time: self.last_time });
                    }
            }
            InternalTimer::GrabRetry => self.grab_top(),
            InternalTimer::Frame(id) => {
                if let Some(w) = self.windows.get_mut(&id) {
                    w.frame_pending = false;
                }
            }
        }
    }

    // ------------------------------------------------------------------ clipboard

    pub fn set_clipboard(&mut self, data: Vec<(String, Vec<u8>)>) {
        let time = self.last_time;
        self.sel.set_clipboard(&self.conn, &self.atoms, self.util_win, time, data, &mut self.events);
    }

    pub fn clipboard_mimes(&self) -> Vec<String> {
        self.sel.clipboard_mimes()
    }

    pub fn request_clipboard(&mut self, mime: &str, request: u64) {
        let time = self.last_time;
        self.sel.request_clipboard(&self.conn, &self.atoms, self.util_win, time, mime, request, &mut self.events);
    }

    // ------------------------------------------------------------------ event processing

    fn drain(&mut self) {
        loop {
            match self.conn.poll_for_event() {
                Ok(Some(ev)) => self.handle_event(ev),
                Ok(None) => break,
                Err(e) => {
                    self.fatal = Some(format!("X11 connection lost: {e}"));
                    self.exit = true;
                    break;
                }
            }
        }
    }

    fn win_of(&self, xid: Window) -> Option<WindowId> {
        self.by_xid.get(&xid).copied()
    }

    fn handle_event(&mut self, ev: XEvent) {
        match ev {
            XEvent::Expose(e) => {
                if e.count == 0
                    && let Some(w) = self.win_of(e.window).and_then(|id| self.windows.get_mut(&id)) {
                        w.redraw = true;
                    }
            }
            XEvent::ConfigureNotify(e) => self.on_configure(e),
            XEvent::MapNotify(e) => {
                if let Some(id) = self.win_of(e.window) {
                    let first = self.windows.get(&id).is_some_and(|w| !w.ever_mapped);
                    if let Some(w) = self.windows.get_mut(&id) {
                        w.mapped = true;
                        w.ever_mapped = true;
                        w.redraw = true;
                        w.frame_pending = false;
                    }
                    if first && self.windows.get(&id).is_some_and(|w| w.kind == Kind::Toplevel) {
                        self.startup_complete();
                    }
                }
            }
            XEvent::UnmapNotify(e) => {
                if let Some(w) = self.win_of(e.window).and_then(|id| self.windows.get_mut(&id)) {
                    w.mapped = false;
                }
            }
            XEvent::PropertyNotify(e) => self.on_property(e),
            XEvent::ClientMessage(e) => self.on_client_message(e),
            XEvent::FocusIn(e) => self.on_focus(e.event, e.mode, e.detail, true),
            XEvent::FocusOut(e) => self.on_focus(e.event, e.mode, e.detail, false),
            XEvent::KeyPress(e) => self.on_key(e.event, e.detail, e.time, true),
            XEvent::KeyRelease(e) => self.on_key(e.event, e.detail, e.time, false),
            XEvent::ButtonPress(e) => self.on_core_button(e, true),
            XEvent::ButtonRelease(e) => self.on_core_button(e, false),
            XEvent::MotionNotify(e) => {
                self.last_time = e.time;
                self.on_motion(e.event, f64::from(e.event_x), f64::from(e.event_y), i32::from(e.root_x), i32::from(e.root_y), e.time);
            }
            XEvent::EnterNotify(e) => {
                self.last_time = e.time;
                self.on_enter(e.event, f64::from(e.event_x), f64::from(e.event_y), None);
            }
            XEvent::LeaveNotify(e) => {
                self.last_time = e.time;
                if e.detail != xproto::NotifyDetail::INFERIOR {
                    self.on_leave(e.event);
                }
            }
            XEvent::XinputMotion(e) => self.on_xi_motion(e),
            XEvent::XinputButtonPress(e) => self.on_xi_button(e, true),
            XEvent::XinputButtonRelease(e) => self.on_xi_button(e, false),
            XEvent::XinputEnter(e) => {
                self.last_time = e.time;
                self.on_enter(e.event, fp1616(e.event_x), fp1616(e.event_y), Some(e.sourceid));
            }
            XEvent::XinputLeave(e) => {
                self.last_time = e.time;
                if e.detail != xinput::NotifyDetail::INFERIOR {
                    self.on_leave(e.event);
                }
            }
            XEvent::XinputDeviceChanged(e) => {
                if let Some(xi) = &mut self.xi2 {
                    xi.device_changed(&self.conn, e.sourceid, &e.classes);
                }
            }
            XEvent::XinputHierarchy(_) => {
                if let Some(xi) = &mut self.xi2 {
                    xi.refresh(&self.conn);
                }
            }
            XEvent::XkbStateNotify(e) => {
                if let Some(k) = &mut self.kbd {
                    k.update_mask(
                        u32::from(u16::from(e.base_mods)),
                        u32::from(u16::from(e.latched_mods)),
                        u32::from(u16::from(e.locked_mods)),
                        i32::from(e.base_group),
                        i32::from(e.latched_group),
                        i32::from(u8::from(e.locked_group)),
                    );
                    let m = k.modifiers();
                    if m != self.mods {
                        self.mods = m;
                        self.events.push_back(Event::ModifiersChanged(m));
                    }
                }
            }
            XEvent::XkbNewKeyboardNotify(_) | XEvent::XkbMapNotify(_) => {
                if let Some(k) = &mut self.kbd {
                    k.reload(&self.conn);
                }
            }
            XEvent::PresentCompleteNotify(e) => {
                if let Some(w) = self.win_of(e.window).and_then(|id| self.windows.get_mut(&id)) {
                    w.frame_pending = false;
                }
            }
            XEvent::RandrScreenChangeNotify(_) | XEvent::RandrNotify(_) => {
                self.refresh_monitors();
                self.events.push_back(Event::OutputsChanged);
            }
            XEvent::SelectionRequest(e) => {
                let dnd_data = self.dnd.source_data();
                self.sel.on_request(&self.conn, &self.atoms, e, dnd_data);
            }
            XEvent::SelectionNotify(e) => {
                if let Some(done) = self.sel.on_notify(&self.conn, &self.atoms, self.util_win, e, &mut self.events) {
                    self.drop_data_arrived(done);
                }
            }
            XEvent::SelectionClear(e) => self.sel.on_clear(&self.atoms, e, &mut self.events),
            XEvent::XfixesSelectionNotify(e) => {
                if e.selection == self.cm_atom {
                    self.refresh_compositing();
                    self.events.push_back(Event::OutputsChanged);
                } else {
                    let time = self.last_time;
                    self.sel.on_owner_change(&self.conn, &self.atoms, self.util_win, e.selection, e.owner, time, &mut self.events);
                }
            }
            XEvent::Error(e) => log::debug!("x11 error: {e:?}"),
            _ => {}
        }
    }

    fn on_configure(&mut self, e: xproto::ConfigureNotifyEvent) {
        let Some(id) = self.win_of(e.window) else { return };
        let (lw, lh) = (self.logical(u32::from(e.width)), self.logical(u32::from(e.height)));
        let Some(w) = self.windows.get_mut(&id) else { return };
        if !matches!(w.kind, Kind::Toplevel) && !e.override_redirect {
            return;
        }
        if matches!(w.kind, Kind::Popup { .. } | Kind::Icon { .. }) {
            w.root_pos = (i32::from(e.x), i32::from(e.y));
        }
        let phys = (u32::from(e.width), u32::from(e.height));
        let changed = phys != w.phys;
        w.phys = phys;
        if changed {
            w.width = lw;
            w.height = lh;
        }
        if changed || w.sync_pending.is_some() {
            self.push_configure(id);
        }
    }

    fn on_property(&mut self, e: xproto::PropertyNotifyEvent) {
        if e.time != CURRENT_TIME {
            self.last_time = e.time;
        }
        let a = &self.atoms;
        if e.window == self.root {
            if e.atom == a._NET_ACTIVE_WINDOW {
                self.refresh_active_window();
            } else if e.atom == u32::from(AtomEnum::RESOURCE_MANAGER) {
                self.reload_resources();
            } else if e.atom == a._NET_SUPPORTED || e.atom == a._NET_SUPPORTING_WM_CHECK {
                self.refresh_wm();
            } else if e.atom == a._KDE_NET_WM_BLUR_BEHIND_REGION {
                let before = self.blur_supported;
                self.refresh_blur_support();
                if before != self.blur_supported {
                    self.events.push_back(Event::OutputsChanged);
                }
            }
            return;
        }
        if self.sel.on_property(&self.conn, &self.atoms, self.util_win, &e, &mut self.events) {
            // A selection transfer chunk; finished drop transfers are collected here.
            for done in self.sel.take_finished() {
                self.drop_data_arrived(done);
            }
            return;
        }
        let Some(id) = self.win_of(e.window) else { return };
        if e.atom == a._NET_WM_STATE {
            let st = self.get_prop32(e.window, a._NET_WM_STATE, AtomEnum::ATOM).unwrap_or_default();
            let (vert, horz, full) = (a._NET_WM_STATE_MAXIMIZED_VERT, a._NET_WM_STATE_MAXIMIZED_HORZ, a._NET_WM_STATE_FULLSCREEN);
            if let Some(w) = self.windows.get_mut(&id) {
                let mv = st.contains(&vert);
                let mh = st.contains(&horz);
                let ns = WindowState {
                    activated: w.state.activated,
                    fullscreen: st.contains(&full),
                    maximized: mv && mh,
                    resizing: false,
                    tiled: mv != mh,
                };
                w.net_state = st;
                let changed = ns != w.state;
                w.state = ns;
                if changed && w.configured {
                    self.push_configure(id);
                }
            }
            self.update_activated(id);
        }
    }

    fn reload_resources(&mut self) {
        if self.scale_forced {
            return;
        }
        let db = x11rb::resource_manager::new_from_default(&self.conn).ok();
        let s = self.read_scale(db.as_ref());
        if let Some(db) = &db
            && let Some(h) = x11rb::cursor::Handle::new(&self.conn, self.screen_num, db).ok().and_then(|c| c.reply().ok()) {
                self.cursor_handle = Some(h);
                self.cursors.clear();
                for w in self.windows.values_mut() {
                    w.cursor = None;
                }
                if let Some(id) = self.pointer_focus {
                    self.apply_cursor_to(id);
                }
            }
        if (s - self.scale).abs() > 1e-4 {
            self.scale = s;
            let ids: Vec<WindowId> = self.windows.keys().copied().collect();
            for id in ids {
                let (lw, lh) = self.windows.get(&id).map(|w| (self.logical(w.phys.0), self.logical(w.phys.1))).unwrap_or((1, 1));
                if let Some(w) = self.windows.get_mut(&id) {
                    w.width = lw;
                    w.height = lh;
                }
                self.push_configure(id);
            }
            self.events.push_back(Event::OutputsChanged);
        }
    }

    fn on_client_message(&mut self, e: ClientMessageEvent) {
        let a = &self.atoms;
        let d = e.data.as_data32();
        if e.type_ == a.WM_PROTOCOLS {
            let proto = d[0];
            if proto == a.WM_DELETE_WINDOW {
                if let Some(id) = self.win_of(e.window) {
                    self.events.push_back(Event::CloseRequested { win: id });
                }
            } else if proto == a._NET_WM_PING {
                let mut reply = e;
                reply.window = self.root;
                let _ = self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, reply);
            } else if proto == a._NET_WM_SYNC_REQUEST
                && let Some(w) = self.win_of(e.window).and_then(|id| self.windows.get_mut(&id)) {
                    w.sync_pending = Some((d[3] as i32, d[2]));
                    w.redraw = true;
                }
            return;
        }
        if self.dnd_client_message(&e) {
        }
    }

    fn on_focus(&mut self, xid: Window, mode: xproto::NotifyMode, detail: xproto::NotifyDetail, focused: bool) {
        // Grab-induced focus changes belong to our popups' keyboard grabs.
        if mode == xproto::NotifyMode::GRAB || mode == xproto::NotifyMode::UNGRAB {
            return;
        }
        // NotifyPointer: focus follows the pointer into us (PointerRoot focus without a WM);
        // the window does receive the keys then, so it counts as focus.
        if detail == xproto::NotifyDetail::INFERIOR {
            return;
        }
        let Some(id) = self.win_of(xid) else { return };
        if self.windows.get(&id).is_none_or(|w| w.kind != Kind::Toplevel) {
            return;
        }
        if let Some(w) = self.windows.get_mut(&id) {
            w.x_focused = focused;
        }
        if !focused {
            self.keys_down.clear();
        }
        if !self.grabs.is_empty() {
            self.update_activated(id);
            return;
        }
        if focused && self.keyboard_focus != Some(id) {
            if let Some(old) = self.keyboard_focus {
                self.events.push_back(Event::KeyboardFocus { win: old, focused: false });
            }
            self.keyboard_focus = Some(id);
            self.events.push_back(Event::KeyboardFocus { win: id, focused: true });
        } else if !focused && self.keyboard_focus == Some(id) {
            self.keyboard_focus = None;
            self.events.push_back(Event::KeyboardFocus { win: id, focused: false });
        }
        self.update_activated(id);
        if !self.sel.has_xfixes_tracking(self.ext.xfixes) && focused {
            let time = self.last_time;
            self.sel.refresh_targets(&self.conn, &self.atoms, self.util_win, time);
        }
    }

    fn on_key(&mut self, _xid: Window, keycode: u8, time: u32, pressed: bool) {
        self.last_time = time;
        if pressed && self.dnd.dragging() && keycode_is_escape(self.kbd.as_mut(), keycode) {
            self.drag_cancel();
            return;
        }
        let Some(k) = &mut self.kbd else { return };
        let repeat = if pressed { !self.keys_down.insert(keycode) && k.repeats(keycode) } else {
            self.keys_down.remove(&keycode);
            false
        };
        let r = k.key(keycode, pressed);
        self.events.push_back(Event::Key { win: self.keyboard_focus, key: r.key, text: r.text, pressed, repeat, mods: self.mods });
    }

    fn map_button(b: u32) -> MouseButton {
        match b {
            1 => MouseButton::Left,
            2 => MouseButton::Middle,
            3 => MouseButton::Right,
            8 => MouseButton::Back,
            9 => MouseButton::Forward,
            o => MouseButton::Other(o),
        }
    }

    /// Whether a point (device px, relative to `id`) is inside the window and its input region.
    fn inside(&self, id: WindowId, x: f64, y: f64) -> bool {
        let Some(w) = self.windows.get(&id) else { return false };
        if x < 0.0 || y < 0.0 || x >= f64::from(w.phys.0) || y >= f64::from(w.phys.1) {
            return false;
        }
        match &*w.input_rects.borrow() {
            None => true,
            Some(rs) => {
                let (lx, ly) = ((x / f64::from(self.scale)) as f32, (y / f64::from(self.scale)) as f32);
                rs.iter().any(|&(rx, ry, rw, rh)| lx >= rx && ly >= ry && lx < rx + rw && ly < ry + rh)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_button(&mut self, xid: Window, x: f64, y: f64, root: (i32, i32), button: u32, pressed: bool, time: u32) {
        self.last_time = time;
        if self.dnd.dragging() {
            if !pressed && button == 1 {
                self.drag_release(time);
            }
            return;
        }
        if self.manual.get().is_some() && !pressed {
            self.manual.set(None);
            return;
        }
        let Some(win) = self.win_of(xid) else {
            if pressed && !self.grabs.is_empty() {
                self.dismiss_popups();
            }
            return;
        };
        if !self.inside(win, x, y) {
            // Under a popup grab, presses outside every window of ours are reported to the
            // grabbing popup with outside coordinates.
            if pressed && self.grabs.contains(&win) {
                self.dismiss_popups();
            }
            return;
        }
        let s = f64::from(self.scale);
        let (lx, ly) = ((x / s) as f32, (y / s) as f32);
        if self.pointer_focus != Some(win) {
            // Crossing events can be missing after grabs (drags, popups) ended.
            if let Some(old) = self.pointer_focus {
                self.events.push_back(Event::PointerLeave { win: old });
            }
            self.pointer_focus = Some(win);
            self.apply_cursor_to(win);
            self.events.push_back(Event::PointerEnter { win, x: lx, y: ly });
        }
        if (4..=7).contains(&button) {
            if pressed {
                let (dx, dy) = match button {
                    4 => (0.0, -WHEEL_STEP_PX),
                    5 => (0.0, WHEEL_STEP_PX),
                    6 => (-WHEEL_STEP_PX, 0.0),
                    _ => (WHEEL_STEP_PX, 0.0),
                };
                self.events.push_back(Event::Scroll { win, x: lx, y: ly, dx, dy, source: ScrollSource::Wheel, stop: false, time });
            }
            return;
        }
        if pressed {
            self.press_root = root;
            self.press_button = button.min(255) as u8;
            // Without a window manager nobody assigns keyboard focus: take it on click.
            if self.wm_name.is_empty() && self.wm_supported.is_empty() && self.windows.get(&win).is_some_and(|w| w.kind == Kind::Toplevel) {
                let _ = self.conn.set_input_focus(xproto::InputFocus::POINTER_ROOT, xid, time);
            }
        }
        self.pointer_pos = (lx, ly);
        self.events.push_back(Event::PointerButton { win, x: lx, y: ly, button: Self::map_button(button), pressed, time });
    }

    fn on_core_button(&mut self, e: xproto::ButtonPressEvent, pressed: bool) {
        self.on_button(e.event, f64::from(e.event_x), f64::from(e.event_y), (i32::from(e.root_x), i32::from(e.root_y)), u32::from(e.detail), pressed, e.time);
    }

    fn on_xi_button(&mut self, e: xinput::ButtonPressEvent, pressed: bool) {
        // Wheel presses emulated from smooth-scroll valuators are already handled as motion.
        if (4..=7).contains(&e.detail) && (u32::from(e.flags) & u32::from(xinput::PointerEventFlags::POINTER_EMULATED)) != 0
            && self.xi2.as_ref().is_some_and(|xi| xi.has_scroll_device(e.sourceid)) {
                self.last_time = e.time;
                return;
            }
        let root = (fp1616(e.root_x) as i32, fp1616(e.root_y) as i32);
        self.on_button(e.event, fp1616(e.event_x), fp1616(e.event_y), root, e.detail, pressed, e.time);
    }

    fn on_motion(&mut self, xid: Window, x: f64, y: f64, rx: i32, ry: i32, time: u32) {
        if self.dnd.dragging() {
            self.drag_motion(rx, ry, time);
            return;
        }
        if self.manual_motion(rx, ry) {
            return;
        }
        let Some(win) = self.win_of(xid) else { return };
        if !self.inside(win, x, y) {
            if self.pointer_focus == Some(win) && self.grabs.contains(&win) {
                self.pointer_focus = None;
                self.events.push_back(Event::PointerLeave { win });
            }
            return;
        }
        let s = f64::from(self.scale);
        let (lx, ly) = ((x / s) as f32, (y / s) as f32);
        if self.pointer_focus != Some(win) {
            if let Some(old) = self.pointer_focus {
                self.events.push_back(Event::PointerLeave { win: old });
            }
            self.pointer_focus = Some(win);
            self.pointer_pos = (lx, ly);
            self.apply_cursor_to(win);
            self.events.push_back(Event::PointerEnter { win, x: lx, y: ly });
            return;
        }
        if (lx, ly) == self.pointer_pos {
            return;
        }
        self.pointer_pos = (lx, ly);
        self.events.push_back(Event::PointerMotion { win, x: lx, y: ly, time });
    }

    fn on_xi_motion(&mut self, e: xinput::MotionEvent) {
        self.last_time = e.time;
        let (x, y) = (fp1616(e.event_x), fp1616(e.event_y));
        let (rx, ry) = (fp1616(e.root_x) as i32, fp1616(e.root_y) as i32);
        let delta = self.xi2.as_mut().and_then(|xi| xi.scroll(e.sourceid, &e.valuator_mask, &e.axisvalues));
        if let Some(d) = delta {
            if self.dnd.dragging() || self.manual.get().is_some() {
                return;
            }
            let Some(win) = self.win_of(e.event) else { return };
            if !self.inside(win, x, y) {
                return;
            }
            let s = f64::from(self.scale);
            let (lx, ly) = ((x / s) as f32, (y / s) as f32);
            let (source, unit) = if d.touchpad { (ScrollSource::Finger, TOUCHPAD_UNIT_PX) } else { (ScrollSource::Wheel, WHEEL_STEP_PX) };
            self.events.push_back(Event::Scroll { win, x: lx, y: ly, dx: d.dx as f32 * unit, dy: d.dy as f32 * unit, source, stop: false, time: e.time });
            if d.touchpad {
                self.scroll_stop_win = Some(win);
                self.set_internal(InternalTimer::ScrollStop, SCROLL_STOP_AFTER);
            }
            // A scroll-only motion event carries no pointer movement.
            if (lx, ly) == self.pointer_pos {
                return;
            }
        }
        self.on_motion(e.event, x, y, rx, ry, e.time);
    }

    fn on_enter(&mut self, xid: Window, x: f64, y: f64, sourceid: Option<u16>) {
        if let (Some(xi), Some(src)) = (&mut self.xi2, sourceid) {
            xi.reset_scroll(&self.conn, src);
        }
        if self.dnd.dragging() {
            return;
        }
        let Some(win) = self.win_of(xid) else { return };
        if matches!(self.windows.get(&win).map(|w| w.kind), Some(Kind::Icon { .. })) || !self.inside(win, x, y) {
            return;
        }
        let s = f64::from(self.scale);
        let (lx, ly) = ((x / s) as f32, (y / s) as f32);
        if self.pointer_focus == Some(win) {
            return;
        }
        if let Some(old) = self.pointer_focus {
            self.events.push_back(Event::PointerLeave { win: old });
        }
        self.pointer_focus = Some(win);
        self.pointer_pos = (lx, ly);
        self.apply_cursor_to(win);
        self.events.push_back(Event::PointerEnter { win, x: lx, y: ly });
    }

    fn on_leave(&mut self, xid: Window) {
        let Some(win) = self.win_of(xid) else { return };
        if self.pointer_focus == Some(win) {
            self.pointer_focus = None;
            self.events.push_back(Event::PointerLeave { win });
        }
    }

    // ------------------------------------------------------------------ startup notification

    /// Tell the launcher the application started (freedesktop startup-notification "remove").
    fn startup_complete(&mut self) {
        let Some(id) = self.startup_id.take() else { return };
        let mut msg = String::from("remove: ID=\"");
        for c in id.chars() {
            if c == '"' || c == '\\' {
                msg.push('\\');
            }
            msg.push(c);
        }
        msg.push('"');
        let mut bytes = msg.into_bytes();
        bytes.push(0);
        let mut first = true;
        for chunk in bytes.chunks(20) {
            let mut data = [0u8; 20];
            data[..chunk.len()].copy_from_slice(chunk);
            let ty = if first { self.atoms._NET_STARTUP_INFO_BEGIN } else { self.atoms._NET_STARTUP_INFO };
            first = false;
            let ev = ClientMessageEvent::new(8, self.util_win, ty, data);
            let _ = self.conn.send_event(false, self.root, EventMask::PROPERTY_CHANGE, ev);
        }
    }

    /// Before exiting: hand the clipboard to a clipboard manager so it survives us.
    fn shutdown(&mut self) {
        let time = self.last_time;
        if self.sel.begin_save(&self.conn, &self.atoms, self.util_win, time) {
            let deadline = Instant::now() + Duration::from_millis(1500);
            while Instant::now() < deadline && self.sel.saving() {
                let _ = self.conn.flush();
                match self.conn.poll_for_event() {
                    Ok(Some(ev)) => self.handle_event(ev),
                    Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                    Err(_) => break,
                }
            }
        }
        for (_, w) in self.windows.drain() {
            let _ = self.conn.destroy_window(w.xid);
        }
        let _ = self.conn.destroy_window(self.util_win);
        let _ = self.conn.flush();
    }
}

fn keycode_is_escape(kbd: Option<&mut Keyboard>, keycode: u8) -> bool {
    kbd.is_some_and(|k| matches!(k.key(keycode, false).key, crate::Key::Escape))
}

fn hostname() -> Option<String> {
    let h = std::fs::read_to_string("/proc/sys/kernel/hostname").ok()?;
    let h = h.trim();
    (!h.is_empty()).then(|| h.to_string())
}
