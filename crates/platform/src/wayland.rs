//! The Wayland backend of [`Platform`](crate::Platform).

use crate::facade::{Backend as Facade, Platform};
use crate::keys::{Key, Modifiers};
use crate::{
    App, Capabilities, CursorIcon, DndActions, Event, Gravity, MouseButton, PopupPlacement, ResizeEdge, ScrollSource, Waker,
    WindowId, WindowOptions, WindowState, INTERNAL_MIME,
};
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, LoopHandle, RegistrationToken};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle, WaylandDisplayHandle, WaylandWindowHandle};
use smithay_client_toolkit::{
    activation::{ActivationHandler, ActivationState, RequestData},
    background_effect::{BackgroundEffectHandler, BackgroundEffectState},
    compositor::{CompositorHandler, CompositorState, FrameCallbackData},
    data_device_manager::{
        data_device::{DataDevice, DataDeviceHandler},
        data_offer::{DataOfferHandler, DragOffer},
        data_source::{CopyPasteSource, DataSourceHandler, DragSource},
        DataDeviceManagerState, WritePipe,
    },
    delegate_registry,
    globals::GlobalData,
    output::{OutputHandler, OutputState},
    reexports::calloop_wayland_source::WaylandSource,
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers as SctkMods, RawModifiers},
        pointer::{CursorIcon as SctkCursor, PointerEvent, PointerEventKind, PointerHandler, ThemeSpec, ThemedPointer},
        Capability, SeatHandler, SeatState,
    },
    shell::{
        xdg::{
            popup::{Popup, PopupConfigure, PopupHandler},
            window::{DecorationMode, Window, WindowConfigure, WindowDecorations, WindowHandler},
            XdgPositioner, XdgShell, XdgSurface,
        },
        WaylandSurface,
    },
    shm::{Shm, ShmHandler},
};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::ptr::NonNull;
use std::time::{Duration, Instant};
use wayland_client::{
    globals::{registry_queue_init, GlobalList},
    protocol::{
        wl_data_device::WlDataDevice, wl_data_device_manager::DndAction, wl_data_source::WlDataSource,
        wl_keyboard::WlKeyboard, wl_output, wl_pointer, wl_pointer::WlPointer, wl_seat::WlSeat, wl_surface::WlSurface,
    },
    backend::ObjectId,
    Connection, Proxy, QueueHandle,
};
use wayland_protocols::ext::background_effect::v1::client::{
    ext_background_effect_manager_v1, ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::viewporter::client::{wp_viewport::WpViewport, wp_viewporter::WpViewporter};
use wayland_protocols::xdg::foreign::zv2::client::{
    zxdg_exported_v2::{self, ZxdgExportedV2},
    zxdg_exporter_v2::ZxdgExporterV2,
    zxdg_imported_v2::ZxdgImportedV2,
    zxdg_importer_v2::ZxdgImporterV2,
};
use wayland_protocols::xdg::shell::client::{xdg_positioner, xdg_toplevel};
use wayland_protocols::xdg::toplevel_icon::v1::client::{
    xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, xdg_toplevel_icon_v1::XdgToplevelIconV1,
};
use wayland_protocols_plasma::blur::client::{
    org_kde_kwin_blur::OrgKdeKwinBlur, org_kde_kwin_blur_manager::OrgKdeKwinBlurManager,
};

enum WinKind {
    Toplevel(Window),
    Popup(Popup),
    Icon,
}

struct Win {
    kind: WinKind,
    surface: WlSurface,
    width: u32,
    height: u32,
    req_w: u32,
    req_h: u32,
    scale: f32,
    int_scale: i32,
    frac: Option<WpFractionalScaleV1>,
    viewport: Option<WpViewport>,
    configured: bool,
    frame_pending: bool,
    frame_requested_at: Instant,
    redraw: bool,
    state: WindowState,
    bg_effect: Option<ExtBackgroundEffectSurfaceV1>,
    kde_blur: Option<OrgKdeKwinBlur>,
    /// Shadow margin around popup content (logical px).
    margin: u32,
    /// The compositor insisted on server-side decorations for this toplevel.
    server_decorated: bool,
    exported: Option<ZxdgExportedV2>,
    export_handle: Option<String>,
    imported_parent: Option<ZxdgImportedV2>,
}

/// Messages from helper threads to the loop.
enum Internal {
    DropRead { win: WindowId, mime: String, data: Vec<u8> },
    ClipboardRead { mime: String, data: Vec<u8>, request: u64 },
}

pub(crate) struct Backend {
    conn: Connection,
    qh: QueueHandle<Backend>,
    loop_handle: LoopHandle<'static, Backend>,
    waker: Waker,

    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor: CompositorState,
    xdg: XdgShell,
    ddm: Option<DataDeviceManagerState>,
    shm: Option<Shm>,
    bg_effect: BackgroundEffectState,
    kde_blur: Option<OrgKdeKwinBlurManager>,
    viewporter: Option<WpViewporter>,
    frac_mgr: Option<WpFractionalScaleManagerV1>,
    activation: Option<ActivationState>,
    icon_mgr: Option<XdgToplevelIconManagerV1>,
    exporter: Option<ZxdgExporterV2>,
    importer: Option<ZxdgImporterV2>,
    has_cursor_shape: bool,
    has_decoration_manager: bool,
    /// Token from `XDG_ACTIVATION_TOKEN`, used to activate the first toplevel once mapped.
    startup_token: Option<String>,

    seat: Option<WlSeat>,
    keyboard: Option<WlKeyboard>,
    /// Pointer with cursor support: cursor-shape-v1 when available, else the Xcursor theme.
    themed_pointer: Option<ThemedPointer>,
    /// Pointer without cursor support (only when wl_shm is missing).
    pointer: Option<WlPointer>,
    data_device: Option<DataDevice>,

    windows: HashMap<WindowId, Win>,
    by_surface: HashMap<ObjectId, WindowId>,
    next_id: WindowId,
    pub(crate) events: VecDeque<Event>,

    pointer_focus: Option<WindowId>,
    pointer_pos: (f32, f32),
    button_serial: u32,
    input_serial: u32,
    cursor: CursorIcon,
    keyboard_focus: Option<WindowId>,
    mods: Modifiers,
    server_repeat: bool,

    drag_source: Option<DragSource>,
    drag_data: Vec<(String, Vec<u8>)>,
    drag_action: DndActions,
    copy_source: Option<CopyPasteSource>,
    copy_data: Vec<(String, Vec<u8>)>,
    dnd_win: Option<WindowId>,
    dnd_offer_serial: u32,
    dnd_accept: Option<(String, DndActions, DndActions)>,

    timers: HashMap<u64, RegistrationToken>,
    exit: bool,
}

/// Connect to the compositor named by the environment.
pub(crate) fn connect() -> Result<Connection, String> {
    Connection::connect_to_env().map_err(|e| format!("cannot connect to Wayland: {e}"))
}

fn has_global(globals: &GlobalList, interface: &str) -> bool {
    globals.contents().with_list(|list| list.iter().any(|g| g.interface == interface))
}

fn wl(p: &mut Platform) -> &mut Backend {
    match &mut p.backend {
        Facade::Wayland(b) => b,
        #[allow(unreachable_patterns)]
        _ => unreachable!("wayland::run drives a Wayland platform"),
    }
}

/// Read and clear a startup token variable so child processes do not inherit a used token.
pub(crate) fn take_env(name: &str) -> Option<String> {
    let v = std::env::var(name).ok().filter(|v| !v.is_empty());
    if v.is_some() {
        // SAFETY: called from `Platform::run` before the application is initialised and before
        // the platform spawns any thread; nothing else reads the environment concurrently.
        unsafe { std::env::remove_var(name) };
    }
    v
}

/// Run the application on an established Wayland connection.
pub(crate) fn run<A: App>(conn: Connection, init: impl FnOnce(&mut Platform) -> Result<A, String>) -> Result<(), String> {
    let (globals, queue) = registry_queue_init::<Backend>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let mut event_loop: EventLoop<'static, Backend> = EventLoop::try_new().map_err(|e| e.to_string())?;
    let loop_handle = event_loop.handle();
    WaylandSource::new(conn.clone(), queue).insert(loop_handle.clone()).map_err(|e| e.to_string())?;

    let (tx, rx) = calloop::channel::channel::<Box<dyn std::any::Any + Send>>();
    loop_handle
        .insert_source(rx, |ev, _, p: &mut Backend| {
            if let calloop::channel::Event::Msg(m) = ev {
                match m.downcast::<Internal>() {
                    Ok(i) => p.handle_internal(*i),
                    Err(m) => p.events.push_back(Event::User(m)),
                }
            }
        })
        .map_err(|e| e.to_string())?;

    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base: {e}"))?;
    let ddm = DataDeviceManagerState::bind(&globals, &qh).ok();
    let shm = Shm::bind(&globals, &qh).ok();
    let bg_effect = BackgroundEffectState::new(&globals, &qh);
    let kde_blur: Option<OrgKdeKwinBlurManager> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let viewporter: Option<WpViewporter> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let frac_mgr: Option<WpFractionalScaleManagerV1> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let activation = ActivationState::bind(&globals, &qh).ok();
    let icon_mgr: Option<XdgToplevelIconManagerV1> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let exporter: Option<ZxdgExporterV2> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let importer: Option<ZxdgImporterV2> = globals.bind(&qh, 1..=1, GlobalData).ok();
    let has_cursor_shape = has_global(&globals, "wp_cursor_shape_manager_v1");
    let has_decoration_manager = has_global(&globals, "zxdg_decoration_manager_v1");
    log::info!(
        "wayland: data-device={} cursor-shape={} fractional-scale={} viewporter={} background-effect={} kde-blur={} \
         xdg-decoration={} activation={} toplevel-icon={} xdg-foreign={}",
        ddm.is_some(),
        has_cursor_shape,
        frac_mgr.is_some(),
        viewporter.is_some(),
        bg_effect.ext_background_effect_manager_v1().is_ok(),
        kde_blur.is_some(),
        has_decoration_manager,
        activation.is_some(),
        icon_mgr.is_some(),
        exporter.is_some() && importer.is_some(),
    );
    let startup_token = take_env("XDG_ACTIVATION_TOKEN");
    // An X11 startup id is meaningless to a Wayland compositor but must not leak to children.
    let x11_startup_id = take_env("DESKTOP_STARTUP_ID");
    let startup_token = startup_token.or(x11_startup_id.filter(|_| activation.is_some()));

    let b = Backend {
        conn,
        qh: qh.clone(),
        loop_handle,
        waker: Waker { tx },
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor,
        xdg,
        ddm,
        shm,
        bg_effect,
        kde_blur,
        viewporter,
        frac_mgr,
        activation,
        icon_mgr,
        exporter,
        importer,
        has_cursor_shape,
        has_decoration_manager,
        startup_token,
        seat: None,
        keyboard: None,
        themed_pointer: None,
        pointer: None,
        data_device: None,
        windows: HashMap::new(),
        by_surface: HashMap::new(),
        next_id: 1,
        events: VecDeque::new(),
        pointer_focus: None,
        pointer_pos: (0.0, 0.0),
        button_serial: 0,
        input_serial: 0,
        cursor: CursorIcon::Default,
        keyboard_focus: None,
        mods: Modifiers::default(),
        server_repeat: false,
        drag_source: None,
        drag_data: Vec::new(),
        drag_action: DndActions::NONE,
        copy_source: None,
        copy_data: Vec::new(),
        dnd_win: None,
        dnd_offer_serial: 0,
        dnd_accept: None,
        timers: HashMap::new(),
        exit: false,
    };
    let mut p = Platform { backend: Facade::Wayland(Box::new(b)) };
    // Initial roundtrip so seats and outputs are known before the app starts.
    event_loop.dispatch(Duration::from_millis(0), wl(&mut p)).map_err(|e| e.to_string())?;
    let mut app = init(&mut p)?;
    loop {
        p.deliver(&mut app);
        app.idle(&mut p);
        wl(&mut p).schedule_draws();
        p.deliver(&mut app);
        let b = wl(&mut p);
        if app.should_exit() || b.exit {
            break;
        }
        let _ = b.conn.flush();
        // Wake up periodically only when a frame is overdue (lost frame callback recovery).
        let timeout = if b.windows.values().any(|w| w.redraw) { Some(Duration::from_millis(50)) } else { None };
        if let Err(e) = event_loop.dispatch(timeout, b) {
            log::error!("event loop: {e}");
            return Err(e.to_string());
        }
    }
    let _ = wl(&mut p).conn.flush();
    Ok(())
}

impl Backend {
    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            blur: self.has_background_effect(),
            client_side_decorations: !self.has_decoration_manager || !self.windows.values().any(|w| w.server_decorated),
            fractional_scale: self.frac_mgr.is_some() && self.viewporter.is_some(),
            popups_native: true,
            transparency: true,
            cursor_shape: self.has_cursor_shape,
            activation: self.activation.is_some(),
            foreign_parent: self.exporter.is_some() && self.importer.is_some(),
            smooth_scroll: true,
            vsync_frame_clock: true,
            interactive_move: true,
        }
    }

    /// Emit Draw events for dirty windows that can draw now.
    fn schedule_draws(&mut self) {
        let qh = self.qh.clone();
        let now = Instant::now();
        let mut draws = Vec::new();
        for (id, w) in self.windows.iter_mut() {
            if !w.redraw || !w.configured {
                continue;
            }
            // Recover from a frame callback that never arrived (e.g. app skipped a present).
            if w.frame_pending && now.duration_since(w.frame_requested_at) > Duration::from_millis(250) {
                w.frame_pending = false;
            }
            if w.frame_pending {
                continue;
            }
            w.redraw = false;
            w.frame_pending = true;
            w.frame_requested_at = now;
            w.surface.frame(&qh, FrameCallbackData(w.surface.clone()));
            draws.push(*id);
        }
        for id in draws {
            self.events.push_back(Event::Draw { win: id });
        }
    }

    pub fn waker(&self) -> Waker {
        self.waker.clone()
    }

    pub fn quit(&mut self) {
        self.exit = true;
    }

    // ------------------------------------------------------------------ windows

    fn alloc_id(&mut self) -> WindowId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn setup_scale(&self, surface: &WlSurface, id: WindowId) -> (Option<WpFractionalScaleV1>, Option<WpViewport>) {
        let viewport = self.viewporter.as_ref().map(|v| v.get_viewport(surface, &self.qh, GlobalData));
        let frac = match (&self.frac_mgr, &viewport) {
            (Some(m), Some(_)) => Some(m.get_fractional_scale(surface, &self.qh, FracData(id))),
            _ => None,
        };
        (frac, viewport)
    }

    fn new_win(&mut self, id: WindowId, kind: WinKind, surface: WlSurface, w: u32, h: u32) {
        let (frac, viewport) = self.setup_scale(&surface, id);
        self.by_surface.insert(surface.id(), id);
        self.windows.insert(
            id,
            Win {
                kind,
                surface,
                width: w,
                height: h,
                req_w: w,
                req_h: h,
                scale: 1.0,
                int_scale: 1,
                frac,
                viewport,
                configured: false,
                frame_pending: false,
                frame_requested_at: Instant::now(),
                redraw: true,
                state: WindowState::default(),
                bg_effect: None,
                kde_blur: None,
                margin: 0,
                server_decorated: false,
                exported: None,
                export_handle: None,
                imported_parent: None,
            },
        );
    }

    /// Wayland clients can neither read nor set their position.
    pub fn window_position(&self, _id: WindowId) -> Option<(i32, i32)> {
        None
    }

    pub fn create_window(&mut self, o: &WindowOptions) -> WindowId {
        let id = self.alloc_id();
        let surface = self.compositor.create_surface(&self.qh);
        let window = self.xdg.create_window(surface.clone(), WindowDecorations::RequestClient, &self.qh);
        window.set_title(o.title.clone());
        window.set_app_id(o.app_id.clone());
        window.set_min_size(Some(o.min_size));
        if let Some(parent) = o.parent.and_then(|p| self.windows.get(&p))
            && let WinKind::Toplevel(pw) = &parent.kind {
                window.set_parent(Some(pw));
            }
        if let Some(mgr) = &self.icon_mgr {
            // Only name an icon the theme can resolve: an unknown name would replace the icon
            // the compositor finds through the desktop entry with a generic one.
            if icon_name_installed(&o.app_id) {
                let icon = mgr.create_icon(&self.qh, ());
                icon.set_name(o.app_id.clone());
                mgr.set_icon(window.xdg_toplevel(), Some(&icon));
                icon.destroy();
            }
        }
        window.commit();
        self.new_win(id, WinKind::Toplevel(window), surface, o.width, o.height);
        id
    }

    /// Create an xdg_popup attached to `parent` (a toplevel or another popup).
    pub fn create_popup(&mut self, parent: WindowId, pl: &PopupPlacement) -> Option<WindowId> {
        let parent_xdg = match &self.windows.get(&parent)?.kind {
            WinKind::Toplevel(w) => w.xdg_surface().clone(),
            WinKind::Popup(p) => p.xdg_surface().clone(),
            WinKind::Icon => return None,
        };
        let positioner = XdgPositioner::new(&self.xdg).ok()?;
        let (ax, ay, aw, ah) = pl.anchor;
        positioner.set_size(pl.size.0.max(1) as i32, pl.size.1.max(1) as i32);
        positioner.set_anchor_rect(ax.round() as i32, ay.round() as i32, (aw.round() as i32).max(1), (ah.round() as i32).max(1));
        use xdg_positioner::{Anchor, ConstraintAdjustment as CA, Gravity as G};
        let (anchor, gravity) = match pl.gravity {
            Gravity::Below => (Anchor::BottomLeft, G::BottomRight),
            Gravity::BelowCentered => (Anchor::Bottom, G::Bottom),
            Gravity::Above => (Anchor::TopLeft, G::TopRight),
            Gravity::BottomRight => (Anchor::TopLeft, G::BottomRight),
            Gravity::Right => (Anchor::TopRight, G::BottomRight),
            Gravity::Center => (Anchor::None, G::None),
        };
        positioner.set_anchor(anchor);
        positioner.set_gravity(gravity);
        positioner.set_offset(pl.offset.0, pl.offset.1);
        positioner.set_constraint_adjustment(CA::FlipX | CA::FlipY | CA::SlideX | CA::SlideY);
        let id = self.alloc_id();
        let surface = self.compositor.create_surface(&self.qh);
        let popup = Popup::from_surface(Some(&parent_xdg), &positioner, &self.qh, surface.clone(), &self.xdg).ok()?;
        if pl.margin > 0 {
            popup.xdg_shell_surface().set_window_geometry(pl.margin, pl.margin, pl.size.0.max(1), pl.size.1.max(1));
        }
        if pl.grab
            && let Some(seat) = &self.seat {
                popup.xdg_popup().grab(seat, self.button_serial.max(self.input_serial));
            }
        surface.commit();
        let m2 = pl.margin * 2;
        self.new_win(id, WinKind::Popup(popup), surface, pl.size.0 + m2, pl.size.1 + m2);
        if let Some(w) = self.windows.get_mut(&id) {
            w.margin = pl.margin;
        }
        Some(id)
    }

    pub fn destroy(&mut self, id: WindowId) {
        if let Some(w) = self.windows.remove(&id) {
            self.by_surface.remove(&w.surface.id());
            if let Some(f) = w.frac {
                f.destroy();
            }
            if let Some(v) = w.viewport {
                v.destroy();
            }
            if let Some(b) = w.bg_effect {
                b.destroy();
            }
            if let Some(b) = w.kde_blur {
                b.release();
            }
            if let Some(e) = w.exported {
                e.destroy();
            }
            if let Some(i) = w.imported_parent {
                i.destroy();
            }
            drop(w.kind);
            if self.pointer_focus == Some(id) {
                self.pointer_focus = None;
            }
            if self.keyboard_focus == Some(id) {
                self.keyboard_focus = None;
            }
        }
    }

    pub fn exists(&self, id: WindowId) -> bool {
        self.windows.contains_key(&id)
    }

    pub fn is_popup(&self, id: WindowId) -> bool {
        matches!(self.windows.get(&id).map(|w| &w.kind), Some(WinKind::Popup(_)))
    }

    pub fn request_redraw(&mut self, id: WindowId) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.redraw = true;
        }
    }

    /// The app could not present after a Draw: commit so a frame callback still arrives.
    pub fn draw_skipped(&mut self, id: WindowId) {
        if let Some(w) = self.windows.get_mut(&id) {
            w.surface.commit();
        }
    }

    pub fn window_size(&self, id: WindowId) -> Option<(u32, u32, f32)> {
        self.windows.get(&id).map(|w| (w.width, w.height, w.scale))
    }

    pub fn window_state(&self, id: WindowId) -> WindowState {
        self.windows.get(&id).map(|w| w.state).unwrap_or_default()
    }

    /// Raw handles for creating a GPU surface.
    pub fn raw_handles(&self, id: WindowId) -> Option<(RawDisplayHandle, RawWindowHandle)> {
        let w = self.windows.get(&id)?;
        let d = NonNull::new(self.conn.backend().display_ptr() as *mut _)?;
        let s = NonNull::new(w.surface.id().as_ptr() as *mut _)?;
        Some((RawDisplayHandle::Wayland(WaylandDisplayHandle::new(d)), RawWindowHandle::Wayland(WaylandWindowHandle::new(s))))
    }

    /// Ask for a new size of a popup (e.g. a menu whose content changed).
    pub fn set_title(&self, id: WindowId, title: &str) {
        if let Some(Win { kind: WinKind::Toplevel(w), .. }) = self.windows.get(&id) {
            w.set_title(title.to_string());
        }
    }

    /// Resize a toplevel from the client side (fixed-size utility windows that change height,
    /// like Settings tabs). Compositors that impose a size (tiling, maximized) keep theirs.
    pub fn request_size(&mut self, id: WindowId, width: u32, height: u32) {
        let Some(w) = self.windows.get_mut(&id) else { return };
        let WinKind::Toplevel(t) = &w.kind else { return };
        t.set_min_size(Some((width, height)));
        t.set_max_size(Some((width, height)));
        if w.state.tiled || w.state.maximized || w.state.fullscreen {
            return;
        }
        w.req_w = width;
        w.req_h = height;
        w.width = width;
        w.height = height;
        t.set_window_geometry(0, 0, width, height);
        self.push_configure(id);
    }

    pub fn set_min_size(&self, id: WindowId, w: u32, h: u32) {
        if let Some(Win { kind: WinKind::Toplevel(win), .. }) = self.windows.get(&id) {
            win.set_min_size(Some((w, h)));
        }
    }

    /// Set the window geometry (the part of the surface that is the "window", excluding shadows).
    pub fn set_geometry(&self, id: WindowId, x: u32, y: u32, w: u32, h: u32) {
        if let Some(win) = self.windows.get(&id) {
            match &win.kind {
                WinKind::Toplevel(t) => t.set_window_geometry(x, y, w, h),
                WinKind::Popup(p) => p.xdg_shell_surface().set_window_geometry(x, y, w, h),
                WinKind::Icon => {}
            }
        }
    }

    pub fn begin_move(&self, id: WindowId) {
        if let (Some(Win { kind: WinKind::Toplevel(w), .. }), Some(seat)) = (self.windows.get(&id), &self.seat) {
            w.move_(seat, self.button_serial);
        }
    }

    pub fn begin_resize(&self, id: WindowId, edge: ResizeEdge) {
        if let (Some(Win { kind: WinKind::Toplevel(w), .. }), Some(seat)) = (self.windows.get(&id), &self.seat) {
            use xdg_toplevel::ResizeEdge as E;
            let e = match edge {
                ResizeEdge::Top => E::Top,
                ResizeEdge::Bottom => E::Bottom,
                ResizeEdge::Left => E::Left,
                ResizeEdge::Right => E::Right,
                ResizeEdge::TopLeft => E::TopLeft,
                ResizeEdge::TopRight => E::TopRight,
                ResizeEdge::BottomLeft => E::BottomLeft,
                ResizeEdge::BottomRight => E::BottomRight,
            };
            w.resize(seat, self.button_serial, e);
        }
    }

    pub fn minimize(&self, id: WindowId) {
        if let Some(Win { kind: WinKind::Toplevel(w), .. }) = self.windows.get(&id) {
            w.set_minimized();
            hyprland_minimize();
        }
    }

    pub fn set_fullscreen(&self, id: WindowId, on: bool) {
        if let Some(Win { kind: WinKind::Toplevel(w), .. }) = self.windows.get(&id) {
            if on {
                w.set_fullscreen(None)
            } else {
                w.unset_fullscreen()
            }
        }
    }

    pub fn set_maximized(&self, id: WindowId, on: bool) {
        if let Some(Win { kind: WinKind::Toplevel(w), .. }) = self.windows.get(&id) {
            if on {
                w.set_maximized()
            } else {
                w.unset_maximized()
            }
        }
    }

    /// Ask the compositor to blur what is behind these regions (logical px). Empty = none.
    ///
    /// Uses ext-background-effect-v1 when the compositor offers blur through it, else KDE's
    /// org_kde_kwin_blur. The region applies with the next surface commit (the next present).
    pub fn set_blur_region(&mut self, id: WindowId, rects: &[(f32, f32, f32, f32)]) {
        let ext_blur = self.ext_blur_available();
        let Some(w) = self.windows.get_mut(&id) else { return };
        if ext_blur {
            if w.bg_effect.is_none() {
                w.bg_effect = self.bg_effect.get_background_effect(&w.surface, &self.qh).ok();
            }
            let Some(effect) = &w.bg_effect else { return };
            if rects.is_empty() {
                effect.set_blur_region(None);
                return;
            }
            let region = self.compositor.wl_compositor().create_region(&self.qh, ());
            for &(x, y, rw, rh) in rects {
                region.add(x.round() as i32, y.round() as i32, rw.round() as i32, rh.round() as i32);
            }
            effect.set_blur_region(Some(&region));
            region.destroy();
        } else if let Some(mgr) = &self.kde_blur {
            if rects.is_empty() {
                // A null region would blur the whole surface: remove the blur instead.
                if let Some(b) = w.kde_blur.take() {
                    mgr.unset(&w.surface);
                    b.release();
                }
                return;
            }
            let blur = w.kde_blur.get_or_insert_with(|| mgr.create(&w.surface, &self.qh, ()));
            let region = self.compositor.wl_compositor().create_region(&self.qh, ());
            for &(x, y, rw, rh) in rects {
                region.add(x.round() as i32, y.round() as i32, rw.round() as i32, rh.round() as i32);
            }
            blur.set_region(Some(&region));
            blur.commit();
            region.destroy();
        }
    }

    /// ext-background-effect is bound and (once advertised) supports blur.
    fn ext_blur_available(&self) -> bool {
        self.bg_effect.ext_background_effect_manager_v1().is_ok()
            && self
                .bg_effect
                .capabilities()
                .is_none_or(|c| c.contains(ext_background_effect_manager_v1::Capability::Blur))
    }

    pub fn has_background_effect(&self) -> bool {
        self.ext_blur_available() || self.kde_blur.is_some()
    }

    /// Raise and focus `id` through xdg-activation, using the focused window's latest input
    /// serial so the compositor can attribute the request to user interaction.
    pub fn activate(&mut self, id: WindowId) {
        let Some(act) = &self.activation else { return };
        if !matches!(self.windows.get(&id).map(|w| &w.kind), Some(WinKind::Toplevel(_))) {
            return;
        }
        let focus_surface = self.keyboard_focus.and_then(|f| self.windows.get(&f)).map(|w| w.surface.clone());
        let seat_and_serial = match (&self.seat, self.input_serial) {
            (Some(seat), serial) if serial != 0 && focus_surface.is_some() => Some((seat.clone(), serial)),
            _ => None,
        };
        act.request_token(&self.qh, RequestData { app_id: None, seat_and_serial, surface: focus_surface, udata: id });
    }

    pub fn set_parent_foreign(&mut self, id: WindowId, handle: &str) -> bool {
        let Some(h) = handle.strip_prefix("wayland:") else {
            log::info!("set_parent_foreign: {handle:?} is not a Wayland handle");
            return false;
        };
        let Some(importer) = &self.importer else { return false };
        let Some(w) = self.windows.get_mut(&id) else { return false };
        if !matches!(w.kind, WinKind::Toplevel(_)) || h.is_empty() {
            return false;
        }
        if let Some(old) = w.imported_parent.take() {
            old.destroy();
        }
        let imported = importer.import_toplevel(h.to_string(), &self.qh, ());
        imported.set_parent_of(&w.surface);
        w.imported_parent = Some(imported);
        true
    }

    pub fn export_handle(&mut self, id: WindowId) {
        let Some(exporter) = &self.exporter else { return };
        let Some(w) = self.windows.get_mut(&id) else { return };
        if !matches!(w.kind, WinKind::Toplevel(_)) {
            return;
        }
        if let Some(h) = &w.export_handle {
            self.events.push_back(Event::WindowHandleExported { win: id, handle: h.clone() });
        } else if w.exported.is_none() {
            w.exported = Some(exporter.export_toplevel(&w.surface, &self.qh, ExportData(id)));
        }
    }

    /// Restrict input to these regions (logical px). Used for windows with transparent margins.
    pub fn set_input_region(&self, id: WindowId, rects: Option<&[(f32, f32, f32, f32)]>) {
        let Some(w) = self.windows.get(&id) else { return };
        match rects {
            None => w.surface.set_input_region(None),
            Some(rs) => {
                let region = self.compositor.wl_compositor().create_region(&self.qh, ());
                for &(x, y, rw, rh) in rs {
                    region.add(x.round() as i32, y.round() as i32, rw.round() as i32, rh.round() as i32);
                }
                w.surface.set_input_region(Some(&region));
                region.destroy();
            }
        }
    }

    fn apply_scale(&mut self, id: WindowId) {
        if let Some(w) = self.windows.get(&id) {
            if let Some(vp) = &w.viewport {
                vp.set_destination(w.width.max(1) as i32, w.height.max(1) as i32);
            } else if w.int_scale > 1 {
                w.surface.set_buffer_scale(w.int_scale);
            }
        }
    }

    fn push_configure(&mut self, id: WindowId) {
        self.apply_scale(id);
        if let Some(w) = self.windows.get_mut(&id) {
            w.redraw = true;
            self.events.push_back(Event::Configure { win: id, width: w.width, height: w.height, scale: w.scale, state: w.state });
        }
    }

    // ------------------------------------------------------------------ input

    pub fn set_cursor(&mut self, icon: CursorIcon) {
        if self.cursor == icon {
            return;
        }
        self.cursor = icon;
        self.apply_cursor();
    }

    fn apply_cursor(&self) {
        let Some(tp) = &self.themed_pointer else { return };
        let icon = match self.cursor {
            CursorIcon::Default => SctkCursor::Default,
            CursorIcon::Pointer => SctkCursor::Pointer,
            CursorIcon::Text => SctkCursor::Text,
            CursorIcon::Grab => SctkCursor::Grab,
            CursorIcon::Grabbing => SctkCursor::Grabbing,
            CursorIcon::Copy => SctkCursor::Copy,
            CursorIcon::Alias => SctkCursor::Alias,
            CursorIcon::NotAllowed => SctkCursor::NotAllowed,
            CursorIcon::Move => SctkCursor::Move,
            CursorIcon::EwResize => SctkCursor::EwResize,
            CursorIcon::NsResize => SctkCursor::NsResize,
            CursorIcon::NeswResize => SctkCursor::NeswResize,
            CursorIcon::NwseResize => SctkCursor::NwseResize,
            CursorIcon::ColResize => SctkCursor::ColResize,
            CursorIcon::RowResize => SctkCursor::RowResize,
            CursorIcon::Wait => SctkCursor::Wait,
            CursorIcon::Progress => SctkCursor::Progress,
            CursorIcon::ContextMenu => SctkCursor::ContextMenu,
            CursorIcon::Crosshair => SctkCursor::Crosshair,
        };
        // Before the first enter event there is no serial to set a cursor with; the cursor is
        // applied again on enter.
        if let Err(e) = tp.set_cursor(&self.conn, icon) {
            log::debug!("set cursor {icon:?}: {e}");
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

    /// Fire [`Event::Timer`] with `id` after `after`. Re-arming an id replaces it.
    pub fn set_timer(&mut self, id: u64, after: Duration) {
        self.cancel_timer(id);
        let tok = self.loop_handle.insert_source(Timer::from_duration(after), move |_, _, p: &mut Backend| {
            p.timers.remove(&id);
            p.events.push_back(Event::Timer { id });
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

    // ------------------------------------------------------------------ clipboard

    /// Offer data on the clipboard: list of (mime, bytes).
    pub fn set_clipboard(&mut self, data: Vec<(String, Vec<u8>)>) {
        let (Some(ddm), Some(dev)) = (&self.ddm, &self.data_device) else { return };
        let src = ddm.create_copy_paste_source(&self.qh, data.iter().map(|(m, _)| m.clone()));
        src.set_selection(dev, self.input_serial);
        self.copy_source = Some(src);
        self.copy_data = data;
    }

    /// Mime types currently on the clipboard.
    pub fn clipboard_mimes(&self) -> Vec<String> {
        self.data_device
            .as_ref()
            .and_then(|d| d.data().selection_offer())
            .map(|o| o.with_mime_types(|m| m.to_vec()))
            .unwrap_or_default()
    }

    /// Read clipboard content of `mime`; delivered as [`Event::ClipboardData`].
    pub fn request_clipboard(&mut self, mime: &str, request: u64) {
        // Our own selection: answer directly without a pipe roundtrip.
        if self.copy_source.is_some()
            && let Some((_, d)) = self.copy_data.iter().find(|(m, _)| m == mime) {
                self.events.push_back(Event::ClipboardData { mime: mime.to_string(), data: d.clone(), request });
                return;
            }
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().selection_offer()) else { return };
        match offer.receive(mime.to_string()) {
            Ok(mut pipe) => {
                let waker = self.waker.clone();
                let mime = mime.to_string();
                let _ = self.conn.flush();
                std::thread::spawn(move || {
                    let mut data = Vec::new();
                    let _ = pipe.read_to_end(&mut data);
                    waker.send(Internal::ClipboardRead { mime, data, request });
                });
            }
            Err(e) => log::warn!("clipboard receive failed: {e}"),
        }
    }

    // ------------------------------------------------------------------ drag and drop

    /// Start dragging from `origin`. `icon` is a surface created with [`Platform::create_drag_icon`].
    pub fn start_drag(&mut self, origin: WindowId, data: Vec<(String, Vec<u8>)>, actions: DndActions, icon: Option<WindowId>) {
        let (Some(ddm), Some(dev)) = (&self.ddm, &self.data_device) else { return };
        let Some(osurf) = self.windows.get(&origin).map(|w| w.surface.clone()) else { return };
        let mut mimes: Vec<String> = data.iter().map(|(m, _)| m.clone()).collect();
        mimes.push(INTERNAL_MIME.to_string());
        let src = ddm.create_drag_and_drop_source(&self.qh, mimes, to_dnd(actions));
        let isurf = icon.and_then(|i| self.windows.get(&i)).map(|w| w.surface.clone());
        src.start_drag(dev, &osurf, isurf.as_ref(), self.button_serial);
        self.drag_source = Some(src);
        self.drag_data = data;
        self.drag_action = DndActions::NONE;
    }

    /// Create a role-less surface to use as drag icon; it is drawn like any window.
    pub fn create_drag_icon(&mut self, w: u32, h: u32, hotspot: (i32, i32)) -> WindowId {
        let id = self.alloc_id();
        let surface = self.compositor.create_surface(&self.qh);
        surface.offset(-hotspot.0, -hotspot.1);
        self.new_win(id, WinKind::Icon, surface, w, h);
        let s = self.windows.values().map(|w| w.scale).fold(1.0, f32::max);
        if let Some(win) = self.windows.get_mut(&id) {
            win.configured = true;
            win.scale = s;
        }
        self.push_configure(id);
        id
    }

    /// While a drag hovers our window: which mime we accept and the actions (allowed, preferred).
    pub fn dnd_accept(&mut self, accept: Option<(&str, DndActions, DndActions)>) {
        self.dnd_accept = accept.map(|(m, a, p)| (m.to_string(), a, p));
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        match &self.dnd_accept {
            Some((m, a, p)) => {
                offer.accept_mime_type(self.dnd_offer_serial, Some(m.clone()));
                offer.set_actions(to_dnd(*a), to_dnd(*p));
            }
            None => {
                offer.accept_mime_type(self.dnd_offer_serial, None);
                offer.set_actions(DndAction::empty(), DndAction::empty());
            }
        }
    }

    fn handle_internal(&mut self, i: Internal) {
        match i {
            Internal::DropRead { win, mime, data } => {
                let action = self
                    .data_device
                    .as_ref()
                    .and_then(|d| d.data().drag_offer())
                    .map(|o| from_dnd(o.selected_action))
                    .unwrap_or(DndActions::COPY);
                if let Some(o) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) {
                    o.finish();
                    o.destroy();
                }
                self.events.push_back(Event::DropData { win, mime, data, action });
            }
            Internal::ClipboardRead { mime, data, request } => {
                self.events.push_back(Event::ClipboardData { mime, data, request });
            }
        }
    }

    fn surface_win(&self, s: &WlSurface) -> Option<WindowId> {
        self.by_surface.get(&s.id()).copied()
    }
}

fn to_dnd(a: DndActions) -> DndAction {
    let mut r = DndAction::empty();
    if a.copy {
        r |= DndAction::Copy;
    }
    if a.move_ {
        r |= DndAction::Move;
    }
    if a.ask {
        r |= DndAction::Ask;
    }
    r
}

fn from_dnd(a: DndAction) -> DndActions {
    DndActions { copy: a.contains(DndAction::Copy), move_: a.contains(DndAction::Move), ask: a.contains(DndAction::Ask) }
}

// ====================================================================== protocol handlers

/// User data of a fractional scale object: the window it belongs to.
pub struct FracData(WindowId);

impl smithay_client_toolkit::dispatch2::Dispatch2<WpFractionalScaleV1, Backend> for FracData {
    fn event(&self, p: &mut Backend, _: &WpFractionalScaleV1, ev: wp_fractional_scale_v1::Event, _: &Connection, _: &QueueHandle<Backend>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = ev {
            let s = scale as f32 / 120.0;
            let id = self.0;
            if let Some(w) = p.windows.get_mut(&id)
                && (w.scale - s).abs() > 1e-4 {
                    w.scale = s;
                    if w.configured {
                        p.push_configure(id);
                    }
                }
        }
    }
}

impl smithay_client_toolkit::dispatch2::Dispatch2<WpFractionalScaleManagerV1, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &WpFractionalScaleManagerV1, _: <WpFractionalScaleManagerV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<WpViewporter, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &WpViewporter, _: <WpViewporter as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<WpViewport, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &WpViewport, _: <WpViewport as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<wayland_client::protocol::wl_region::WlRegion, Backend> for () {
    fn event(&self, _: &mut Backend, _: &wayland_client::protocol::wl_region::WlRegion, _: <wayland_client::protocol::wl_region::WlRegion as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}

impl smithay_client_toolkit::dispatch2::Dispatch2<OrgKdeKwinBlurManager, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &OrgKdeKwinBlurManager, _: <OrgKdeKwinBlurManager as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<OrgKdeKwinBlur, Backend> for () {
    fn event(&self, _: &mut Backend, _: &OrgKdeKwinBlur, _: <OrgKdeKwinBlur as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<XdgToplevelIconManagerV1, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &XdgToplevelIconManagerV1, _: <XdgToplevelIconManagerV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<XdgToplevelIconV1, Backend> for () {
    fn event(&self, _: &mut Backend, _: &XdgToplevelIconV1, _: <XdgToplevelIconV1 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<ZxdgExporterV2, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &ZxdgExporterV2, _: <ZxdgExporterV2 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<ZxdgImporterV2, Backend> for GlobalData {
    fn event(&self, _: &mut Backend, _: &ZxdgImporterV2, _: <ZxdgImporterV2 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {}
}
impl smithay_client_toolkit::dispatch2::Dispatch2<ZxdgImportedV2, Backend> for () {
    fn event(&self, p: &mut Backend, imported: &ZxdgImportedV2, _: <ZxdgImportedV2 as Proxy>::Event, _: &Connection, _: &QueueHandle<Backend>) {
        // The only event is `destroyed`: the foreign parent is gone.
        for w in p.windows.values_mut() {
            if w.imported_parent.as_ref() == Some(imported) {
                w.imported_parent = None;
            }
        }
        imported.destroy();
    }
}

/// User data of an exported toplevel: the window it belongs to.
pub struct ExportData(WindowId);

impl smithay_client_toolkit::dispatch2::Dispatch2<ZxdgExportedV2, Backend> for ExportData {
    fn event(&self, p: &mut Backend, _: &ZxdgExportedV2, ev: zxdg_exported_v2::Event, _: &Connection, _: &QueueHandle<Backend>) {
        if let zxdg_exported_v2::Event::Handle { handle } = ev {
            let handle = format!("wayland:{handle}");
            if let Some(w) = p.windows.get_mut(&self.0) {
                w.export_handle = Some(handle.clone());
                p.events.push_back(Event::WindowHandleExported { win: self.0, handle });
            }
        }
    }
}

impl ActivationHandler for Backend {
    type RequestUdata = WindowId;
    fn new_token(&mut self, token: String, data: &RequestData<WindowId>) {
        if let (Some(act), Some(w)) = (&self.activation, self.windows.get(&data.udata)) {
            act.activate::<Backend>(&w.surface, token);
        }
    }
}

impl ShmHandler for Backend {
    fn shm_state(&mut self) -> &mut Shm {
        self.shm.as_mut().expect("wl_shm is bound whenever shm objects exist")
    }
}

/// Whether an icon named `name` exists in an installed icon theme or pixmaps directory.
fn icon_name_installed(name: &str) -> bool {
    use std::path::PathBuf;
    if name.is_empty() || name.contains('/') {
        return false;
    }
    let mut bases: Vec<PathBuf> = Vec::new();
    let data_home = std::env::var_os("XDG_DATA_HOME")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")));
    if let Some(home) = data_home {
        bases.push(home.join("icons"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        bases.push(PathBuf::from(home).join(".icons"));
    }
    let dirs = std::env::var("XDG_DATA_DIRS").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    for d in dirs.split(':').filter(|d| !d.is_empty()) {
        bases.push(PathBuf::from(d).join("icons"));
        bases.push(PathBuf::from(d).join("pixmaps"));
    }
    let exts = ["svg", "png"];
    for base in bases {
        if exts.iter().any(|e| base.join(format!("{name}.{e}")).is_file()) {
            return true;
        }
        let Ok(sizes) = std::fs::read_dir(base.join("hicolor")) else { continue };
        for size in sizes.flatten() {
            let apps = size.path().join("apps");
            if exts.iter().any(|e| apps.join(format!("{name}.{e}")).is_file()) {
                return true;
            }
        }
    }
    false
}

impl CompositorHandler for Backend {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, factor: i32) {
        let Some(id) = self.surface_win(surface) else { return };
        if let Some(w) = self.windows.get_mut(&id) {
            w.int_scale = factor;
            if w.frac.is_none() && (w.scale - factor as f32).abs() > 1e-4 {
                w.scale = factor as f32;
                if w.configured {
                    self.push_configure(id);
                }
            }
        }
    }
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, surface: &WlSurface, _: u32) {
        if let Some(id) = self.surface_win(surface)
            && let Some(w) = self.windows.get_mut(&id) {
                w.frame_pending = false;
            }
    }
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for Backend {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.events.push_back(Event::OutputsChanged);
    }
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.events.push_back(Event::OutputsChanged);
    }
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {
        self.events.push_back(Event::OutputsChanged);
    }
}

impl WindowHandler for Backend {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window) {
        if let Some(id) = self.surface_win(window.wl_surface()) {
            self.events.push_back(Event::CloseRequested { win: id });
        }
    }

    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, window: &Window, c: WindowConfigure, _serial: u32) {
        let Some(id) = self.surface_win(window.wl_surface()) else { return };
        let Some(w) = self.windows.get_mut(&id) else { return };
        let (nw, nh) = c.new_size;
        w.width = nw.map(|v| v.get()).unwrap_or(w.req_w);
        w.height = nh.map(|v| v.get()).unwrap_or(w.req_h);
        if nw.is_none() {
            w.req_w = w.width;
        }
        if nh.is_none() {
            w.req_h = w.height;
        }
        w.state = WindowState {
            activated: c.is_activated(),
            fullscreen: c.is_fullscreen(),
            maximized: c.is_maximized(),
            resizing: c.is_resizing(),
            tiled: c.is_tiled(),
        };
        w.server_decorated = c.decoration_mode == DecorationMode::Server;
        let first = !w.configured;
        w.configured = true;
        window.set_window_geometry(0, 0, w.width, w.height);
        if first
            && let (Some(token), Some(act)) = (self.startup_token.take(), &self.activation) {
                act.activate::<Backend>(window.wl_surface(), token);
            }
        self.push_configure(id);
    }
}

impl PopupHandler for Backend {
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup, c: PopupConfigure) {
        let Some(id) = self.surface_win(popup.wl_surface()) else { return };
        let Some(w) = self.windows.get_mut(&id) else { return };
        w.width = c.width.max(1) as u32 + w.margin * 2;
        w.height = c.height.max(1) as u32 + w.margin * 2;
        w.configured = true;
        // Inherit the parent's scale until the fractional scale event arrives.
        if w.frac.is_some() && (w.scale - 1.0).abs() < 1e-4 {
            let s = self.windows.values().map(|w| w.scale).fold(1.0, f32::max);
            if let Some(w) = self.windows.get_mut(&id) {
                w.scale = s;
            }
        }
        self.push_configure(id);
    }
    fn done(&mut self, _: &Connection, _: &QueueHandle<Self>, popup: &Popup) {
        if let Some(id) = self.surface_win(popup.wl_surface()) {
            self.events.push_back(Event::PopupDone { win: id });
        }
    }
}

impl SeatHandler for Backend {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat) {
        if self.seat.is_none() {
            if let Some(ddm) = &self.ddm {
                self.data_device = Some(ddm.get_data_device(qh, &seat));
            }
            self.seat = Some(seat);
        }
    }
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: WlSeat, cap: Capability) {
        if self.seat.is_none() {
            self.seat = Some(seat.clone());
            if let Some(ddm) = &self.ddm {
                self.data_device = Some(ddm.get_data_device(qh, &seat));
            }
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            let kb = self.seat_state.get_keyboard_with_repeat(
                qh,
                &seat,
                None,
                self.loop_handle.clone(),
                Box::new(|p: &mut Backend, _, ev: KeyEvent| {
                    if !p.server_repeat {
                        p.push_key(ev, true, true);
                    }
                }),
            );
            match kb {
                Ok(k) => self.keyboard = Some(k),
                Err(e) => log::error!("keyboard: {e}"),
            }
        }
        if cap == Capability::Pointer && self.pointer.is_none() && self.themed_pointer.is_none() {
            // The themed pointer uses wp-cursor-shape-v1 when the compositor has it and falls back
            // to loading the Xcursor theme (XCURSOR_THEME / XCURSOR_SIZE) into wl_shm buffers.
            let themed = self.shm.as_ref().map(|shm| {
                let surface = self.compositor.create_surface(qh);
                self.seat_state.get_pointer_with_theme::<Backend, ()>(qh, &seat, shm.wl_shm(), surface, ThemeSpec::System)
            });
            match themed {
                Some(Ok(tp)) => self.themed_pointer = Some(tp),
                Some(Err(e)) => log::error!("pointer: {e}"),
                None => match self.seat_state.get_pointer(qh, &seat) {
                    Ok(ptr) => self.pointer = Some(ptr),
                    Err(e) => log::error!("pointer: {e}"),
                },
            }
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat, cap: Capability) {
        if cap == Capability::Keyboard
            && let Some(k) = self.keyboard.take() {
                k.release();
            }
        if cap == Capability::Pointer {
            self.themed_pointer = None;
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: WlSeat) {}
}

impl Backend {
    fn push_key(&mut self, ev: KeyEvent, pressed: bool, repeat: bool) {
        let key = Key::from_keysym(ev.keysym);
        let text = ev.utf8.filter(|t| !t.chars().all(|c| c.is_control()));
        self.events.push_back(Event::Key { win: self.keyboard_focus, key, text, pressed, repeat, mods: self.mods });
    }
}

impl KeyboardHandler for Backend {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, surface: &WlSurface, serial: u32, _: &[u32], _: &[Keysym]) {
        self.input_serial = serial;
        if let Some(id) = self.surface_win(surface) {
            self.keyboard_focus = Some(id);
            self.events.push_back(Event::KeyboardFocus { win: id, focused: true });
        }
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, surface: &WlSurface, _: u32) {
        if let Some(id) = self.surface_win(surface) {
            if self.keyboard_focus == Some(id) {
                self.keyboard_focus = None;
            }
            self.events.push_back(Event::KeyboardFocus { win: id, focused: false });
        }
    }
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, serial: u32, ev: KeyEvent) {
        self.input_serial = serial;
        self.push_key(ev, true, false);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, ev: KeyEvent) {
        self.server_repeat = true;
        self.push_key(ev, true, true);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, ev: KeyEvent) {
        self.push_key(ev, false, false);
    }
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlKeyboard, _: u32, m: SctkMods, _: RawModifiers, _: u32) {
        self.mods = Modifiers { shift: m.shift, ctrl: m.ctrl, alt: m.alt, logo: m.logo, caps: m.caps_lock };
        self.events.push_back(Event::ModifiersChanged(self.mods));
    }
}

impl PointerHandler for Backend {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlPointer, events: &[PointerEvent]) {
        for e in events {
            let Some(win) = self.surface_win(&e.surface) else { continue };
            let (x, y) = (e.position.0 as f32, e.position.1 as f32);
            match &e.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_focus = Some(win);
                    self.pointer_pos = (x, y);
                    self.apply_cursor();
                    self.events.push_back(Event::PointerEnter { win, x, y });
                }
                PointerEventKind::Leave { .. } => {
                    if self.pointer_focus == Some(win) {
                        self.pointer_focus = None;
                    }
                    self.events.push_back(Event::PointerLeave { win });
                }
                PointerEventKind::Motion { time } => {
                    self.pointer_pos = (x, y);
                    self.events.push_back(Event::PointerMotion { win, x, y, time: *time });
                }
                PointerEventKind::Press { button, serial, time } | PointerEventKind::Release { button, serial, time } => {
                    let pressed = matches!(e.kind, PointerEventKind::Press { .. });
                    if pressed {
                        self.button_serial = *serial;
                        self.input_serial = *serial;
                    }
                    let b = match *button {
                        0x110 => MouseButton::Left,
                        0x111 => MouseButton::Right,
                        0x112 => MouseButton::Middle,
                        0x113 | 0x116 => MouseButton::Back,
                        0x114 | 0x115 => MouseButton::Forward,
                        o => MouseButton::Other(o),
                    };
                    self.events.push_back(Event::PointerButton { win, x, y, button: b, pressed, time: *time });
                }
                PointerEventKind::Axis { time, horizontal, vertical, source } => {
                    let src = match source {
                        Some(wl_pointer::AxisSource::Finger) => ScrollSource::Finger,
                        Some(wl_pointer::AxisSource::Continuous) => ScrollSource::Continuous,
                        _ => ScrollSource::Wheel,
                    };
                    // Wheel: use value120 when present for exact step sizes.
                    let step = |a: &smithay_client_toolkit::seat::pointer::AxisScroll| -> f32 {
                        if src == ScrollSource::Wheel && a.value120 != 0 {
                            a.value120 as f32 / 120.0 * 10.0
                        } else {
                            a.absolute as f32
                        }
                    };
                    let stop = horizontal.stop || vertical.stop;
                    self.events.push_back(Event::Scroll { win, x, y, dx: step(horizontal), dy: step(vertical), source: src, stop, time: *time });
                }
            }
        }
    }
}

