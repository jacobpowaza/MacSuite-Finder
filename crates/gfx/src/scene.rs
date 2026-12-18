//! Retained draw list for one frame of one window.
//!
//! The UI builds a [`Scene`] each frame it needs to redraw. Primitives are recorded into
//! layers: a *draw* layer holds ordinary primitives (rounded rects, shadows, glyphs, images),
//! a *glass* layer holds Liquid Glass surfaces which sample everything drawn before them.
//! Consecutive glass primitives share one backdrop capture.

use crate::color::Color;
use crate::geom::{Affine, Point, Radii, Rect};
use bytemuck::{Pod, Zeroable};

/// Primitive kinds understood by `prim.wgsl`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PrimKind {
    /// Filled rounded rect with optional border and gradient.
    Fill = 0,
    /// Gaussian blurred rounded-rect shadow.
    Shadow = 1,
    /// Alpha mask from the mask atlas, tinted with `color` (glyphs, symbols).
    Mask = 2,
    /// Premultiplied RGBA image, clipped to the rounded rect.
    Image = 3,
    /// Inner shadow / inner glow inside a rounded rect.
    InnerShadow = 4,
    /// Annular sector (a ring segment): `radii` = inner radius, outer radius, start angle,
    /// end angle (radians, clockwise from 12 o'clock); `misc.w` = gap in px between neighbours.
    Ring = 5,
}

/// Texture a primitive samples, used for batching.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum TexRef {
    #[default]
    None,
    /// The shared glyph/symbol mask atlas (always bound).
    Mask,
    /// A page of the shared color atlas.
    ColorPage(u32),
    /// A standalone image texture.
    Image(u64),
}

/// GPU instance for `prim.wgsl` (10 x vec4).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct PrimInstance {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub color: [f32; 4],
    pub color2: [f32; 4],
    pub border_color: [f32; 4],
    pub uv: [f32; 4],
    pub clip: [f32; 4],
    pub xf: [f32; 4],
    /// tx, ty, clip_radius, border_width
    pub misc: [f32; 4],
    /// kind, sigma | gradient angle, corner smoothing, gradient flag
    pub params: [f32; 4],
}

#[derive(Clone, Copy, Debug)]
pub struct Prim {
    pub inst: PrimInstance,
    pub tex: TexRef,
}

/// GPU instance for `glass.wgsl` (10 x vec4).
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct GlassInstance {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub xf: [f32; 4],
    /// tx, ty, clip_radius, opacity
    pub misc: [f32; 4],
    pub clip: [f32; 4],
    pub tint: [f32; 4],
    /// frost_top, frost_bottom, refraction (px), edge width (px)
    pub p1: [f32; 4],
    /// chromatic aberration, saturation, brightness, specular
    pub p2: [f32; 4],
    /// corner smoothing, light angle (rad), dark (0/1), fade-edge (px, progressive mask)
    pub p3: [f32; 4],
    /// highlight tint (rgb, strength) — "bloom" when pressed
    pub glow: [f32; 4],
}

/// Visual parameters of a Liquid Glass surface.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassStyle {
    /// Tint mixed over the refracted backdrop (alpha = strength).
    pub tint: Color,
    /// Amount of frost (backdrop blur), 0 = sharp, 1 = fully blurred. Top and bottom allow
    /// a progressive (gradient) blur such as the scroll-edge effect.
    pub frost_top: f32,
    pub frost_bottom: f32,
    /// Maximum refraction displacement at the rim in logical px.
    pub refraction: f32,
    /// Width of the curved bezel region in logical px.
    pub edge: f32,
    /// Chromatic dispersion factor at the rim (0..0.3).
    pub chroma: f32,
    pub saturation: f32,
    pub brightness: f32,
    /// Specular rim highlight strength.
    pub specular: f32,
    /// Direction the light comes from (radians, 0 = from the right, -pi/2 = from the top).
    pub light_angle: f32,
    pub dark: bool,
    /// If > 0 the glass fades out (alpha) over this many px at the bottom edge instead of having a
    /// hard edge: used for scroll-edge effects.
    pub fade_bottom: f32,
    /// Overall opacity (for appear/disappear animations).
    pub opacity: f32,
    /// Interactive glow (pressed state), rgb + strength.
    pub glow: Color,
}

