include!("../../common/metrics.rs");
use metrics::*;

use bytemuck::{Pod, Zeroable};
use glyphon::{
    cosmic_text::Align, Attrs, Buffer, Cache, Color, Family, FontSystem, Metrics, Resolution,
    Shaping, SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport,
};
use std::sync::Arc;
use std::time::Instant;
use wgpu::util::DeviceExt;
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct RectInst {
    rect: [f32; 4],
    fill: [f32; 4],
    border: [f32; 4],
    params: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Pod, Zeroable)]
struct PostU {
    texel: [f32; 2],
    dir: [f32; 2],
    panel: [f32; 4],
    screen: [f32; 2],
    _p: [f32; 2],
    tint: [f32; 4],
    edge: [f32; 4],
}

const MAX_RECTS: usize = 4096;

fn lin(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}
fn lin4(r: f32, g: f32, b: f32, a: f32) -> [f32; 4] {
    [lin(r), lin(g), lin(b), a]
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    rect_pipe: wgpu::RenderPipeline,
    rect_bg: wgpu::BindGroup,
    rect_globals: wgpu::Buffer,
    inst_buf: wgpu::Buffer,
    post_bgl: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    down_pipe: wgpu::RenderPipeline,
    blur_pipe: wgpu::RenderPipeline,
    comp_pipe: wgpu::RenderPipeline,
    post_u: [wgpu::Buffer; 4], // down, blurH, blurV, comp
    targets: Option<Targets>,
    font_system: FontSystem,
    swash: SwashCache,
    viewport: Viewport,
    atlas: TextAtlas,
    scene_text: TextRenderer,
    panel_text: TextRenderer,
    labels: Vec<Option<[Buffer; 2]>>,
    acq_waits: Vec<f64>,
    adapter_desc: String,
    present_ms: Vec<f64>,
    sidebar: Vec<Buffer>,
    window: Arc<Window>,
}

struct Targets {
    a: wgpu::TextureView,
    bgs: [wgpu::BindGroup; 4],
    b: wgpu::TextureView,
    c: wgpu::TextureView,
    w: u32,
    h: u32,
}

