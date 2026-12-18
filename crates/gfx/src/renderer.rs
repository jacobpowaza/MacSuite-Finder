//! wgpu device, pipelines and per-window surfaces.

use crate::geom::Rect;
use crate::resources::{ImageLoc, Resources, StandaloneTexture};
use crate::scene::{GlassInstance, Layer, PrimInstance, Scene, TexRef};
use ahash::AHashMap;
use bytemuck::{Pod, Zeroable};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use std::time::Instant;

#[derive(Debug, thiserror::Error)]
pub enum GfxError {
    #[error("no suitable GPU adapter: {0}")]
    Adapter(String),
    #[error("device request failed: {0}")]
    Device(String),
    #[error("surface creation failed: {0}")]
    Surface(String),
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Globals {
    viewport: [f32; 2],
    scale: f32,
    time: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BlurParams {
    texel: [f32; 2],
    offset: f32,
    _pad: f32,
}

/// Shared GPU state: device, queue and pipelines.
pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub format: wgpu::TextureFormat,
    prim_pipeline: wgpu::RenderPipeline,
    erase_pipeline: wgpu::RenderPipeline,
    glass_pipeline: wgpu::RenderPipeline,
    blur_down: wgpu::RenderPipeline,
    blur_up: wgpu::RenderPipeline,
    copy_pipeline: wgpu::RenderPipeline,
    globals_layout: wgpu::BindGroupLayout,
    tex_layout: wgpu::BindGroupLayout,
    blur_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    dummy_view: wgpu::TextureView,
    start: Instant,
}

const PRIM_ATTRS: [wgpu::VertexAttribute; 10] = wgpu::vertex_attr_array![
    0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Float32x4, 4 => Float32x4,
    5 => Float32x4, 6 => Float32x4, 7 => Float32x4, 8 => Float32x4, 9 => Float32x4
];

fn shader(device: &wgpu::Device, label: &str, src: &str, with_common: bool) -> wgpu::ShaderModule {
    let code = if with_common { format!("{}\n{}", include_str!("shaders/common.wgsl"), src) } else { src.to_string() };
    device.create_shader_module(wgpu::ShaderModuleDescriptor { label: Some(label), source: wgpu::ShaderSource::Wgsl(code.into()) })
}

const PREMUL_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
    alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::One, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
};

/// The Wayland display handle, shareable with wgpu. The `wl_display` lives as long as the
/// platform connection, which outlives every GPU object.
#[derive(Debug)]
struct DisplayRef(RawDisplayHandle);
// SAFETY: a wl_display pointer may be used from any thread (libwayland is thread safe) and is
// valid for the lifetime of the process' connection.
unsafe impl Send for DisplayRef {}
unsafe impl Sync for DisplayRef {}
impl raw_window_handle::HasDisplayHandle for DisplayRef {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: see the type documentation.
        Ok(unsafe { raw_window_handle::DisplayHandle::borrow_raw(self.0) })
    }
}

/// Pick the GPU to render with.
///
/// On hybrid machines the display is usually scanned out by the integrated GPU; rendering on a
/// discrete GPU then costs a cross-GPU copy every frame and lets the discrete GPU drop into
/// power-saving clocks that miss high refresh rate deadlines. So: prefer an integrated GPU that
/// can present to the surface (any backend; Vulkan over GL when both exist), then discrete, never
/// a software rasterizer unless nothing else works. `MACSUITE_GPU=discrete|integrated|cpu|<name
/// substring>` overrides the choice.
fn pick_adapter(instance: &wgpu::Instance, backends: wgpu::Backends, surface: &wgpu::Surface) -> Result<wgpu::Adapter, GfxError> {
    let adapters = pollster::block_on(instance.enumerate_adapters(backends));
    let pref = std::env::var("MACSUITE_GPU").ok().map(|s| s.to_ascii_lowercase());
    let mut best: Option<(i32, wgpu::Adapter)> = None;
    for a in adapters {
        if !a.is_surface_supported(surface) {
            continue;
        }
        let info = a.get_info();
        log::debug!("adapter candidate: {} {:?} {:?}", info.name, info.device_type, info.backend);
        let mut score = match info.device_type {
            wgpu::DeviceType::IntegratedGpu => 300,
            wgpu::DeviceType::DiscreteGpu => 200,
            wgpu::DeviceType::VirtualGpu => 100,
            wgpu::DeviceType::Other => 50,
            wgpu::DeviceType::Cpu => -1000,
        };
        if info.backend == wgpu::Backend::Vulkan {
            score += 10;
        }
        if let Some(p) = &pref {
            let hit = match p.as_str() {
                "discrete" => info.device_type == wgpu::DeviceType::DiscreteGpu,
                "integrated" => info.device_type == wgpu::DeviceType::IntegratedGpu,
                "cpu" => info.device_type == wgpu::DeviceType::Cpu,
                "vulkan" => info.backend == wgpu::Backend::Vulkan,
                "gl" => info.backend == wgpu::Backend::Gl,
                name => info.name.to_ascii_lowercase().contains(name),
            };
            if hit {
                score += 5000;
            }
        }
        if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
            best = Some((score, a));
        }
    }
    best.map(|(_, a)| a).ok_or_else(|| GfxError::Adapter("no GPU adapter can present to this window".into()))
}