impl Default for GlassStyle {
    fn default() -> Self {
        GlassStyle {
            tint: Color::rgba(1.0, 1.0, 1.0, 0.12),
            frost_top: 0.55,
            frost_bottom: 0.55,
            refraction: 9.0,
            edge: 14.0,
            chroma: 0.08,
            saturation: 1.5,
            brightness: 0.0,
            specular: 0.55,
            light_angle: -2.2,
            dark: false,
            fade_bottom: 0.0,
            opacity: 1.0,
            glow: Color::TRANSPARENT,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct GlassPrim {
    pub inst: GlassInstance,
    /// Axis-aligned bounds in logical px, used to limit the backdrop blur.
    pub bounds: Rect,
}

#[derive(Debug)]
pub enum Layer {
    Draw(Vec<Prim>),
    Glass(Vec<GlassPrim>),
    /// Shapes that punch transparent holes into what was drawn before (destination-out), e.g.
    /// to let the compositor's blur show through a floating sidebar.
    Erase(Vec<Prim>),
}

#[derive(Clone, Copy, Debug)]
struct ClipState {
    rect: Rect,
    radius: f32,
}

const NO_CLIP: ClipState = ClipState { rect: Rect { x: -1.0e6, y: -1.0e6, w: 2.0e6, h: 2.0e6 }, radius: 0.0 };

/// Corner smoothing used for Apple-style continuous ("squircle") corners.
pub const CONTINUOUS: f32 = 1.0;
/// Plain circular corners.
pub const CIRCULAR: f32 = 0.0;

pub struct Scene {
    pub(crate) layers: Vec<Layer>,
    clips: Vec<ClipState>,
    xforms: Vec<Affine>,
    opacities: Vec<f32>,
    /// Default corner smoothing for subsequent primitives.
    pub smoothing: f32,
    pub clear: Color,
}

impl Default for Scene {
    fn default() -> Self {
        Self::new()
    }
}

impl Scene {
    pub fn new() -> Scene {
        Scene {
            layers: Vec::with_capacity(8),
            clips: vec![NO_CLIP],
            xforms: vec![Affine::IDENTITY],
            opacities: vec![1.0],
            smoothing: CONTINUOUS,
            clear: Color::TRANSPARENT,
        }
    }

    pub fn reset(&mut self) {
        // Keep the allocations of the first draw layer around.
        let mut first = None;
        for l in self.layers.drain(..) {
            if let Layer::Draw(mut v) = l
                && first.is_none() {
                    v.clear();
                    first = Some(v);
                }
        }
        if let Some(v) = first {
            self.layers.push(Layer::Draw(v));
        }
        self.clips.truncate(1);
        self.xforms.truncate(1);
        self.opacities.truncate(1);
        self.smoothing = CONTINUOUS;
    }

    pub fn prim_count(&self) -> usize {
        self.layers
            .iter()
            .map(|l| match l {
                Layer::Draw(v) | Layer::Erase(v) => v.len(),
                Layer::Glass(v) => v.len(),
            })
            .sum()
    }

    // ---------------------------------------------------------------- state stacks

    /// Intersect the clip with an (axis aligned, in current transform space) rounded rect.
    /// Rotations are not supported for clips; translation and scale are.
    pub fn push_clip(&mut self, r: Rect, radius: f32) {
        let xf = self.transform();
        let r = xf.bounds(&r);
        let radius = radius * xf.scale_factor();
        let cur = *self.clips.last().unwrap();
        let isect = cur.rect.intersect(&r);
        // Keep the larger radius only if the new clip is the dominant one.
        let radius = if isect == r { radius } else if isect == cur.rect { cur.radius } else { radius.max(cur.radius) };
        self.clips.push(ClipState { rect: isect, radius });
    }
    pub fn pop_clip(&mut self) {
        if self.clips.len() > 1 {
            self.clips.pop();
        }
    }
    pub fn clip_rect(&self) -> Rect {
        self.clips.last().unwrap().rect
    }
    pub fn push_transform(&mut self, m: Affine) {
        let cur = *self.xforms.last().unwrap();
        self.xforms.push(cur.then_after(m));
    }
    pub fn pop_transform(&mut self) {
        if self.xforms.len() > 1 {
            self.xforms.pop();
        }
    }
    pub fn transform(&self) -> Affine {
        *self.xforms.last().unwrap()
    }
    pub fn push_opacity(&mut self, o: f32) {
        let cur = *self.opacities.last().unwrap();
        self.opacities.push(cur * o.clamp(0.0, 1.0));
    }
    pub fn pop_opacity(&mut self) {
        if self.opacities.len() > 1 {
            self.opacities.pop();
        }
    }
    pub fn opacity(&self) -> f32 {
        *self.opacities.last().unwrap()
    }

    /// Whether `r` (in current transform space) could be visible under the current clip.
    pub fn is_visible(&self, r: &Rect) -> bool {
        let b = self.transform().bounds(r);
        b.intersects(&self.clip_rect())
    }

    // ---------------------------------------------------------------- recording

    fn draw_layer(&mut self) -> &mut Vec<Prim> {
        if !matches!(self.layers.last(), Some(Layer::Draw(_))) {
            self.layers.push(Layer::Draw(Vec::with_capacity(256)));
        }
        match self.layers.last_mut() {
            Some(Layer::Draw(v)) => v,
            _ => unreachable!(),
        }
    }

    fn base_instance(&self, r: Rect, radii: Radii, kind: PrimKind) -> PrimInstance {
        let xf = self.transform();
        let clip = self.clips.last().unwrap();
        PrimInstance {
            rect: [r.x, r.y, r.w, r.h],
            radii: radii.0,
            color: [0.0; 4],
            color2: [0.0; 4],
            border_color: [0.0; 4],
            uv: [0.0, 0.0, 1.0, 1.0],
            clip: [clip.rect.x, clip.rect.y, clip.rect.w, clip.rect.h],
            xf: [xf.a, xf.b, xf.c, xf.d],
            misc: [xf.tx, xf.ty, clip.radius, 0.0],
            params: [kind as u32 as f32, 0.0, self.smoothing, 0.0],
        }
    }

    pub fn push_prim(&mut self, inst: PrimInstance, tex: TexRef) {
        self.draw_layer().push(Prim { inst, tex });
    }

    fn premul(&self, c: Color) -> [f32; 4] {
        c.mul_alpha(self.opacity()).premul()
    }

    /// Solid rounded rectangle.
    pub fn fill(&mut self, r: Rect, radii: impl Into<Radii>, color: Color) {
        if color.a <= 0.0 || r.is_empty() || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::Fill);
        i.color = self.premul(color);
        self.push_prim(i, TexRef::None);
    }

    /// Rounded rectangle with a border drawn inside its bounds.
    pub fn fill_bordered(&mut self, r: Rect, radii: impl Into<Radii>, fill: Color, border: Color, width: f32) {
        if r.is_empty() || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::Fill);
        i.color = self.premul(fill);
        i.border_color = self.premul(border);
        i.misc[3] = width;
        self.push_prim(i, TexRef::None);
    }

    /// Annular sector centred on `c`: radii `r0..r1`, angles `a0..a1` in radians measured
    /// clockwise from 12 o'clock (a span of 2π or more is a full ring). `gap` (px) is taken off
    /// every edge so neighbouring segments are separated by a hairline of background.
#[allow(clippy::too_many_arguments)]
    pub fn ring(&mut self, c: Point, r0: f32, r1: f32, a0: f32, a1: f32, gap: f32, color: Color) {
        if color.a <= 0.0 || r1 <= r0 || a1 <= a0 {
            return;
        }
        let r = crate::geom::rect(c.x - r1, c.y - r1, r1 * 2.0, r1 * 2.0);
        if !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, Radii::ZERO, PrimKind::Ring);
        i.radii = [r0.max(0.0), r1, a0, a1];
        i.color = self.premul(color);
        i.misc[3] = gap.max(0.0);
        self.push_prim(i, TexRef::None);
    }

