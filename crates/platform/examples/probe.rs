//! Platform probe: opens a translucent window, prints the backend and its capabilities, measures
//! the frame clock for two seconds and exits.
//!
//! ```sh
//! cargo run -p platform --example probe                         # auto (Wayland if available)
//! MACSUITE_BACKEND=x11 cargo run -p platform --example probe    # force X11 / Xwayland
//! ```

use platform::{App, CursorIcon, Event, Platform, WindowId, WindowOptions};
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use std::time::{Duration, Instant};

const QUIT_TIMER: u64 = 1;
const RUN_FOR: Duration = Duration::from_secs(2);

/// Display handle wrapper for wgpu's GL backend (EGL needs the display to enumerate adapters).
#[derive(Debug)]
struct DisplayRef(RawDisplayHandle);
// SAFETY: the display connection outlives every wgpu object of this example.
unsafe impl Send for DisplayRef {}
unsafe impl Sync for DisplayRef {}
impl HasDisplayHandle for DisplayRef {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: see the type documentation.
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(self.0) })
    }
}

struct Gpu {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
}

struct Probe {
    win: WindowId,
    gpu: Option<Gpu>,
    size: (u32, u32, f32),
    frames: u32,
    first_draw: Option<Instant>,
    started: Instant,
    reported: bool,
    exit: bool,
}

impl Probe {
    fn init_gpu(&mut self, p: &Platform) -> Result<(), String> {
        let (display, window) = p.raw_handles(self.win).ok_or("no raw handles")?;
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(DisplayRef(display))).with_env();
        if desc.backends == wgpu::Backends::all() || desc.backends.is_empty() {
            desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
        }
        let instance = wgpu::Instance::new(desc);
        // SAFETY: the window outlives the surface (the process exits before destroying it).
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: Some(display), raw_window_handle: window })
        }
        .map_err(|e| e.to_string())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let info = adapter.get_info();
        println!("gpu: {} ({:?})", info.name, info.backend);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let caps = surface.get_capabilities(&adapter);
        let alpha_mode = [wgpu::CompositeAlphaMode::PreMultiplied, wgpu::CompositeAlphaMode::Inherit]
            .into_iter()
            .find(|m| caps.alpha_modes.contains(m))
            .unwrap_or(caps.alpha_modes[0]);
        println!("surface alpha modes {:?} -> {:?}", caps.alpha_modes, alpha_mode);
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: caps.formats[0],
            width: 1,
            height: 1,
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        self.gpu = Some(Gpu { surface, device, queue, config });
        Ok(())
    }

    fn draw(&mut self, p: &mut Platform) {
        let (w, h, s) = self.size;
        let Some(g) = &mut self.gpu else {
            p.draw_skipped(self.win);
            return;
        };
        let (pw, ph) = (((w as f32) * s).round().max(1.0) as u32, ((h as f32) * s).round().max(1.0) as u32);
        if (g.config.width, g.config.height) != (pw, ph) {
            g.config.width = pw;
            g.config.height = ph;
            g.surface.configure(&g.device, &g.config);
        }
        let frame = match g.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            other => {
                eprintln!("surface: {other:?}");
                g.surface.configure(&g.device, &g.config);
                p.draw_skipped(self.win);
                return;
            }
        };
        let view = frame.texture.create_view(&Default::default());
        let mut enc = g.device.create_command_encoder(&Default::default());
        {
            // Premultiplied translucent blue: shows whether per-pixel alpha is composited.
            let a = 0.75;
            let _pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.1 * a, g: 0.3 * a, b: 0.8 * a, a }), store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
        }
        g.queue.submit([enc.finish()]);
        g.queue.present(frame);
        self.frames += 1;
        self.first_draw.get_or_insert_with(Instant::now);
        // Keep drawing to measure the frame clock.
        p.request_redraw(self.win);
    }
}

impl App for Probe {
    fn event(&mut self, p: &mut Platform, ev: Event) {
        match ev {
            Event::Configure { win, width, height, scale, state } if win == self.win => {
                self.size = (width, height, scale);
                if !self.reported {
                    self.reported = true;
                    println!("backend: {}", p.backend_name());
                    println!("capabilities: {:#?}", p.capabilities());
                    println!("configure: {width}x{height} @ {scale} {state:?}");
                    if let Err(e) = self.init_gpu(p) {
                        eprintln!("gpu init failed: {e}");
                    }
                    p.set_blur_region(win, &[(0.0, 0.0, width as f32, height as f32)]);
                    p.set_cursor(CursorIcon::Pointer);
                    p.export_handle(win);
                    p.set_clipboard(vec![("text/plain;charset=utf-8".into(), b"macsuite probe".to_vec())]);
                    p.request_clipboard("text/plain;charset=utf-8", 7);
                    p.set_timer(QUIT_TIMER, RUN_FOR);
                }
                p.request_redraw(win);
            }
            Event::Draw { win } if win == self.win => self.draw(p),
            Event::WindowHandleExported { handle, .. } => println!("exported handle: {handle}"),
            Event::ClipboardMimes { mimes } => println!("clipboard mimes: {mimes:?}"),
            Event::ClipboardData { mime, data, request } => {
                println!("clipboard data #{request} {mime}: {:?}", String::from_utf8_lossy(&data))
            }
            Event::KeyboardFocus { focused, .. } => println!("keyboard focus: {focused}"),
            Event::CloseRequested { .. } => self.exit = true,
            Event::Timer { id: QUIT_TIMER } => {
                let secs = self.first_draw.map(|t| t.elapsed().as_secs_f32()).unwrap_or(0.0);
                let fps = if secs > 0.0 { self.frames.saturating_sub(1) as f32 / secs } else { 0.0 };
                println!("frames: {} in {:.2}s ({fps:.1} fps), window open {:.2}s", self.frames, secs, self.started.elapsed().as_secs_f32());
                self.exit = true;
            }
            _ => {}
        }
    }

    fn should_exit(&self) -> bool {
        self.exit
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let result = Platform::run(|p| {
        let win = p.create_window(&WindowOptions {
            title: "MacSuite platform probe".into(),
            app_id: "dev.macsuite.PlatformProbe".into(),
            width: 360,
            height: 240,
            min_size: (200, 120),
            parent: None,
            modal: false,
            position: None,
        });
        Ok(Probe { win, gpu: None, size: (360, 240, 1.0), frames: 0, first_draw: None, started: Instant::now(), reported: false, exit: false })
    });
    if let Err(e) = result {
        eprintln!("probe: {e}");
        std::process::exit(1);
    }
}
