//! Shelf-packed texture atlases with deferred GPU upload.

use etagere::{size2, AllocId, BucketedAtlasAllocator};

/// A region in an atlas, in texels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasRegion {
    pub page: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub(crate) alloc: Option<AllocId>,
}

impl AtlasRegion {
    /// Normalized uv rect (u0, v0, u1, v1).
    pub fn uv(&self, size: u32) -> [f32; 4] {
        let s = size as f32;
        [self.x as f32 / s, self.y as f32 / s, (self.x + self.w) as f32 / s, (self.y + self.h) as f32 / s]
    }
}

pub(crate) struct Upload {
    pub page: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub data: Vec<u8>,
}

pub(crate) struct AtlasPage {
    pub alloc: BucketedAtlasAllocator,
    pub texture: Option<wgpu::Texture>,
    pub view: Option<wgpu::TextureView>,
}

/// An atlas made of one or more square pages of `size` texels, `bpp` bytes per texel.
pub struct Atlas {
    pub size: u32,
    pub bpp: u32,
    pub max_pages: u32,
    pub(crate) pages: Vec<AtlasPage>,
    pub(crate) uploads: Vec<Upload>,
    /// Bumped whenever all content is discarded; caches keyed on regions must be flushed.
    pub generation: u64,
}

const PAD: u32 = 1;

impl Atlas {
    pub fn new(size: u32, bpp: u32, max_pages: u32) -> Atlas {
        Atlas { size, bpp, max_pages, pages: Vec::new(), uploads: Vec::new(), generation: 0 }
    }

    fn new_page(&mut self) {
        let s = self.size as i32;
        self.pages.push(AtlasPage { alloc: BucketedAtlasAllocator::new(size2(s, s)), texture: None, view: None });
    }

    /// Allocate and queue an upload of `data` (`w*h*bpp` bytes). Returns `None` when full.
    pub fn insert(&mut self, w: u32, h: u32, data: Vec<u8>) -> Option<AtlasRegion> {
        debug_assert_eq!(data.len() as u32, w * h * self.bpp);
        if w == 0 || h == 0 {
            return Some(AtlasRegion { page: 0, x: 0, y: 0, w: 0, h: 0, alloc: None });
        }
        if w + 2 * PAD > self.size || h + 2 * PAD > self.size {
            return None;
        }
        if self.pages.is_empty() {
            self.new_page();
        }
        let sz = size2((w + 2 * PAD) as i32, (h + 2 * PAD) as i32);
        let mut found = None;
        for (i, p) in self.pages.iter_mut().enumerate() {
            if let Some(a) = p.alloc.allocate(sz) {
                found = Some((i as u32, a));
                break;
            }
        }
        if found.is_none() && (self.pages.len() as u32) < self.max_pages {
            self.new_page();
            let i = self.pages.len() - 1;
            found = self.pages[i].alloc.allocate(sz).map(|a| (i as u32, a));
        }
        let (page, a) = found?;
        let x = a.rectangle.min.x as u32 + PAD;
        let y = a.rectangle.min.y as u32 + PAD;
        self.uploads.push(Upload { page, x, y, w, h, data });
        Some(AtlasRegion { page, x, y, w, h, alloc: Some(a.id) })
    }

    pub fn remove(&mut self, r: &AtlasRegion) {
        if let (Some(id), Some(p)) = (r.alloc, self.pages.get_mut(r.page as usize)) {
            p.alloc.deallocate(id);
        }
    }

    /// Drop all allocations (textures are kept and overwritten).
    pub fn clear(&mut self) {
        for p in &mut self.pages {
            p.alloc.clear();
        }
        self.uploads.clear();
        self.generation += 1;
    }

    pub fn page_count(&self) -> u32 {
        self.pages.len() as u32
    }

    pub(crate) fn flush(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat, label: &str) {
        for p in &mut self.pages {
            if p.texture.is_none() {
                let t = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width: self.size, height: self.size, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                // Zero-fill so padding never samples garbage.
                let zeros = vec![0u8; (self.size * self.size * self.bpp) as usize];
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo { texture: &t, mip_level: 0, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All },
                    &zeros,
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(self.size * self.bpp), rows_per_image: None },
                    wgpu::Extent3d { width: self.size, height: self.size, depth_or_array_layers: 1 },
                );
                p.view = Some(t.create_view(&Default::default()));
                p.texture = Some(t);
            }
        }
        for u in self.uploads.drain(..) {
            let Some(t) = self.pages.get(u.page as usize).and_then(|p| p.texture.as_ref()) else { continue };
            queue.write_texture(
                wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d { x: u.x, y: u.y, z: 0 }, aspect: wgpu::TextureAspect::All },
                &u.data,
                wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(u.w * self.bpp), rows_per_image: None },
                wgpu::Extent3d { width: u.w, height: u.h, depth_or_array_layers: 1 },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insert_and_fill_pages() {
        let mut a = Atlas::new(64, 1, 2);
        let r = a.insert(10, 10, vec![0; 100]).unwrap();
        assert_eq!((r.w, r.h), (10, 10));
        let mut n = 0;
        while a.insert(30, 30, vec![0; 900]).is_some() {
            n += 1;
            assert!(n < 100);
        }
        assert!(a.page_count() <= 2);
        assert!(a.insert(80, 2, vec![0; 160]).is_none());
    }
}