impl DataDeviceHandler for Backend {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, dd: &WlDataDevice, x: f64, y: f64, surface: &WlSurface) {
        let Some(win) = self.surface_win(surface) else { return };
        let offer = self.data_device.as_ref().filter(|d| d.inner() == dd).and_then(|d| d.data().drag_offer());
        let (mimes, serial) = offer.map(|o| (o.with_mime_types(|m| m.to_vec()), o.serial)).unwrap_or_default();
        self.dnd_offer_serial = serial;
        self.dnd_win = Some(win);
        self.dnd_accept = None;
        let internal = mimes.iter().any(|m| m == INTERNAL_MIME);
        self.events.push_back(Event::DndEnter { win, x: x as f32, y: y as f32, mime_types: mimes, internal });
    }
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        if let Some(win) = self.dnd_win.take() {
            self.events.push_back(Event::DndLeave { win });
        }
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, x: f64, y: f64) {
        if let Some(win) = self.dnd_win {
            self.events.push_back(Event::DndMotion { win, x: x as f32, y: y as f32 });
        }
    }
    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let mimes = self.clipboard_mimes();
        self.events.push_back(Event::ClipboardMimes { mimes });
    }
    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        let Some(win) = self.dnd_win.take() else { return };
        let Some(offer) = self.data_device.as_ref().and_then(|d| d.data().drag_offer()) else { return };
        let action = from_dnd(offer.selected_action);
        let (x, y) = (offer.x as f32, offer.y as f32);
        self.events.push_back(Event::DndDrop { win, x, y, action });
        let Some((mime, _, _)) = self.dnd_accept.clone() else {
            offer.destroy();
            return;
        };
        // Internal drags: the data is ours, skip the pipe.
        if self.drag_source.is_some()
            && let Some((_, d)) = self.drag_data.iter().find(|(m, _)| *m == mime) {
                let data = d.clone();
                offer.finish();
                offer.destroy();
                self.events.push_back(Event::DropData { win, mime, data, action });
                return;
            }
        match offer.receive(mime.clone()) {
            Ok(mut pipe) => {
                let waker = self.waker.clone();
                let _ = self.conn.flush();
                std::thread::spawn(move || {
                    let mut data = Vec::new();
                    let _ = pipe.read_to_end(&mut data);
                    waker.send(Internal::DropRead { win, mime, data });
                });
            }
            Err(e) => {
                log::warn!("drop receive failed: {e}");
                offer.destroy();
            }
        }
    }
}