impl Gpu {
    /// Create the device. `window` is used to pick an adapter able to present to it; the
    /// returned surface belongs to that window.
    ///
    /// # Safety
    /// The handles must stay valid until the returned surface (and any later surface) is dropped.
    pub unsafe fn new(display: RawDisplayHandle, window: RawWindowHandle) -> Result<(Gpu, wgpu::Surface<'static>), GfxError> {
        // The GL backend (EGL on Wayland) needs the display to enumerate adapters at all.
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(DisplayRef(display))).with_env();
        if desc.backends == wgpu::Backends::all() || desc.backends.is_empty() {
            desc.backends = wgpu::Backends::VULKAN | wgpu::Backends::GL;
        }
        let backends = desc.backends;
        let instance = wgpu::Instance::new(desc);
        let surface = unsafe {
            instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: Some(display), raw_window_handle: window })
        }
        .map_err(|e| GfxError::Surface(e.to_string()))?;
        let adapter = pick_adapter(&instance, backends, &surface)?;
        let info = adapter.get_info();
        log::info!("gpu: {} ({:?}, {})", info.name, info.backend, info.driver);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("macsuite"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .map_err(|e| GfxError::Device(e.to_string()))?;

        let caps = surface.get_capabilities(&adapter);
        // Blend in sRGB-encoded space like AppKit: prefer a non-sRGB 8-bit format.
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| matches!(f, wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Rgba8Unorm))
            .unwrap_or(caps.formats[0]);

        let globals_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("globals"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                count: None,
            }],
        });
        let tex_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false },
            count: None,
        };
        let samp_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        };
        let tex_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("textures"),
            entries: &[tex_entry(0), tex_entry(1), samp_entry(2)],
        });
        let blur_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blur"),
            entries: &[
                tex_entry(0),
                samp_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None },
                    count: None,
                },
            ],
        });

        let prim_mod = shader(&device, "prim", include_str!("shaders/prim.wgsl"), true);
        let glass_mod = shader(&device, "glass", include_str!("shaders/glass.wgsl"), true);
        let blur_mod = shader(&device, "blur", include_str!("shaders/blur.wgsl"), false);

        let inst_layout = |stride| wgpu::VertexBufferLayout { array_stride: stride, step_mode: wgpu::VertexStepMode::Instance, attributes: &PRIM_ATTRS };
        let target = [Some(wgpu::ColorTargetState { format, blend: Some(PREMUL_BLEND), write_mask: wgpu::ColorWrites::ALL })];
        let strip = wgpu::PrimitiveState { topology: wgpu::PrimitiveTopology::TriangleStrip, ..Default::default() };

        let main_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("main"),
            bind_group_layouts: &[Some(&globals_layout), Some(&tex_layout)],
            immediate_size: 0,
        });
        let prim_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("prim"),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState {
                module: &prim_mod,
                entry_point: Some("vs"),
                buffers: &[Some(inst_layout(std::mem::size_of::<PrimInstance>() as u64))],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState { module: &prim_mod, entry_point: Some("fs"), targets: &target, compilation_options: Default::default() }),
            primitive: strip,
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let erase_blend = wgpu::BlendState {
            color: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
            alpha: wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Zero, dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha, operation: wgpu::BlendOperation::Add },
        };
        let erase_target = [Some(wgpu::ColorTargetState { format, blend: Some(erase_blend), write_mask: wgpu::ColorWrites::ALL })];
        let erase_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("erase"),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState {
                module: &prim_mod,
                entry_point: Some("vs"),
                buffers: &[Some(inst_layout(std::mem::size_of::<PrimInstance>() as u64))],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState { module: &prim_mod, entry_point: Some("fs"), targets: &erase_target, compilation_options: Default::default() }),
            primitive: strip,
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let glass_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("glass"),
            layout: Some(&main_layout),
            vertex: wgpu::VertexState {
                module: &glass_mod,
                entry_point: Some("vs"),
                buffers: &[Some(inst_layout(std::mem::size_of::<GlassInstance>() as u64))],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState { module: &glass_mod, entry_point: Some("fs"), targets: &target, compilation_options: Default::default() }),
            primitive: strip,
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let blur_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("blur"), bind_group_layouts: &[Some(&blur_layout)], immediate_size: 0 });
        let fs_pipe = |entry: &str, blend: Option<wgpu::BlendState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&blur_pl),
                vertex: wgpu::VertexState { module: &blur_mod, entry_point: Some("vs"), buffers: &[], compilation_options: Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &blur_mod,
                    entry_point: Some(entry),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                    compilation_options: Default::default(),
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let blur_down = fs_pipe("fs_down", None);
        let blur_up = fs_pipe("fs_up", None);
        let copy_pipeline = fs_pipe("fs_copy", None);

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let dummy = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("dummy"),
            size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
                    texture_binding_view_dimension: None,
        });
        let dummy_view = dummy.create_view(&Default::default());

        Ok((
            Gpu {
                instance,
                adapter,
                device,
                queue,
                format,
                prim_pipeline,
                erase_pipeline,
                glass_pipeline,
                blur_down,
                blur_up,
                copy_pipeline,
                globals_layout,
                tex_layout,
                blur_layout,
                sampler,
                dummy_view,
                start: Instant::now(),
            },
            surface,
        ))
    }

    /// # Safety
    /// See [`Gpu::new`].
    pub unsafe fn create_surface(&self, display: RawDisplayHandle, window: RawWindowHandle) -> Result<wgpu::Surface<'static>, GfxError> {
        unsafe {
            self.instance
                .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle { raw_display_handle: Some(display), raw_window_handle: window })
        }
        .map_err(|e| GfxError::Surface(e.to_string()))
    }

    /// Upload pending atlas regions and standalone images.
    pub fn flush_resources(&self, res: &mut Resources) {
        res.mask.flush(&self.device, &self.queue, wgpu::TextureFormat::R8Unorm, "mask atlas");
        res.color.flush(&self.device, &self.queue, wgpu::TextureFormat::Rgba8Unorm, "color atlas");
        for p in res.pending.drain(..) {
            if !matches!(res.images.get(&p.key).map(|e| e.loc), Some(ImageLoc::Texture)) {
                continue;
            }
            let size = wgpu::Extent3d { width: p.w, height: p.h, depth_or_array_layers: 1 };
            let t = self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("image"),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                    texture_binding_view_dimension: None,
            });
            self.queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                &p.data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(p.w * 4), rows_per_image: None },
                size,
            );
            let view = t.create_view(&Default::default());
            res.textures.insert(p.key, StandaloneTexture { _tex: t, view });
        }
    }
}

