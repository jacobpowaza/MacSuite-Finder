//! High level drawing API combining a [`Scene`] with shared [`Resources`].

use crate::color::Color;
use crate::geom::{Point, Radii, Rect, rect};
use crate::resources::{ImageKey, ImageLoc, Resources, hash_str};
use crate::scene::{Scene, TexRef};
use crate::text::{FontSpec, TextLayout, TextOpts};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

pub struct Painter<'a> {
    pub scene: &'a mut Scene,
    pub res: &'a mut Resources,
    /// Device pixels per logical pixel.
    pub scale: f32,
}

impl Deref for Painter<'_> {
    type Target = Scene;
    fn deref(&self) -> &Scene {
        self.scene
    }
}
impl DerefMut for Painter<'_> {
    fn deref_mut(&mut self) -> &mut Scene {
        self.scene
    }
}

impl<'a> Painter<'a> {
    pub fn new(scene: &'a mut Scene, res: &'a mut Resources, scale: f32) -> Painter<'a> {
        Painter { scene, res, scale }
    }

    pub fn layout(&mut self, text: &str, font: FontSpec, opts: TextOpts) -> Arc<TextLayout> {
        self.res.text.layout(text, font, opts)
    }

    pub fn measure(&mut self, text: &str, font: FontSpec) -> f32 {
        self.res.text.measure(text, font)
    }

    /// Draw laid-out text with its top-left at `origin`.
    pub fn text(&mut self, layout: &TextLayout, origin: Point, color: Color) {
        if color.a <= 0.0 || layout.glyphs.is_empty() {
            return;
        }
        let bounds = rect(origin.x - 2.0, origin.y - 2.0, layout.width + 4.0, layout.height + 4.0);
        if !self.scene.is_visible(&bounds) {
            return;
        }
        let xf = self.scene.transform();
        // Snap in world space when the transform is a pure translation; otherwise let the GPU scale.
        let (tx, ty) = if xf.is_translate_only() { (xf.tx, xf.ty) } else { (0.0, 0.0) };
        let s = self.scale;
        let atlas_size = self.res.mask.size as f32;
        let color_size = self.res.color.size as f32;
        for pg in layout.glyphs.iter() {
            let phys = pg.glyph.physical(((origin.x + tx) * s, ((origin.y + ty) + pg.baseline) * s), s);
            let Some(e) = self.res.text.glyph(phys.cache_key, &mut self.res.mask, &mut self.res.color) else {
                if !self.res.text.glyphs.contains_key(&phys.cache_key) {
                    self.res.needs_redraw = true;
                }
                continue;
            };
            if e.region.w == 0 {
                continue;
            }
            let x = (phys.x + e.left) as f32 / s - tx;
            let y = (phys.y - e.top) as f32 / s - ty;
            let r = rect(x, y, e.region.w as f32 / s, e.region.h as f32 / s);
            if e.color {
                let uv = e.region.uv(color_size as u32);
                self.scene.image_raw(r, Radii::ZERO, TexRef::ColorPage(e.region.page), uv, color.a);
            } else {
                let uv = e.region.uv(atlas_size as u32);
                self.scene.mask_raw(r, uv, color);
            }
        }
    }

    /// Lay out and draw a single line of text; returns its layout.
    pub fn label(&mut self, s: &str, font: FontSpec, origin: Point, color: Color, opts: TextOpts) -> Arc<TextLayout> {
        let l = self.layout(s, font, opts);
        self.text(&l, origin, color);
        l
    }

    /// A monochrome SVG symbol tinted with `color`, rasterized at exact device size.
    pub fn symbol(&mut self, svg: &str, r: Rect, color: Color) {
        if color.a <= 0.0 || !self.scene.is_visible(&r) {
            return;
        }
        let xf = self.scene.transform();
        let s = self.scale;
        // Snap position to device pixels for crispness when not animating a scale.
        let (r, w, h) = if xf.is_translate_only() {
            let x = ((r.x + xf.tx) * s).round() / s - xf.tx;
            let y = ((r.y + xf.ty) * s).round() / s - xf.ty;
            let w = (r.w * s).round().max(1.0);
            let h = (r.h * s).round().max(1.0);
            (rect(x, y, w / s, h / s), w as u32, h as u32)
        } else {
            let w = (r.w * s).ceil().max(1.0);
            let h = (r.h * s).ceil().max(1.0);
            (r, w as u32, h as u32)
        };
        if let Some(region) = self.res.symbol_mask(svg, w, h) {
            let uv = region.uv(self.res.mask.size);
            self.scene.mask_raw(r, uv, color);
        }
    }

    /// A full color SVG (e.g. a folder icon) rendered at device resolution.
    pub fn svg(&mut self, svg: &str, r: Rect, opacity: f32) {
        if !self.scene.is_visible(&r) {
            return;
        }
        let s = self.scale * self.scene.transform().scale_factor().clamp(1.0, 2.0);
        let w = (r.w * s).round().max(1.0) as u32;
        let h = (r.h * s).round().max(1.0) as u32;
        let key = hash_str(svg) ^ ((w as u64) << 40) ^ ((h as u64) << 52) ^ 0x5356_4700;
        if !self.res.has_image(key)
            && let Some(data) = self.res.rasterize_svg(svg, w, h) {
                self.res.set_image(key, w, h, data);
            }
        self.image(key, r, Radii::ZERO, opacity);
    }

    /// Draw a previously uploaded image. Returns false if it is not resident.
    pub fn image(&mut self, key: ImageKey, r: Rect, radii: impl Into<Radii>, opacity: f32) -> bool {
        let Some(e) = self.res.images.get(&key) else { return false };
        let (tex, uv) = match e.loc {
            ImageLoc::Atlas(region) => (TexRef::ColorPage(region.page), region.uv(self.res.color.size)),
            ImageLoc::Texture => (TexRef::Image(key), [0.0, 0.0, 1.0, 1.0]),
        };
        self.res.mark_used(key);
        self.scene.image_raw(r, radii, tex, uv, opacity);
        true
    }

    /// Draw an image scaled to fit (aspect preserving) and centered in `r`. Returns the drawn rect.
    pub fn image_fit(&mut self, key: ImageKey, r: Rect, radius: f32, opacity: f32) -> Option<Rect> {
        let (w, h) = self.res.image_size(key)?;
        let fit = fit_rect(w as f32, h as f32, r);
        self.image(key, fit, radius, opacity);
        Some(fit)
    }
}

/// Largest rect with aspect w:h centered inside `r`, never upscaled beyond 1:1... unless needed.
pub fn fit_rect(w: f32, h: f32, r: Rect) -> Rect {
    if w <= 0.0 || h <= 0.0 {
        return r;
    }
    let s = (r.w / w).min(r.h / h);
    let (fw, fh) = (w * s, h * s);
    rect(r.x + (r.w - fw) * 0.5, r.y + (r.h - fh) * 0.5, fw, fh)
}