impl Gpu {
    fn make_targets(&mut self) {
        let (w, h) = (self.config.width.max(1), self.config.height.max(1));
        let (bw, bh) = ((w / 4).max(1), (h / 4).max(1));
        let mk = |w, h, label| {
            self.device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.config.format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                })
                .create_view(&Default::default())
        };
        let a = mk(w, h, "scene");
        let b = mk(bw, bh, "blurB");
        let c = mk(bw, bh, "blurC");
        let panel = [0.0, 0.0, PANEL_W * self.window.scale_factor() as f32, h as f32];
        let tint = lin4(0.93, 0.93, 0.95, 0.55);
        let edge = lin4(0.78, 0.78, 0.80, 1.0);
        let base = PostU { texel: [0.0; 2], dir: [0.0; 2], panel, screen: [w as f32, h as f32], _p: [0.0; 2], tint, edge };
        let us = [
            PostU { texel: [1.0 / w as f32, 1.0 / h as f32], ..base },
            PostU { texel: [1.0 / bw as f32, 1.0 / bh as f32], dir: [1.0, 0.0], ..base },
            PostU { texel: [1.0 / bw as f32, 1.0 / bh as f32], dir: [0.0, 1.0], ..base },
            base,
        ];
        for (buf, u) in self.post_u.iter().zip(us.iter()) {
            self.queue.write_buffer(buf, 0, bytemuck::bytes_of(u));
        }
        let bg = |src: &wgpu::TextureView, blur: &wgpu::TextureView, ub: &wgpu::Buffer| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &self.post_bgl,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: ub.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(blur) },
                ],
            })
        };
        let bgs = [
            bg(&a, &c, &self.post_u[0]), // A -> B
            bg(&b, &a, &self.post_u[1]), // B -> C (H)
            bg(&c, &a, &self.post_u[2]), // C -> B (V)
            bg(&a, &b, &self.post_u[3]), // composite
        ];
        self.queue.write_buffer(&self.rect_globals, 0, bytemuck::cast_slice(&[w as f32, h as f32, 0.0, 0.0]));
        self.viewport.update(&self.queue, Resolution { width: w, height: h });
        self.targets = Some(Targets { a, bgs, b, c, w, h });
    }

    fn render(&mut self, rec: &mut Recorder) {
        let t_start = Instant::now();
        let scale = self.window.scale_factor() as f32;
        if self.targets.as_ref().map(|t| (t.w, t.h)) != Some((self.config.width, self.config.height)) {
            self.make_targets();
        }

        // ---- build scene (virtualized: only visible rows) ----
        let ch = content_height();
        let scroll = (rec.anim_time() * SCROLL_SPEED) % ch;
        let view_h = self.config.height as f32 / scale;
        let first_row = (scroll / CELL_H).floor() as usize;
        let n_rows = (view_h / CELL_H).ceil() as usize + 1;
        let mut rects: Vec<RectInst> = Vec::with_capacity(256);
        let mut visible: Vec<(usize, f32, f32)> = Vec::with_capacity(128);
        let border = lin4(0.0, 0.0, 0.0, 0.18);
        for r in first_row..first_row + n_rows {
            let row = r % rows(); // wrap around
            let y = r as f32 * CELL_H - scroll + 8.0;
            for col in 0..COLS {
                let i = row * COLS + col;
                if i >= TILE_COUNT {
                    break;
                }
                let x = GRID_PAD_X + col as f32 * CELL_W + (CELL_W - TILE) / 2.0;
                let c = tile_color(i);
                rects.push(RectInst {
                    rect: [x * scale, y * scale, TILE * scale, TILE * scale],
                    fill: lin4(c[0], c[1], c[2], 1.0),
                    border,
                    params: [10.0 * scale, 1.0 * scale, 0.0, 0.0],
                });
                visible.push((i, x - (CELL_W - TILE) / 2.0, y + TILE + 4.0));
            }
        }
        // ---- text: lazily shaped + cached per tile ----
        for &(i, _, _) in &visible {
            if self.labels[i].is_none() {
                let mk = |fs: &mut FontSystem, s: &str, size: f32| {
                    let mut b = Buffer::new(fs, Metrics::new(size * scale, (size + 3.0) * scale));
                    b.set_size(Some(CELL_W * scale), Some((size + 4.0) * scale));
                    b.set_text(s, &Attrs::new().family(Family::SansSerif), Shaping::Advanced, Some(Align::Center));
                    b.shape_until_scroll(fs, false);
                    b
                };
                let a = mk(&mut self.font_system, &file_name(i), 12.0);
                let b = mk(&mut self.font_system, &file_size(i), 11.0);
                self.labels[i] = Some([a, b]);
            }
        }
        let (w, h) = (self.config.width as i32, self.config.height as i32);
        let full = TextBounds { left: 0, top: 0, right: w, bottom: h };
        let mut areas = Vec::with_capacity(visible.len() * 2);
        for &(i, x, y) in &visible {
            let [a, b] = self.labels[i].as_ref().unwrap();
            areas.push(TextArea { buffer: a, left: x * scale, top: y * scale, scale: 1.0, bounds: full, default_color: Color::rgb(30, 30, 30), custom_glyphs: &[] });
            areas.push(TextArea { buffer: b, left: x * scale, top: (y + 16.0) * scale, scale: 1.0, bounds: full, default_color: Color::rgb(120, 120, 125), custom_glyphs: &[] });
        }
        self.scene_text
            .prepare(&self.device, &self.queue, &mut self.font_system, &mut self.atlas, &self.viewport, areas, &mut self.swash)
            .unwrap();
        let side_areas = self.sidebar.iter().enumerate().map(|(k, b)| TextArea {
            buffer: b,
            left: 20.0 * scale,
            top: (52.0 + k as f32 * 28.0) * scale,
            scale: 1.0,
            bounds: full,
            default_color: if k == 0 { Color::rgb(130, 130, 135) } else { Color::rgb(20, 20, 20) },
            custom_glyphs: &[],
        });
        self.panel_text
            .prepare(&self.device, &self.queue, &mut self.font_system, &mut self.atlas, &self.viewport, side_areas, &mut self.swash)
            .unwrap();
        self.queue.write_buffer(&self.inst_buf, 0, bytemuck::cast_slice(&rects));

        // ---- acquire ----
        let t_acq = Instant::now();
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) => f,
            wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&self.device, &self.config);
                self.window.request_redraw();
                return;
            }
            _ => {
                self.window.request_redraw();
                return;
            }
        };
        let acq_wait = t_acq.elapsed();
        let view = frame.texture.create_view(&Default::default());
        let t = self.targets.as_ref().unwrap();
        let mut enc = self.device.create_command_encoder(&Default::default());
        fn att(v: &wgpu::TextureView, clear: wgpu::Color) -> [Option<wgpu::RenderPassColorAttachment<'_>>; 1] {
            [Some(wgpu::RenderPassColorAttachment {
                view: v,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(clear), store: wgpu::StoreOp::Store },
            })]
        }
        let bgc = wgpu::Color { r: lin(0.97) as f64, g: lin(0.97) as f64, b: lin(0.98) as f64, a: 1.0 };
        // 1. scene -> A
        {
            let a = att(&t.a, bgc);
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &a,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&self.rect_pipe);
            p.set_bind_group(0, &self.rect_bg, &[]);
            p.set_vertex_buffer(0, self.inst_buf.slice(..));
            p.draw(0..4, 0..rects.len() as u32);
            self.scene_text.render(&self.atlas, &self.viewport, &mut p).unwrap();
        }
        // 2-4. downsample, blur H, blur V
        let passes: [(&wgpu::TextureView, &wgpu::RenderPipeline, usize); 3] =
            [(&t.b, &self.down_pipe, 0), (&t.c, &self.blur_pipe, 1), (&t.b, &self.blur_pipe, 2)];
        for (dst, pipe, bgi) in passes {
            let a = att(dst, wgpu::Color::BLACK);
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post"),
                color_attachments: &a,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(pipe);
            p.set_bind_group(0, &t.bgs[bgi], &[]);
            p.draw(0..3, 0..1);
        }
        // 5. composite -> swapchain, then sidebar text on top
        {
            let a = att(&view, wgpu::Color::BLACK);
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("comp"),
                color_attachments: &a,
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            p.set_pipeline(&self.comp_pipe);
            p.set_bind_group(0, &t.bgs[3], &[]);
            p.draw(0..3, 0..1);
            self.panel_text.render(&self.atlas, &self.viewport, &mut p).unwrap();
        }
        self.queue.submit(Some(enc.finish()));
        self.window.pre_present_notify();
        let t_pres = Instant::now();
        self.queue.present(frame);
        let now = Instant::now();
        self.present_ms.push((now - t_pres).as_secs_f64() * 1e3);
        rec.cpu_frame(now - t_start - acq_wait);
        rec.frame_at(now);
        self.acq_waits.push((acq_wait.as_secs_f64()) * 1e3);
        self.atlas.trim();
    }
}

