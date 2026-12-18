//! GPU-side resources shared by all windows: glyph/symbol masks, color atlas, images and SVGs.

use crate::atlas::{Atlas, AtlasRegion};
use crate::text::TextSystem;
use ahash::AHashMap;
use resvg::{tiny_skia, usvg};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

pub type ImageKey = u64;

#[derive(Clone, Copy, Debug)]
pub(crate) enum ImageLoc {
    Atlas(AtlasRegion),
    Texture,
}

#[derive(Debug)]
pub(crate) struct ImageEntry {
    pub loc: ImageLoc,
    pub w: u32,
    pub h: u32,
    pub last_used: u64,
}

pub(crate) struct StandaloneTexture {
    pub _tex: wgpu::Texture,
    pub view: wgpu::TextureView,
}

pub(crate) struct PendingTexture {
    pub key: ImageKey,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

/// Images up to this many texels go into the shared color atlas.
const ATLAS_MAX_TEXELS: u32 = 256 * 256;
/// Byte budget for standalone image textures before least recently used ones are evicted.
const TEXTURE_BUDGET: u64 = 384 * 1024 * 1024;

pub struct Resources {
    pub text: TextSystem,
    pub(crate) mask: Atlas,
    pub(crate) color: Atlas,
    pub(crate) images: AHashMap<ImageKey, ImageEntry>,
    pub(crate) textures: AHashMap<ImageKey, StandaloneTexture>,
    pub(crate) pending: Vec<PendingTexture>,
    texture_bytes: u64,
    svgs: AHashMap<u64, Option<Arc<usvg::Tree>>>,
    symbol_masks: AHashMap<(u64, u32, u32), Option<AtlasRegion>>,
    symbol_gen: u64,
    pub(crate) frame: u64,
    /// Set when a resource could not be produced this frame (atlas reset); request another frame.
    pub needs_redraw: bool,
}

pub(crate) fn hash_str(s: &str) -> u64 {
    let mut h = ahash::AHasher::default();
    s.hash(&mut h);
    h.finish()
}

impl Resources {
    pub fn new(text: TextSystem) -> Resources {
        Resources {
            text,
            mask: Atlas::new(2048, 1, 1),
            color: Atlas::new(2048, 4, 6),
            images: AHashMap::default(),
            textures: AHashMap::default(),
            pending: Vec::new(),
            texture_bytes: 0,
            svgs: AHashMap::default(),
            symbol_masks: AHashMap::default(),
            symbol_gen: 0,
            frame: 0,
            needs_redraw: false,
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame += 1;
        self.needs_redraw = false;
    }

    /// Upload (or replace) a premultiplied RGBA8 image.
    pub fn set_image(&mut self, key: ImageKey, w: u32, h: u32, data: Vec<u8>) {
        self.remove_image(key);
        if w == 0 || h == 0 || data.len() != (w * h * 4) as usize {
            return;
        }
        if w * h <= ATLAS_MAX_TEXELS {
            let mut region = self.color.insert(w, h, data.clone());
            if region.is_none() {
                self.evict_atlas_images(w * h * 2);
                region = self.color.insert(w, h, data.clone());
            }
            if let Some(region) = region {
                self.images.insert(key, ImageEntry { loc: ImageLoc::Atlas(region), w, h, last_used: self.frame });
                return;
            }
        }
        self.texture_bytes += (w * h * 4) as u64;
        self.pending.push(PendingTexture { key, w, h, data });
        self.images.insert(key, ImageEntry { loc: ImageLoc::Texture, w, h, last_used: self.frame });
        self.enforce_texture_budget();
    }

    pub fn has_image(&self, key: ImageKey) -> bool {
        self.images.contains_key(&key)
    }

    pub fn image_size(&self, key: ImageKey) -> Option<(u32, u32)> {
        self.images.get(&key).map(|e| (e.w, e.h))
    }

    pub fn remove_image(&mut self, key: ImageKey) {
        if let Some(e) = self.images.remove(&key) {
            match e.loc {
                ImageLoc::Atlas(r) => self.color.remove(&r),
                ImageLoc::Texture => {
                    self.textures.remove(&key);
                    self.pending.retain(|p| p.key != key);
                    self.texture_bytes = self.texture_bytes.saturating_sub((e.w * e.h * 4) as u64);
                }
            }
        }
    }

    fn evict_atlas_images(&mut self, _needed: u32) {
        // Evict the oldest half of atlas images not used this frame.
        let mut cands: Vec<(u64, ImageKey)> = self
            .images
            .iter()
            .filter(|(_, e)| matches!(e.loc, ImageLoc::Atlas(_)) && e.last_used + 2 < self.frame)
            .map(|(k, e)| (e.last_used, *k))
            .collect();
        cands.sort_unstable();
        let n = cands.len().div_ceil(2);
        for (_, k) in cands.into_iter().take(n) {
            self.remove_image(k);
        }
    }

    fn enforce_texture_budget(&mut self) {
        if self.texture_bytes <= TEXTURE_BUDGET {
            return;
        }
        let mut cands: Vec<(u64, ImageKey)> = self
            .images
            .iter()
            .filter(|(_, e)| matches!(e.loc, ImageLoc::Texture) && e.last_used + 2 < self.frame)
            .map(|(k, e)| (e.last_used, *k))
            .collect();
        cands.sort_unstable();
        for (_, k) in cands {
            if self.texture_bytes <= TEXTURE_BUDGET * 3 / 4 {
                break;
            }
            self.remove_image(k);
        }
    }

    /// Parsed SVG tree (cached by content hash).
    pub(crate) fn svg_tree(&mut self, src: &str) -> (u64, Option<Arc<usvg::Tree>>) {
        let h = hash_str(src);
        let t = self
            .svgs
            .entry(h)
            .or_insert_with(|| match usvg::Tree::from_str(src, &usvg::Options::default(), &usvg::Resolvers::default()) {
                Ok(t) => Some(Arc::new(t)),
                Err(e) => {
                    log::warn!("invalid svg: {e}");
                    None
                }
            })
            .clone();
        (h, t)
    }

    /// Rasterize an SVG to premultiplied RGBA at exactly w x h pixels.
    pub fn rasterize_svg(&mut self, src: &str, w: u32, h: u32) -> Option<Vec<u8>> {
        let (_, tree) = self.svg_tree(src);
        let tree = tree?;
        rasterize_tree(&tree, w, h).map(|p| p.take())
    }

    /// Alpha mask of an SVG at w x h device pixels, cached in the mask atlas.
    pub(crate) fn symbol_mask(&mut self, src: &str, w: u32, h: u32) -> Option<AtlasRegion> {
        if self.symbol_gen != self.mask.generation {
            self.symbol_masks.clear();
            self.symbol_gen = self.mask.generation;
        }
        let (hash, tree) = self.svg_tree(src);
        if let Some(r) = self.symbol_masks.get(&(hash, w, h)) {
            return *r;
        }
        let tree = tree?;
        let pm = rasterize_tree(&tree, w, h)?;
        let alpha: Vec<u8> = pm.data().as_chunks::<4>().0.iter().map(|c| c[3]).collect();
        let r = self.mask.insert(w, h, alpha);
        if r.is_none() {
            self.mask.clear();
            self.symbol_masks.clear();
            self.symbol_gen = self.mask.generation;
            self.needs_redraw = true;
            return None;
        }
        self.symbol_masks.insert((hash, w, h), r);
        r
    }

    pub fn mark_used(&mut self, key: ImageKey) {
        let f = self.frame;
        if let Some(e) = self.images.get_mut(&key) {
            e.last_used = f;
        }
    }

    /// Approximate GPU memory held by images (bytes).
    pub fn image_bytes(&self) -> u64 {
        self.texture_bytes + self.color.page_count() as u64 * (self.color.size as u64).pow(2) * 4
    }
}

fn rasterize_tree(tree: &usvg::Tree, w: u32, h: u32) -> Option<tiny_skia::Pixmap> {
    let mut pm = tiny_skia::Pixmap::new(w.max(1), h.max(1))?;
    let size = tree.size();
    let sx = w as f32 / size.width();
    let sy = h as f32 / size.height();
    resvg::render(tree, tiny_skia::Transform::from_scale(sx, sy), &mut pm.as_mut());
    Some(pm)
}