impl DataOfferHandler for Backend {
    fn source_actions(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
    fn selected_action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &mut DragOffer, _: DndAction) {}
}

impl DataSourceHandler for Backend {
    fn accept_mime(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: Option<String>) {}
    fn send_request(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource, mime: String, mut fd: WritePipe) {
        let is_drag = self.drag_source.as_ref().map(|s| s.inner() == source).unwrap_or(false);
        let store = if is_drag { &self.drag_data } else { &self.copy_data };
        if let Some((_, d)) = store.iter().find(|(m, _)| *m == mime) {
            let d = d.clone();
            std::thread::spawn(move || {
                let _ = fd.write_all(&d);
            });
        }
    }
    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.drag_source.as_ref().map(|s| s.inner() == source).unwrap_or(false) {
            self.drag_source = None;
            self.events.push_back(Event::DragSourceEnded { dropped: false, action: DndActions::NONE });
        } else if self.copy_source.as_ref().map(|s| s.inner() == source).unwrap_or(false) {
            self.copy_source = None;
            self.copy_data.clear();
        }
    }
    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}
    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self.drag_source.as_ref().map(|s| s.inner() == source).unwrap_or(false) {
            self.drag_source = None;
            self.events.push_back(Event::DragSourceEnded { dropped: true, action: self.drag_action });
        }
    }
    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, action: DndAction) {
        self.drag_action = from_dnd(action);
    }
}