    /// Border only.
    pub fn stroke(&mut self, r: Rect, radii: impl Into<Radii>, border: Color, width: f32) {
        self.fill_bordered(r, radii, Color::TRANSPARENT, border, width);
    }

    /// Linear gradient from `c0` at `p0` to `c1` at `p1` (in rect-local unit coordinates 0..1).
    pub fn gradient(&mut self, r: Rect, radii: impl Into<Radii>, c0: Color, c1: Color, vertical: bool) {
        if r.is_empty() || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::Fill);
        i.color = self.premul(c0);
        i.color2 = self.premul(c1);
        i.params[3] = if vertical { 1.0 } else { 2.0 };
        self.push_prim(i, TexRef::None);
    }

    /// Gaussian drop shadow of a rounded rect. `sigma` is the blur standard deviation (≈ CSS blur / 2).
    pub fn shadow(&mut self, r: Rect, radii: impl Into<Radii>, offset: Point, sigma: f32, spread: f32, color: Color) {
        if color.a <= 0.0 {
            return;
        }
        let r = r.offset(offset.x, offset.y).inset(-spread);
        let margin = sigma * 3.0;
        if !self.is_visible(&r.inset(-margin)) {
            return;
        }
        let mut radii: Radii = radii.into();
        for v in radii.0.iter_mut() {
            *v = (*v + spread).max(0.0);
        }
        let mut i = self.base_instance(r, radii, PrimKind::Shadow);
        i.color = self.premul(color);
        i.params[1] = sigma.max(0.01);
        self.push_prim(i, TexRef::None);
    }

    /// Inner shadow (or glow when `color` is light) along the inside edge.
    pub fn inner_shadow(&mut self, r: Rect, radii: impl Into<Radii>, offset: Point, sigma: f32, color: Color) {
        if color.a <= 0.0 || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::InnerShadow);
        i.color = self.premul(color);
        i.color2 = [offset.x, offset.y, 0.0, 0.0];
        i.params[1] = sigma.max(0.01);
        self.push_prim(i, TexRef::None);
    }

    /// Image (premultiplied RGBA) in `r`, sampled from `uv` of texture `tex`.
    pub fn image_raw(&mut self, r: Rect, radii: impl Into<Radii>, tex: TexRef, uv: [f32; 4], opacity: f32) {
        if r.is_empty() || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::Image);
        let o = opacity * self.opacity();
        i.color = [o, o, o, o];
        i.uv = uv;
        self.push_prim(i, tex);
    }

    /// Mask (alpha) primitive from the mask atlas, tinted with `color`.
    pub fn mask_raw(&mut self, r: Rect, uv: [f32; 4], color: Color) {
        if color.a <= 0.0 || r.is_empty() {
            return;
        }
        let mut i = self.base_instance(r, Radii::ZERO, PrimKind::Mask);
        i.color = self.premul(color);
        i.uv = uv;
        self.push_prim(i, TexRef::Mask);
    }

    /// A Liquid Glass surface. Everything recorded before it is visible through it.
    pub fn glass(&mut self, r: Rect, radii: impl Into<Radii>, s: &GlassStyle) {
        if r.is_empty() || s.opacity <= 0.0 || !self.is_visible(&r.inset(-s.refraction)) {
            return;
        }
        let xf = self.transform();
        let clip = *self.clips.last().unwrap();
        let inst = GlassInstance {
            rect: [r.x, r.y, r.w, r.h],
            radii: radii.into().0,
            xf: [xf.a, xf.b, xf.c, xf.d],
            misc: [xf.tx, xf.ty, clip.radius, s.opacity * self.opacity()],
            clip: [clip.rect.x, clip.rect.y, clip.rect.w, clip.rect.h],
            tint: s.tint.premul(),
            p1: [s.frost_top, s.frost_bottom, s.refraction, s.edge],
            p2: [s.chroma, s.saturation, s.brightness, s.specular],
            p3: [self.smoothing, s.light_angle, if s.dark { 1.0 } else { 0.0 }, s.fade_bottom],
            glow: [s.glow.r, s.glow.g, s.glow.b, s.glow.a],
        };
        let bounds = xf.bounds(&r).inset(-2.0).intersect(&clip.rect);
        if !matches!(self.layers.last(), Some(Layer::Glass(_))) {
            self.layers.push(Layer::Glass(Vec::new()));
        }
        if let Some(Layer::Glass(v)) = self.layers.last_mut() {
            v.push(GlassPrim { inst, bounds });
        }
    }

    /// Make the area of a rounded rect transparent (anti-aliased), erasing what is beneath.
    pub fn erase(&mut self, r: Rect, radii: impl Into<Radii>) {
        if r.is_empty() || !self.is_visible(&r) {
            return;
        }
        let mut i = self.base_instance(r, radii.into(), PrimKind::Fill);
        i.color = [1.0, 1.0, 1.0, 1.0];
        if !matches!(self.layers.last(), Some(Layer::Erase(_))) {
            self.layers.push(Layer::Erase(Vec::new()));
        }
        if let Some(Layer::Erase(v)) = self.layers.last_mut() {
            v.push(Prim { inst: i, tex: TexRef::None });
        }
    }

    /// Force subsequent glass to sample a fresh backdrop (glass stacked on glass).
    pub fn glass_barrier(&mut self) {
        if matches!(self.layers.last(), Some(Layer::Glass(_))) {
            self.layers.push(Layer::Draw(Vec::new()));
        }
    }
}