struct Targets {
    w: u32,
    h: u32,
    main: wgpu::Texture,
    main_view: wgpu::TextureView,
    backdrop: wgpu::Texture,
    down: Vec<(wgpu::TextureView, u32, u32)>,
    up: Vec<(wgpu::TextureView, u32, u32)>,
    // bind groups: down[i] reads (i==0 ? main : down[i-1]); up[k] reads (k==last ? down[last] : up[k+1])
    down_bg: Vec<wgpu::BindGroup>,
    up_bg: Vec<wgpu::BindGroup>,
    copy_bg: wgpu::BindGroup,
    glass_bg: wgpu::BindGroup,
    _blur_bufs: Vec<wgpu::Buffer>,
}

const BLUR_LEVELS: usize = 4;

fn render_tex(device: &wgpu::Device, label: &str, w: u32, h: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: w.max(1), height: h.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
                    texture_binding_view_dimension: None,
    })
}

impl Targets {
    fn new(gpu: &Gpu, w: u32, h: u32) -> Targets {
        let d = &gpu.device;
        let f = gpu.format;
        let rt = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING;
        let main = render_tex(d, "main", w, h, f, rt | wgpu::TextureUsages::COPY_SRC);
        let main_view = main.create_view(&Default::default());
        let backdrop = render_tex(d, "backdrop", w, h, f, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST);
        let backdrop_view = backdrop.create_view(&Default::default());
        let mut down = Vec::new();
        let (mut lw, mut lh) = (w, h);
        for i in 0..BLUR_LEVELS {
            lw = (lw / 2).max(1);
            lh = (lh / 2).max(1);
            let t = render_tex(d, &format!("blur down {i}"), lw, lh, f, rt);
            down.push((t.create_view(&Default::default()), lw, lh));
        }
        let mut up = Vec::new();
        for (i, &(_, lw, lh)) in down.iter().enumerate().take(BLUR_LEVELS - 1) {
            let t = render_tex(d, &format!("blur up {i}"), lw, lh, f, rt);
            up.push((t.create_view(&Default::default()), lw, lh));
        }
        let mut bufs = Vec::new();
        let mut mk_bg = |src: &wgpu::TextureView, sw: u32, sh: u32, offset: f32| {
            let buf = d.create_buffer(&wgpu::BufferDescriptor {
                label: Some("blur params"),
                size: std::mem::size_of::<BlurParams>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            gpu.queue.write_buffer(&buf, 0, bytemuck::bytes_of(&BlurParams { texel: [1.0 / sw as f32, 1.0 / sh as f32], offset, _pad: 0.0 }));
            let bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("blur bg"),
                layout: &gpu.blur_layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: buf.as_entire_binding() },
                ],
            });
            bufs.push(buf);
            bg
        };
        let mut down_bg = Vec::new();
        for i in 0..BLUR_LEVELS {
            let (src, sw, sh) = if i == 0 { (&main_view, w, h) } else { (&down[i - 1].0, down[i - 1].1, down[i - 1].2) };
            down_bg.push(mk_bg(src, sw, sh, 1.6));
        }
        let mut up_bg = Vec::new();
        for k in 0..BLUR_LEVELS - 1 {
            let (src, sw, sh) = if k == BLUR_LEVELS - 2 { &down[BLUR_LEVELS - 1] } else { &up[k + 1] };
            up_bg.push(mk_bg(src, *sw, *sh, 1.6));
        }
        let copy_bg = mk_bg(&main_view, w, h, 0.0);
        let glass_bg = d.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("glass bg"),
            layout: &gpu.tex_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(&backdrop_view) },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&up[0].0) },
                wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
            ],
        });
        Targets { w, h, main, main_view, backdrop, down, up, down_bg, up_bg, copy_bg, glass_bg, _blur_bufs: bufs }
    }
}