struct App {
    rec: Recorder,
    gpu: Option<Gpu>,
}

fn build_gpu(window: Arc<Window>, el: &ActiveEventLoop) -> Gpu {
    // Vulkan by default; WGPU_BACKEND=gl selects GLES/EGL (on this machine: Mesa iris on the Intel iGPU)
    let instance = wgpu::Instance::new(
        wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_with_display_handle(Box::new(el.owned_display_handle()))
        }
        .with_env(),
    );
    let surface = instance.create_surface(window.clone()).unwrap();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let info = adapter.get_info();
    let adapter_desc = format!("\"{} / {:?} / {}\"", info.name, info.backend, info.driver_info).replace('\\', "");
    let size = window.inner_size();
    let caps = surface.get_capabilities(&adapter);
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|f| *f == wgpu::TextureFormat::Bgra8UnormSrgb)
        .unwrap_or_else(|| caps.formats.iter().copied().find(|f| f.is_srgb()).unwrap_or(caps.formats[0]));
    let mut config = surface.get_default_config(&adapter, size.width.max(1), size.height.max(1)).unwrap();
    config.format = format;
    config.present_mode = match std::env::var("BENCH_PRESENT").as_deref() {
        Ok("mailbox") => wgpu::PresentMode::Mailbox,
        Ok("immediate") => wgpu::PresentMode::Immediate,
        Ok("fifo_relaxed") => wgpu::PresentMode::FifoRelaxed,
        _ => wgpu::PresentMode::Fifo,
    };
    eprintln!("present modes supported: {:?}, using {:?}", caps.present_modes, config.present_mode);
    config.desired_maximum_frame_latency = 2;
    surface.configure(&device, &config);

    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("shaders"),
        source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
    });
    let rect_globals = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None,
        contents: bytemuck::cast_slice(&[1.0f32, 1.0, 0.0, 0.0]),
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
    });
    let rect_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility: wgpu::ShaderStages::VERTEX,
            ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
            count: None,
        }],
    });
    let rect_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &rect_bgl,
        entries: &[wgpu::BindGroupEntry { binding: 0, resource: rect_globals.as_entire_binding() }],
    });
    let rect_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&rect_bgl)],
        immediate_size: 0,
    });
    let blend = Some(wgpu::BlendState::ALPHA_BLENDING);
    let rect_pipe = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("rect"),
        layout: Some(&rect_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_rect"),
            compilation_options: Default::default(),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: std::mem::size_of::<RectInst>() as u64,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4],
            })],
        },
        primitive: wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() },
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_rect"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let inst_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (MAX_RECTS * std::mem::size_of::<RectInst>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            tex_entry(0),
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            },
            tex_entry(3),
        ],
    });
    let post_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&post_bgl)],
        immediate_size: 0,
    });
    let post_pipe = |fs: &str| {
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(fs),
            layout: Some(&post_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs_full"), compilation_options: Default::default(), buffers: &[] },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        })
    };
    let down_pipe = post_pipe("fs_down");
    let blur_pipe = post_pipe("fs_blur");
    let comp_pipe = post_pipe("fs_comp");
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        address_mode_u: wgpu::AddressMode::ClampToEdge,
        address_mode_v: wgpu::AddressMode::ClampToEdge,
        ..Default::default()
    });
    let mk_u = || {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: std::mem::size_of::<PostU>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let post_u = [mk_u(), mk_u(), mk_u(), mk_u()];

    // text
    let mut font_system = FontSystem::new();
    let swash = SwashCache::new();
    let cache = Cache::new(&device);
    let viewport = Viewport::new(&device, &cache);
    let mut atlas = TextAtlas::new(&device, &queue, &cache, format);
    let scene_text = TextRenderer::new(&mut atlas, &device, Default::default(), None);
    let panel_text = TextRenderer::new(&mut atlas, &device, Default::default(), None);
    let scale = window.scale_factor() as f32;
    let sidebar = SIDEBAR_ITEMS
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let size = if k == 0 { 11.0 } else { 13.0 };
            let mut b = Buffer::new(&mut font_system, Metrics::new(size * scale, (size + 4.0) * scale));
            b.set_size(Some(220.0 * scale), Some(20.0 * scale));
            let attrs = Attrs::new().family(Family::SansSerif);
            b.set_text(s, &attrs, Shaping::Advanced, None);
            b.shape_until_scroll(&mut font_system, false);
            b
        })
        .collect();

    Gpu {
        device,
        queue,
        surface,
        config,
        rect_pipe,
        rect_bg,
        rect_globals,
        inst_buf,
        post_bgl,
        sampler,
        down_pipe,
        blur_pipe,
        comp_pipe,
        post_u,
        targets: None,
        font_system,
        swash,
        viewport,
        atlas,
        scene_text,
        panel_text,
        labels: (0..TILE_COUNT).map(|_| None).collect(),
        sidebar,
        window,
        acq_waits: Vec::with_capacity(4096),
        adapter_desc,
        present_ms: Vec::with_capacity(4096),
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.gpu.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("bench-wgpu_raw")
            .with_inner_size(LogicalSize::new(WIN_W as f64, WIN_H as f64))
            .with_resizable(false);
        let window = Arc::new(el.create_window(attrs).unwrap());
        self.gpu = Some(build_gpu(window.clone(), el));
        window.request_redraw();
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(gpu) = self.gpu.as_mut() else { return };
        match event {
            WindowEvent::Resized(s) => {
                gpu.config.width = s.width.max(1);
                gpu.config.height = s.height.max(1);
                gpu.surface.configure(&gpu.device, &gpu.config);
                gpu.window.request_redraw();
            }
            WindowEvent::CloseRequested => el.exit(),
            WindowEvent::RedrawRequested => {
                gpu.render(&mut self.rec);
                if self.rec.finished() {
                    let sz = gpu.window.inner_size();
                    self.rec.extra.push(("window_px".into(), format!("[{},{}]", sz.width, sz.height)));
                    self.rec.extra.push(("scale_factor".into(), format!("{}", gpu.window.scale_factor())));
                    self.rec.extra.push(("acquire_wait_ms".into(), stats(&gpu.acq_waits)));
                    self.rec.extra.push(("adapter".into(), gpu.adapter_desc.clone()));
                    self.rec.extra.push(("present_call_ms".into(), stats(&gpu.present_ms)));
                    self.rec.extra.push(("present_mode".into(), format!("\"{:?}\"", gpu.config.present_mode)));
                    let shaped = gpu.labels.iter().filter(|l| l.is_some()).count();
                    self.rec.extra.push(("tiles_shaped".into(), shaped.to_string()));
                    self.rec.report();
                    el.exit();
                } else {
                    gpu.window.request_redraw();
                }
            }
            _ => {}
        }
    }
}

fn main() {
    let rec = Recorder::new("wgpu_raw");
    let el = EventLoop::new().unwrap();
    el.set_control_flow(ControlFlow::Wait);
    let mut app = App { rec, gpu: None };
    el.run_app(&mut app).unwrap();
    // flush + skip slow teardown
    std::process::exit(0);
}