impl BackgroundEffectHandler for Backend {
    fn background_effect_state(&mut self) -> &mut BackgroundEffectState {
        &mut self.bg_effect
    }
    fn update_capabilities(&mut self) {}
}

delegate_registry!(Backend);

impl ProvidesRegistryState for Backend {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

smithay_client_toolkit::delegate_dispatch2!(Backend);

/// Hyprland ignores xdg `set_minimized`. Shells that offer minimizing there (MacShell's dock and
/// title bars) park the window on the `special:minimized` workspace, so do the same for the
/// focused window, which is the one whose button was just clicked.
fn hyprland_minimize() {
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_none() {
        return;
    }
    std::thread::spawn(|| {
        use std::process::Command;
        let Ok(out) = Command::new("hyprctl").args(["-j", "activewindow"]).output() else { return };
        let text = String::from_utf8_lossy(&out.stdout);
        let field = |key: &str| json_field(&text, key);
        let (Some(addr), Some(pid)) = (field("address"), field("pid")) else { return };
        if pid != std::process::id().to_string() || !addr.starts_with("0x") || !addr.bytes().skip(2).all(|b| b.is_ascii_hexdigit()) {
            return;
        }
        let lua = format!("hl.dsp.window.move({{ workspace = \"special:minimized\", follow = false, window = \"address:{addr}\" }})");
        let ok = Command::new("hyprctl").args(["dispatch", &lua]).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "ok");
        if !ok {
            let _ = Command::new("hyprctl").args(["dispatch", "movetoworkspacesilent", &format!("special:minimized,address:{addr}")]).output();
        }
    });
}

/// The raw value of a top-level key in `hyprctl -j` output (strings without their quotes).
fn json_field(text: &str, key: &str) -> Option<String> {
    let at = text.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = text[at..].trim_start().strip_prefix(':')?.trim_start();
    let end = rest.find([',', '}', '\n'])?;
    Some(rest[..end].trim().trim_matches('"').to_string())
}

#[cfg(test)]
mod hypr_tests {
    use super::json_field;

    #[test]
    fn reads_address_and_pid_from_activewindow_json() {
        let text = "{\n    \"address\": \"0x5561d789f830\",\n    \"mapped\": true,\n    \"pid\": 2272811,\n    \"class\": \"dev.macsuite.Finder\"\n}";
        assert_eq!(json_field(text, "address").as_deref(), Some("0x5561d789f830"));
        assert_eq!(json_field(text, "pid").as_deref(), Some("2272811"));
        assert_eq!(json_field(text, "nope"), None);
    }
}
