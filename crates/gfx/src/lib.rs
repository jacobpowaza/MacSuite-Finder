//! `gfx` — the GPU renderer behind MacSuite.
//!
//! * [`Scene`] records primitives for a frame (rounded rects with continuous corners, shadows,
//!   text, images, SVG symbols) and Liquid Glass surfaces.
//! * [`Painter`] wraps a scene with the shared [`Resources`] (text system, atlases, images).
//! * [`Gpu`] owns the wgpu device and pipelines; [`WindowSurface`] renders a scene to a window.
//!
//! All coordinates are logical pixels; the renderer converts to device pixels using the
//! window's (possibly fractional) scale factor.

pub mod atlas;
pub mod color;
pub mod geom;
pub mod painter;
pub mod renderer;
pub mod resources;
pub mod scene;
pub mod text;

pub use color::Color;
pub use geom::{pt, rect, Affine, Point, Radii, Rect, Size};
pub use painter::{fit_rect, Painter};
pub use renderer::{FrameStats, GfxError, Gpu, RenderOutcome, WindowSurface};
pub use resources::{ImageKey, Resources};
pub use scene::{GlassStyle, Scene, CIRCULAR, CONTINUOUS};
pub use text::{Align, FontSpec, TextLayout, TextOpts, TextSystem, Truncate};
pub use wgpu;
