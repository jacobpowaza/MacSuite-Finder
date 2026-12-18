//! Built-in thumbnail generation: raster images through the `image` crate (honouring EXIF
//! orientation) and SVG through `resvg`. Blocking and CPU-bound.

use std::path::Path;
use std::sync::OnceLock;

use image::{DynamicImage, ImageDecoder, RgbaImage};

/// Limits for decoding untrusted images.
const MAX_ALLOC: u64 = 512 * 1024 * 1024;
const MAX_DIM: u32 = 32768;

/// Whether `mime` is handled internally.
pub fn can_generate(mime: &str) -> bool {
    is_svg(mime) || raster_format(mime).is_some()
}

fn is_svg(mime: &str) -> bool {
    matches!(mime, "image/svg+xml" | "image/svg+xml-compressed" | "image/svg")
}

fn raster_format(mime: &str) -> Option<image::ImageFormat> {
    let mime = match mime {
        "image/x-icon" | "image/vnd.microsoft.icon" => "image/x-icon",
        "image/x-bmp" | "image/x-ms-bmp" => "image/bmp",
        "image/pjpeg" => "image/jpeg",
        m => m,
    };
    image::ImageFormat::from_mime_type(mime).filter(|f| f.reading_enabled())
}

/// Shrink `img` to fit in `max`×`max` (never enlarges).
pub fn fit(img: DynamicImage, max: u32) -> RgbaImage {
    if img.width() <= max && img.height() <= max {
        return img.into_rgba8();
    }
    img.resize(max, max, image::imageops::FilterType::Triangle).into_rgba8()
}

/// Decode an image file of any supported raster format, applying its EXIF orientation.
pub fn load_raster(path: &Path) -> Result<DynamicImage, String> {
    let mut reader = image::ImageReader::open(path).map_err(|e| e.to_string())?.with_guessed_format().map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_ALLOC);
    limits.max_image_width = Some(MAX_DIM);
    limits.max_image_height = Some(MAX_DIM);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn svg_options() -> &'static resvg::usvg::Options {
    static OPTS: OnceLock<resvg::usvg::Options> = OnceLock::new();
    OPTS.get_or_init(resvg::usvg::Options::default)
}

fn svg_fonts() -> &'static resvg::usvg::FontdbResolver {
    static FONTS: OnceLock<resvg::usvg::FontdbResolver> = OnceLock::new();
    FONTS.get_or_init(resvg::usvg::FontdbResolver::system)
}

/// Render an SVG (or SVGZ) file so its longer side is `max` pixels. External images referenced by the file
/// are not loaded (only embedded `data:` images are).
pub fn render_svg(path: &Path, max: u32) -> Result<RgbaImage, String> {
    let data = std::fs::read(path).map_err(|e| e.to_string())?;
    let resolvers = resvg::usvg::Resolvers {
        image_href: resvg::usvg::ImageHrefResolver { resolve_data: resvg::usvg::ImageHrefResolver::default_data_resolver(), resolve_string: Box::new(|_, _, _| None) },
        font: svg_fonts(),
    };
    let tree = resvg::usvg::Tree::from_data(&data, svg_options(), &resolvers).map_err(|e| e.to_string())?;
    let size = tree.size();
    let (w, h) = (size.width(), size.height());
    if !(w > 0.0 && h > 0.0) {
        return Err("empty SVG".into());
    }
    // Vector images scale freely: fill the requested size.
    let scale = max as f32 / w.max(h);
    let (pw, ph) = (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1));
    let mut pixmap = resvg::tiny_skia::Pixmap::new(pw, ph).ok_or("SVG too large")?;
    resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
    let rgba = pixmap.take_demultiplied();
    RgbaImage::from_raw(pw, ph, rgba).ok_or_else(|| "bad pixmap".to_string())
}

/// Generate a thumbnail internally, if `mime` is supported.
pub fn generate(path: &Path, mime: &str, max: u32) -> Option<Result<RgbaImage, String>> {
    if is_svg(mime) {
        return Some(render_svg(path, max));
    }
    raster_format(mime)?;
    Some(load_raster(path).map(|img| fit(img, max)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raster_and_svg() {
        let t = tempfile::tempdir().unwrap();
        let png = t.path().join("a.png");
        let img = RgbaImage::from_fn(400, 200, |x, _| image::Rgba([(x % 256) as u8, 0, 0, 255]));
        img.save(&png).unwrap();
        let th = generate(&png, "image/png", 128).unwrap().unwrap();
        assert_eq!((th.width(), th.height()), (128, 64));
        // Small images are not enlarged.
        let small = generate(&png, "image/png", 1024).unwrap().unwrap();
        assert_eq!((small.width(), small.height()), (400, 200));

        let svg = t.path().join("a.svg");
        std::fs::write(&svg, r##"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50"><rect width="100" height="50" fill="#00ff00"/><image href="/etc/passwd" width="10" height="10"/></svg>"##).unwrap();
        let s = generate(&svg, "image/svg+xml", 256).unwrap().unwrap();
        assert_eq!((s.width(), s.height()), (256, 128));
        assert_eq!(s.get_pixel(10, 10).0, [0, 255, 0, 255]);

        assert!(generate(&svg, "video/mp4", 128).is_none());
        let bad = t.path().join("bad.png");
        std::fs::write(&bad, b"not a png").unwrap();
        assert!(generate(&bad, "image/png", 128).unwrap().is_err());
        assert!(can_generate("image/jpeg") && can_generate("image/svg+xml") && !can_generate("application/pdf"));
    }
}