/// Timing of the last rendered frame (CPU side).
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameStats {
    pub encode_us: u32,
    pub instances: u32,
    pub glass_layers: u32,
    pub draw_calls: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RenderOutcome {
    Presented,
    /// Surface lost/outdated or timed out; caller should simply request another frame.
    Skipped,
}

/// Per-window swapchain and render targets.
pub struct WindowSurface {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    configured: bool,
    targets: Option<Targets>,
    globals_buf: wgpu::Buffer,
    globals_bg: wgpu::BindGroup,
    inst_buf: Option<wgpu::Buffer>,
    glass_buf: Option<wgpu::Buffer>,
    inst_data: Vec<PrimInstance>,
    glass_data: Vec<GlassInstance>,
    pub stats: FrameStats,
    pub opaque: bool,
}

enum Op {
    Draw { batches: Vec<(u32, u32, TexRef)> },
    Erase { start: u32, end: u32 },
    Glass { start: u32, end: u32, bounds: Rect },
}

impl WindowSurface {
    pub fn new(gpu: &Gpu, surface: wgpu::Surface<'static>) -> WindowSurface {
        let caps = surface.get_capabilities(&gpu.adapter);
        let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PreMultiplied) {
            wgpu::CompositeAlphaMode::PreMultiplied
        } else if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Inherit) {
            // GL/EGL on Wayland: the EGL config carries alpha and Wayland treats it as
            // premultiplied, which is what we render.
            log::info!("surface alpha modes {:?}; using Inherit", caps.alpha_modes);
            wgpu::CompositeAlphaMode::Inherit
        } else {
            log::info!("surface alpha modes {:?}: no premultiplied mode; relying on the platform default", caps.alpha_modes);
            caps.alpha_modes[0]
        };
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) { wgpu::PresentMode::Mailbox } else { wgpu::PresentMode::Fifo };
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: gpu.format,
            width: 1,
            height: 1,
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode,
            view_formats: vec![],
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        let globals_buf = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: std::mem::size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let globals_bg = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("globals"),
            layout: &gpu.globals_layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: globals_buf.as_entire_binding() }],
        });
        WindowSurface {
            surface,
            opaque: alpha_mode == wgpu::CompositeAlphaMode::Opaque,
            config,
            configured: false,
            targets: None,
            globals_buf,
            globals_bg,
            inst_buf: None,
            glass_buf: None,
            inst_data: Vec::new(),
            glass_data: Vec::new(),
            stats: FrameStats::default(),
        }
    }

    pub fn resize(&mut self, gpu: &Gpu, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if self.configured && self.config.width == w && self.config.height == h {
            return;
        }
        self.config.width = w;
        self.config.height = h;
        self.surface.configure(&gpu.device, &self.config);
        self.configured = true;
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    fn ensure_buffer(device: &wgpu::Device, buf: &mut Option<wgpu::Buffer>, bytes: u64, label: &str) {
        let need = bytes.max(1024).next_power_of_two();
        if buf.as_ref().map(|b| b.size() < need).unwrap_or(true) {
            *buf = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: need,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
    }

    /// Render `scene` at `scale` device px per logical px and present.
    pub fn render(&mut self, gpu: &Gpu, res: &mut Resources, scene: &Scene, scale: f32) -> RenderOutcome {
        let t0 = Instant::now();
        gpu.flush_resources(res);
        if !self.configured {
            return RenderOutcome::Skipped;
        }
        let frame = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(f) | wgpu::CurrentSurfaceTexture::Suboptimal(f) => f,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(&gpu.device, &self.config);
                return RenderOutcome::Skipped;
            }
            other => {
                log::debug!("surface texture unavailable: {other:?}");
                return RenderOutcome::Skipped;
            }
        };
        let (w, h) = (self.config.width, self.config.height);
        if self.targets.as_ref().map(|t| t.w != w || t.h != h).unwrap_or(true) {
            self.targets = Some(Targets::new(gpu, w, h));
        }
        let targets = self.targets.as_ref().unwrap();

        // ---- build instance streams and ops
        self.inst_data.clear();
        self.glass_data.clear();
        let mut ops = Vec::new();
        for layer in &scene.layers {
            match layer {
                Layer::Draw(prims) => {
                    if prims.is_empty() {
                        continue;
                    }
                    let mut batches: Vec<(u32, u32, TexRef)> = Vec::new();
                    for p in prims {
                        let idx = self.inst_data.len() as u32;
                        self.inst_data.push(p.inst);
                        // Mask and None share any bind group; color textures need their own.
                        let needs = match p.tex {
                            TexRef::None | TexRef::Mask => None,
                            t => Some(t),
                        };
                        match batches.last_mut() {
                            Some(b) if b.1 == idx && (needs.is_none() || b.2 == needs.unwrap() || matches!(b.2, TexRef::None)) => {
                                b.1 = idx + 1;
                                if let Some(t) = needs {
                                    b.2 = t;
                                }
                            }
                            _ => batches.push((idx, idx + 1, needs.unwrap_or(TexRef::None))),
                        }
                    }
                    ops.push(Op::Draw { batches });
                }
                Layer::Erase(prims) => {
                    if prims.is_empty() {
                        continue;
                    }
                    let start = self.inst_data.len() as u32;
                    self.inst_data.extend(prims.iter().map(|p| p.inst));
                    ops.push(Op::Erase { start, end: self.inst_data.len() as u32 });
                }
                Layer::Glass(gs) => {
                    if gs.is_empty() {
                        continue;
                    }
                    let start = self.glass_data.len() as u32;
                    let mut bounds = Rect::ZERO;
                    for g in gs {
                        self.glass_data.push(g.inst);
                        bounds = bounds.union(&g.bounds);
                    }
                    ops.push(Op::Glass { start, end: self.glass_data.len() as u32, bounds });
                }
            }
        }

        let device = &gpu.device;
        if !self.inst_data.is_empty() {
            Self::ensure_buffer(device, &mut self.inst_buf, (self.inst_data.len() * std::mem::size_of::<PrimInstance>()) as u64, "instances");
            gpu.queue.write_buffer(self.inst_buf.as_ref().unwrap(), 0, bytemuck::cast_slice(&self.inst_data));
        }
        if !self.glass_data.is_empty() {
            Self::ensure_buffer(device, &mut self.glass_buf, (self.glass_data.len() * std::mem::size_of::<GlassInstance>()) as u64, "glass");
            gpu.queue.write_buffer(self.glass_buf.as_ref().unwrap(), 0, bytemuck::cast_slice(&self.glass_data));
        }
        let globals = Globals { viewport: [w as f32, h as f32], scale, time: gpu.start.elapsed().as_secs_f32() };
        gpu.queue.write_buffer(&self.globals_buf, 0, bytemuck::bytes_of(&globals));

        // ---- texture bind groups for this frame
        let mask_view = res.mask.pages.first().and_then(|p| p.view.as_ref()).unwrap_or(&gpu.dummy_view);
        let mut tex_bgs: AHashMap<TexRef, wgpu::BindGroup> = AHashMap::default();
        let mut bg_for = |t: TexRef| -> wgpu::BindGroup {
            tex_bgs
                .entry(t)
                .or_insert_with(|| {
                    let color_view = match t {
                        TexRef::ColorPage(i) => res.color.pages.get(i as usize).and_then(|p| p.view.as_ref()).unwrap_or(&gpu.dummy_view),
                        TexRef::Image(k) => res.textures.get(&k).map(|t| &t.view).unwrap_or(&gpu.dummy_view),
                        _ => res.color.pages.first().and_then(|p| p.view.as_ref()).unwrap_or(&gpu.dummy_view),
                    };
                    device.create_bind_group(&wgpu::BindGroupDescriptor {
                        label: Some("tex bg"),
                        layout: &gpu.tex_layout,
                        entries: &[
                            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(mask_view) },
                            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(color_view) },
                            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&gpu.sampler) },
                        ],
                    })
                })
                .clone()
        };

        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        let c = scene.clear.premul();
        let mut first = true;
        let mut draw_calls = 0u32;
        let mut glass_layers = 0u32;
        let load_op = |first: &mut bool| {
            if std::mem::replace(first, false) {
                wgpu::LoadOp::Clear(wgpu::Color { r: c[0] as f64, g: c[1] as f64, b: c[2] as f64, a: c[3] as f64 })
            } else {
                wgpu::LoadOp::Load
            }
        };
        let to_px = |r: &Rect, lw: u32, lh: u32, div: f32, margin: f32| -> Option<(u32, u32, u32, u32)> {
            let s = scale / div;
            let l = ((r.x - margin) * s).floor().max(0.0) as u32;
            let t = ((r.y - margin) * s).floor().max(0.0) as u32;
            let rr = ((r.right() + margin) * s).ceil().min(lw as f32) as u32;
            let b = ((r.bottom() + margin) * s).ceil().min(lh as f32) as u32;
            if rr <= l || b <= t { None } else { Some((l, t, rr - l, b - t)) }
        };

        for op in &ops {
            match op {
                Op::Draw { batches } => {
                    let bgs: Vec<wgpu::BindGroup> = batches.iter().map(|b| bg_for(b.2)).collect();
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("draw"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.main_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: load_op(&mut first), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&gpu.prim_pipeline);
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_vertex_buffer(0, self.inst_buf.as_ref().unwrap().slice(..));
                    for (b, bg) in batches.iter().zip(bgs.iter()) {
                        pass.set_bind_group(1, bg, &[]);
                        pass.draw(0..4, b.0..b.1);
                        draw_calls += 1;
                    }
                }
                Op::Erase { start, end } => {
                    let bg = bg_for(TexRef::None);
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("erase"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.main_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: load_op(&mut first), store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&gpu.erase_pipeline);
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(1, &bg, &[]);
                    pass.set_vertex_buffer(0, self.inst_buf.as_ref().unwrap().slice(..));
                    pass.draw(0..4, *start..*end);
                    draw_calls += 1;
                }
                Op::Glass { start, end, bounds } => {
                    glass_layers += 1;
                    if first {
                        // Glass with nothing behind it: clear first.
                        let _ = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("clear"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view: &targets.main_view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations { load: load_op(&mut first), store: wgpu::StoreOp::Store },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                    }
                    // 1. snapshot the backdrop region
                    if let Some((x, y, cw, ch)) = to_px(bounds, w, h, 1.0, 24.0) {
                        let origin = wgpu::Origin3d { x, y, z: 0 };
                        enc.copy_texture_to_texture(
                            wgpu::TexelCopyTextureInfo { texture: &targets.main, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                            wgpu::TexelCopyTextureInfo { texture: &targets.backdrop, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
                            wgpu::Extent3d { width: cw, height: ch, depth_or_array_layers: 1 },
                        );
                    }
                    // 2. dual kawase blur of the region
                    let blur_margin = 80.0;
                    for i in 0..BLUR_LEVELS {
                        let (view, lw, lh) = &targets.down[i];
                        let Some(sc) = to_px(bounds, *lw, *lh, (1u32 << (i + 1)) as f32, blur_margin) else { continue };
                        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("blur down"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&gpu.blur_down);
                        pass.set_bind_group(0, &targets.down_bg[i], &[]);
                        pass.set_scissor_rect(sc.0, sc.1, sc.2, sc.3);
                        pass.draw(0..3, 0..1);
                    }
                    for k in (0..BLUR_LEVELS - 1).rev() {
                        let (view, lw, lh) = &targets.up[k];
                        let Some(sc) = to_px(bounds, *lw, *lh, (1u32 << (k + 1)) as f32, blur_margin) else { continue };
                        let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("blur up"),
                            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                view,
                                depth_slice: None,
                                resolve_target: None,
                                ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                            })],
                            depth_stencil_attachment: None,
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        pass.set_pipeline(&gpu.blur_up);
                        pass.set_bind_group(0, &targets.up_bg[k], &[]);
                        pass.set_scissor_rect(sc.0, sc.1, sc.2, sc.3);
                        pass.draw(0..3, 0..1);
                    }
                    // 3. glass surfaces
                    let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("glass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &targets.main_view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                        })],
                        depth_stencil_attachment: None,
                        timestamp_writes: None,
                        occlusion_query_set: None,
                        multiview_mask: None,
                    });
                    pass.set_pipeline(&gpu.glass_pipeline);
                    pass.set_bind_group(0, &self.globals_bg, &[]);
                    pass.set_bind_group(1, &targets.glass_bg, &[]);
                    pass.set_vertex_buffer(0, self.glass_buf.as_ref().unwrap().slice(..));
                    pass.draw(0..4, *start..*end);
                    draw_calls += 1;
                }
            }
        }
        if first {
            let _ = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clear"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &targets.main_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: load_op(&mut first), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
        }
        // ---- final blit
        let view = frame.texture.create_view(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("blit"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT), store: wgpu::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&gpu.copy_pipeline);
            pass.set_bind_group(0, &targets.copy_bg, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([enc.finish()]);
        gpu.queue.present(frame);
        self.stats = FrameStats {
            encode_us: t0.elapsed().as_micros() as u32,
            instances: (self.inst_data.len() + self.glass_data.len()) as u32,
            glass_layers,
            draw_calls,
        };
        RenderOutcome::Presented
    }
}
