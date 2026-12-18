//! Window runtime: ties a platform window, its GPU surface, its input state and its persistent
//! UI state together and runs frames.

use std::time::Instant;

use gfx::{Gpu, GfxError, Painter, RenderOutcome, Resources, Scene, Size, WindowSurface};
use platform::{CursorIcon, Event, Platform, WindowId, WindowState};

use crate::input::Input;
use crate::theme::Theme;
use crate::ui::{Request, Ui, UiState};

/// Process-wide rendering context shared by all windows.
pub struct Gfx {
    pub gpu: Option<Gpu>,
    pub res: Resources,
    pub start: Instant,
}

impl Gfx {
    pub fn new(res: Resources) -> Gfx {
        Gfx { gpu: None, res, start: Instant::now() }
    }
    pub fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }
}

pub struct WindowRuntime {
    pub id: WindowId,
    pub surface: Option<WindowSurface>,
    pub scene: Scene,
    pub input: Input,
    pub ui: UiState,
    /// Logical size.
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub state: WindowState,
    pub configured: bool,
    last_cursor: Option<CursorIcon>,
    /// Frame time statistics (ms) of recent frames, for profiling overlays.
    pub frame_ms: f32,
}

impl WindowRuntime {
    pub fn new(id: WindowId) -> WindowRuntime {
        WindowRuntime {
            id,
            surface: None,
            scene: Scene::new(),
            input: Input::new(),
            ui: UiState::new(),
            width: 0,
            height: 0,
            scale: 1.0,
            state: WindowState::default(),
            configured: false,
            last_cursor: None,
            frame_ms: 0.0,
        }
    }

    /// Feed a platform event. Returns true if it concerned this window (a redraw is requested).
    pub fn handle(&mut self, p: &mut Platform, g: &mut Gfx, ev: &Event) -> Result<bool, GfxError> {
        if let Event::Configure { win, width, height, scale, state } = *ev {
            if win != self.id {
                return Ok(false);
            }
            self.width = width;
            self.height = height;
            self.scale = scale;
            self.state = state;
            self.input.focused = state.activated;
            self.ensure_surface(p, g)?;
            if let (Some(s), Some(gpu)) = (self.surface.as_mut(), g.gpu.as_ref()) {
                s.resize(gpu, (width as f32 * scale).round() as u32, (height as f32 * scale).round() as u32);
            }
            self.configured = true;
            p.request_redraw(self.id);
            return Ok(true);
        }
        if self.input.handle(self.id, ev) {
            p.request_redraw(self.id);
            return Ok(true);
        }
        Ok(false)
    }

    fn ensure_surface(&mut self, p: &mut Platform, g: &mut Gfx) -> Result<(), GfxError> {
        if self.surface.is_some() {
            return Ok(());
        }
        let Some((d, w)) = p.raw_handles(self.id) else { return Ok(()) };
        // SAFETY: the Wayland surface outlives the wgpu surface: we drop the WindowSurface before
        // destroying the platform window (see `destroy`).
        let surface = unsafe {
            match g.gpu.as_ref() {
                Some(gpu) => gpu.create_surface(d, w)?,
                None => {
                    let (gpu, s) = Gpu::new(d, w)?;
                    g.gpu = Some(gpu);
                    s
                }
            }
        };
        let gpu = g.gpu.as_ref().expect("gpu initialised above");
        self.surface = Some(WindowSurface::new(gpu, surface));
        Ok(())
    }

    /// Run one frame: build the scene with `f`, render, present and apply UI requests.
    pub fn frame(&mut self, p: &mut Platform, g: &mut Gfx, theme: &Theme, f: impl FnOnce(&mut Ui)) -> Vec<Request> {
        let t0 = Instant::now();
        if !self.configured || self.surface.is_none() || g.gpu.is_none() {
            p.draw_skipped(self.id);
            return Vec::new();
        }
        let now = g.now();
        self.ui.begin(&self.input, now);
        self.scene.reset();
        g.res.begin_frame();
        {
            let painter = Painter::new(&mut self.scene, &mut g.res, self.scale);
            let mut ui = Ui::new(painter, &mut self.ui, &self.input, theme, Size::new(self.width as f32, self.height as f32));
            f(&mut ui);
        }
        self.ui.end(&self.input);
        // State changed by discrete input (keys, clicks) is drawn on the next frame.
        let had_input = !self.input.keys.is_empty() || !self.input.pressed.is_empty() || !self.input.released.is_empty();
        self.input.end_frame();
        let gpu = g.gpu.as_ref().expect("checked above");
        let surface = self.surface.as_mut().expect("checked above");
        match surface.render(gpu, &mut g.res, &self.scene, self.scale) {
            RenderOutcome::Presented => {}
            RenderOutcome::Skipped => p.draw_skipped(self.id),
        }
        if self.last_cursor != Some(self.ui.cursor) && self.input.pointer_inside {
            p.set_cursor(self.ui.cursor);
            self.last_cursor = Some(self.ui.cursor);
        }
        if !self.input.pointer_inside {
            self.last_cursor = None;
        }
        if self.ui.wants_frame() || had_input {
            p.request_redraw(self.id);
        } else if let Some(secs) = self.ui.redraw_in() {
            let ms = (secs * 1000.0).ceil() as u64;
            p.set_timer(timer_id(self.id), std::time::Duration::from_millis(ms.max(1)));
            self.ui.take_redraw_deadline();
        }
        self.frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        std::mem::take(&mut self.ui.requests)
    }

    /// Apply window-management requests directly; returns the rest for the application.
    pub fn apply_requests(&mut self, p: &mut Platform, reqs: Vec<Request>) -> Vec<Request> {
        let mut rest = Vec::new();
        for r in reqs {
            match r {
                Request::BeginMove => p.begin_move(self.id),
                Request::BeginResize(e) => p.begin_resize(self.id, e),
                Request::Minimize => p.minimize(self.id),
                Request::ToggleMaximize => {
                    let m = p.window_state(self.id).maximized;
                    p.set_maximized(self.id, !m)
                }
                Request::SetFullscreen(on) => p.set_fullscreen(self.id, on),
                Request::SetTitle(t) => p.set_title(self.id, &t),
                Request::SetClipboard(data) => p.set_clipboard(data),
                Request::SetBlurRegion(rects) => p.set_blur_region(self.id, &rects),
                other => rest.push(other),
            }
        }
        rest
    }

    /// Drop the GPU surface before the platform window is destroyed.
    pub fn destroy(&mut self, p: &mut Platform) {
        self.surface = None;
        p.cancel_timer(timer_id(self.id));
        p.destroy(self.id);
    }
}

/// Timer id used for deferred redraws of a window.
pub fn timer_id(win: WindowId) -> u64 {
    (1u64 << 63) | win
}

/// If `id` is a deferred-redraw timer, the window it belongs to.
pub fn timer_window(id: u64) -> Option<WindowId> {
    if id & (1u64 << 63) != 0 { Some(id & !(1u64 << 63)) } else { None }
}
