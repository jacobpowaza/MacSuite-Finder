//! User-supplied replacements for the bundled icon artwork.
//!
//! The app ships original icons only (see `assets/icons/README.md`). Apple's Finder icons may not
//! be redistributed, but a user who owns a Mac can copy them from it and drop them into
//! `$XDG_DATA_HOME/macsuite-finder/icons/` (or `<each $XDG_DATA_DIRS>/macsuite-finder/icons/`).
//! Those files then replace the bundled artwork of the same icon:
//!
//! - `<name>.svg`, `<name>.png` or `<name>.icns`, where `<name>` is one of [`NAMES`]
//!   (`folder`, `folder-dark`, `doc-generic`, ...);
//! - or Apple's own file names (`GenericFolderIcon.icns`, `TrashIcon.icns`, ...), mapped by
//!   [`APPLE_NAMES`], so files can be copied from macOS without renaming.
//!
//! Precedence: earlier directory first (the user's data dir beats the system ones); inside one
//! directory an explicit `-dark` file beats the light one for the dark appearance; then `.svg`
//! beats `.png` beats `.icns`; then our name beats Apple's name. An icon with no dark file uses
//! its light override in both appearances. Files that fail to load are logged and skipped, and
//! the next candidate (finally the bundled artwork) is used.
//!
//! Raster images are wrapped in a small SVG (`<image href="data:image/png;base64,...">`) so the
//! existing SVG drawing path renders them. Several sizes are kept per icon (from the `.icns`
//! representations, plus downscaled levels where the file lacks them) so small icons are drawn
//! from a small image: sharper, and cheaper to hash every frame.
//!
//! The directories are listed once, on first use; each icon is loaded on its first draw and kept
//! for the life of the process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Every icon name used by `icons.rs`.
pub const NAMES: &[&str] = &[
    "folder",
    "folder-dark",
    "folder-desktop",
    "folder-desktop-dark",
    "folder-documents",
    "folder-documents-dark",
    "folder-downloads",
    "folder-downloads-dark",
    "folder-applications",
    "folder-applications-dark",
    "folder-home",
    "folder-home-dark",
    "folder-music",
    "folder-music-dark",
    "folder-pictures",
    "folder-pictures-dark",
    "folder-movies",
    "folder-movies-dark",
    "folder-public",
    "folder-public-dark",
    "app-generic",
    "app-icon",
    "caution",
    "trash-empty",
    "trash-full",
    "drive-internal",
    "drive-external",
    "drive-usb",
    "drive-network",
    "disc",
    "computer",
    "network",
    "airdrop",
    "icloud",
    "doc-text",
    "doc-code",
    "doc-image",
    "doc-audio",
    "doc-video",
    "doc-pdf",
    "doc-archive",
    "doc-disk-image",
    "doc-spreadsheet",
    "doc-presentation",
    "doc-word",
    "doc-font",
    "doc-html",
    "doc-markdown",
    "doc-executable",
    "doc-generic",
];

/// Apple file stems (any of `.icns`, `.png`, `.svg`) and the icon each one replaces. Earlier
/// entries win when several files map to the same icon. Where they live on macOS, and which
/// names are certain, is documented in `assets/icons/README.md`.
pub const APPLE_NAMES: &[(&str, &str)] = &[
    // CoreServices/CoreTypes.bundle/Contents/Resources (long-standing names).
    ("GenericFolderIcon", "folder"),
    ("DesktopFolderIcon", "folder-desktop"),
    ("DocumentsFolderIcon", "folder-documents"),
    ("DownloadsFolder", "folder-downloads"),
    ("ApplicationsFolderIcon", "folder-applications"),
    ("HomeFolderIcon", "folder-home"),
    ("MusicFolderIcon", "folder-music"),
    ("PicturesFolderIcon", "folder-pictures"),
    ("MovieFolderIcon", "folder-movies"),
    ("PublicFolderIcon", "folder-public"),
    ("GenericDocumentIcon", "doc-generic"),
    ("GenericApplicationIcon", "app-generic"),
    ("TrashIcon", "trash-empty"),
    ("FullTrashIcon", "trash-full"),
    ("AlertCautionIcon", "caution"),
    ("GenericNetworkIcon", "network"),
    ("GenericFileServerIcon", "drive-network"),
    ("ExecutableBinaryIcon", "doc-executable"),
    // CoreServices/Finder.app/Contents/Resources, then CoreTypes.
    ("Finder", "app-icon"),
    ("FinderIcon", "app-icon"),
    // Best guesses: names and locations vary between macOS releases.
    ("Internal", "drive-internal"),
    ("External", "drive-external"),
    ("Removable", "drive-usb"),
    ("CD", "disc"),
    ("CDAudioVolumeIcon", "disc"),
    ("public.generic-pc", "computer"),
    ("AirDrop", "airdrop"),
    ("iCloud", "icloud"),
    ("iCloudDrive", "icloud"),
    ("diskcopy-doc", "doc-disk-image"),
    ("bah-zip", "doc-archive"),
    ("GenericFontIcon", "doc-font"),
    ("txt", "doc-text"),
    ("PDF", "doc-pdf"),
];

/// Largest raster kept per icon; bigger images are downscaled to it.
const MAX_PX: u32 = 512;
/// Raster sizes kept per icon (when the source is at least that big).
const LEVELS: [u32; 6] = [16, 32, 64, 128, 256, 512];
/// Files bigger than this are ignored.
const MAX_FILE_BYTES: u64 = 32 << 20;

/// One user-supplied icon: SVG sources for one or more pixel sizes.
pub struct Override {
    /// Ascending by `px`; a vector source has a single entry with `px == u32::MAX`.
    reps: Vec<(u32, &'static str)>,
}

impl Override {
    /// The largest (or vector) representation.
    pub fn largest(&self) -> &'static str {
        self.reps.last().map(|r| r.1).unwrap_or_default()
    }

    /// The smallest representation at least `px` device pixels wide (else the largest).
    pub fn for_px(&self, px: f32) -> &'static str {
        self.reps.iter().find(|r| r.0 as f32 >= px).map(|r| r.1).unwrap_or_else(|| self.largest())
    }

    /// Pixel sizes held (`u32::MAX` for a vector source).
    #[cfg(test)]
    fn sizes(&self) -> Vec<u32> {
        self.reps.iter().map(|r| r.0).collect()
    }
}

/// The user override for icon `name`, loaded on first request and kept forever.
/// Callers cache the result per icon (`icons.rs` holds a `OnceLock` per icon).
pub fn load(name: &str) -> Option<&'static Override> {
    static INDEX: OnceLock<Index> = OnceLock::new();
    let index = INDEX.get_or_init(|| {
        let idx = Index::scan(&override_dirs());
        if !idx.files.is_empty() {
            log::info!("icon overrides: {} usable file(s)", idx.files.len());
        }
        idx
    });
    if index.files.is_empty() {
        return None;
    }
    let t = std::time::Instant::now();
    let o = index.load(name)?;
    log::debug!("icon override {name}: {} size(s) in {:.1} ms", o.reps.len(), t.elapsed().as_secs_f64() * 1e3);
    Some(Box::leak(Box::new(o)))
}

fn override_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("XDG_DATA_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| crate::model::home_dir().map(|h| h.join(".local/share")))
    {
        v.push(d.join("macsuite-finder/icons"));
    }
    let sys = std::env::var("XDG_DATA_DIRS").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(|s| PathBuf::from(s).join("macsuite-finder/icons")));
    v
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Svg,
    Png,
    Icns,
}

struct File {
    path: PathBuf,
    kind: Kind,
    /// Index of its directory (lower wins).
    dir: usize,
    /// 0 for our own name, 1 + position in [`APPLE_NAMES`] for an Apple name.
    alias: usize,
    /// The icon it replaces.
    name: &'static str,
}

/// The override files found in the override directories, listed once.
struct Index {
    files: Vec<File>,
}

impl Index {
    fn scan(dirs: &[PathBuf]) -> Index {
        let mut files = Vec::new();
        for (dir, d) in dirs.iter().enumerate() {
            let Ok(rd) = std::fs::read_dir(d) else { continue };
            for ent in rd.flatten() {
                let path = ent.path();
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else { continue };
                let Some((stem, ext)) = fname.rsplit_once('.') else { continue };
                let kind = match ext.to_ascii_lowercase().as_str() {
                    "svg" => Kind::Svg,
                    "png" => Kind::Png,
                    "icns" => Kind::Icns,
                    _ => continue,
                };
                if let Some(n) = NAMES.iter().find(|n| n.eq_ignore_ascii_case(stem)) {
                    files.push(File { path: path.clone(), kind, dir, alias: 0, name: n });
                }
                for (i, (apple, n)) in APPLE_NAMES.iter().enumerate() {
                    if apple.eq_ignore_ascii_case(stem) {
                        files.push(File { path: path.clone(), kind, dir, alias: i + 1, name: n });
                    }
                }
            }
        }
        Index { files }
    }

    /// Files that can stand for `name`, best first.
    fn candidates(&self, name: &str) -> Vec<&File> {
        let light = name.strip_suffix("-dark");
        let mut v: Vec<(u8, &File)> = self
            .files
            .iter()
            .filter_map(|f| {
                if f.name == name {
                    Some((0, f))
                } else if light == Some(f.name) {
                    Some((1, f))
                } else {
                    None
                }
            })
            .collect();
        v.sort_by_key(|(fallback, f)| (f.dir, *fallback, f.kind, f.alias));
        v.into_iter().map(|(_, f)| f).collect()
    }

    fn load(&self, name: &str) -> Option<Override> {
        for f in self.candidates(name) {
            match load_file(&f.path, f.kind) {
                Ok(o) => return Some(o),
                Err(e) => log::warn!("icon override {}: {e}; ignored", f.path.display()),
            }
        }
        None
    }
}

type Res<T> = Result<T, String>;

fn read_limited(path: &Path) -> Res<Vec<u8>> {
    let len = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if len > MAX_FILE_BYTES {
        return Err(format!("file too large ({len} bytes)"));
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

fn load_file(path: &Path, kind: Kind) -> Res<Override> {
    let bytes = read_limited(path)?;
    match kind {
        Kind::Svg => {
            let src = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_string())?;
            resvg::usvg::Tree::from_str(&src, &resvg::usvg::Options::default(), &resvg::usvg::Resolvers::default())
                .map_err(|e| format!("invalid SVG: {e}"))?;
            Ok(Override { reps: vec![(u32::MAX, leak(src))] })
        }
        Kind::Png => {
            // A single image: decoded anyway to make the smaller sizes, so fully checked.
            let mut r = Raster::png(bytes)?;
            if !r.decode() {
                return Err("invalid PNG".into());
            }
            raster_override(vec![r])
        }
        Kind::Icns => raster_override(icns_rasters(&bytes)?),
    }
}

/// One source image: PNG bytes that can be embedded as they are, or decoded pixels, or both.
/// Embedded PNGs are only checked (header and trailer), and decoded only when a smaller size has
/// to be made from them: that keeps loading Apple's multi-size `.icns` files to about a
/// millisecond.
struct Raster {
    w: u32,
    h: u32,
    png: Option<Vec<u8>>,
    img: Option<image::RgbaImage>,
}

const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";

impl Raster {
    fn png(bytes: Vec<u8>) -> Res<Raster> {
        let be = |i: usize| u32::from_be_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        if bytes.len() < 45 || !bytes.starts_with(PNG_MAGIC) || &bytes[12..16] != b"IHDR" {
            return Err("not a PNG".into());
        }
        if !bytes.ends_with(b"IEND\xaeB`\x82") {
            return Err("truncated PNG".into());
        }
        let (w, h) = (be(16), be(20));
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            return Err(format!("unsupported PNG size {w}x{h}"));
        }
        Ok(Raster { w, h, png: Some(bytes), img: None })
    }

    fn pixels(img: image::RgbaImage) -> Raster {
        Raster { w: img.width(), h: img.height(), png: None, img: Some(img) }
    }

    fn px(&self) -> u32 {
        self.w.max(self.h)
    }

    /// Decode the PNG if that hasn't happened yet. False if it can't be decoded.
    fn decode(&mut self) -> bool {
        if self.img.is_none()
            && let Some(png) = &self.png
        {
            match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
                Ok(i) => self.img = Some(i.to_rgba8()),
                Err(e) => {
                    log::warn!("icon override: invalid PNG image: {e}");
                    return false;
                }
            }
        }
        self.img.is_some()
    }
}

/// Read an `.icns` file's square colour images, one per pixel size. Embedded PNGs are preferred;
/// legacy RLE/ARGB images are decoded; JPEG 2000 images are not supported and skipped.
fn icns_rasters(bytes: &[u8]) -> Res<Vec<Raster>> {
    // The element table is walked here (rather than by `IconFamily::read`) so that a corrupt
    // length can never make it allocate more than the file holds.
    let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    if bytes.len() < 8 || &bytes[..4] != b"icns" {
        return Err("not an icns file".into());
    }
    let end = be(&bytes[4..8]).min(bytes.len());
    let mut family = icns::IconFamily::new();
    let mut pos = 8;
    while pos + 8 <= end {
        let len = be(&bytes[pos + 4..pos + 8]);
        if len < 8 || pos + len > end {
            return Err("corrupt icns element table".into());
        }
        let ostype = icns::OSType([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]]);
        family.elements.push(icns::IconElement::new(ostype, bytes[pos + 8..pos + len].to_vec()));
        pos += len;
    }

    // Pixel size -> ((is legacy, is @2x), raster): PNG and @1x win for equal sizes.
    let mut best: HashMap<u32, ((bool, bool), Raster)> = HashMap::new();
    let mut jp2 = 0;
    for ty in family.available_icons() {
        let (w, h) = (ty.pixel_width(), ty.pixel_height());
        if w != h || w < 16 {
            continue;
        }
        let Some(el) = family.elements.iter().find(|e| e.icon_type() == Some(ty)) else { continue };
        let data = &el.data;
        let hidpi = ty.pixel_density() > 1;
        let (rank, raster) = if data.starts_with(PNG_MAGIC) {
            match Raster::png(data.clone()) {
                Ok(r) => ((false, hidpi), r),
                Err(e) => {
                    log::debug!("icns element {}: {e}", el.ostype);
                    continue;
                }
            }
        } else if data.starts_with(b"\0\0\0\x0cjP  ") || data.starts_with(b"\xff\x4f\xff\x51") {
            jp2 += 1;
            continue;
        } else {
            use icns::Encoding::*;
            if !matches!(ty.encoding(), ARGB | RLE24) {
                continue; // 1-, 4- and 8-bit art from the 1990s: not worth showing
            }
            let Ok(img) = family.get_icon_with_type(ty) else { continue };
            let img = img.convert_to(icns::PixelFormat::RGBA);
            let Some(img) = image::RgbaImage::from_raw(img.width(), img.height(), img.into_data().into_vec()) else { continue };
            ((true, hidpi), Raster::pixels(img))
        };
        let px = raster.px();
        if best.get(&px).is_none_or(|(r, _)| rank < *r) {
            best.insert(px, (rank, raster));
        }
    }
    if best.is_empty() {
        return Err(if jp2 > 0 { "only JPEG 2000 images, which are not supported".into() } else { "no usable images".into() });
    }
    Ok(best.into_values().map(|(_, r)| r).collect())
}

/// Build the size levels from the source images: sources up to [`MAX_PX`] are kept, the levels
/// they lack are downscaled from the next larger image, and anything bigger only serves as a
/// downscaling source.
fn raster_override(mut all: Vec<Raster>) -> Res<Override> {
    let top = all.iter().map(Raster::px).max().unwrap_or(0).min(MAX_PX);
    for &lvl in LEVELS.iter().rev().filter(|&&l| l <= top) {
        if all.iter().any(|r| r.px() == lvl) {
            continue;
        }
        // The smallest larger image that decodes.
        let mut order: Vec<usize> = (0..all.len()).filter(|&i| all[i].px() > lvl).collect();
        order.sort_by_key(|&i| all[i].px());
        let Some(i) = order.into_iter().find(|&i| all[i].decode()) else { continue };
        let from = &all[i];
        let Some(src) = &from.img else { continue };
        let s = lvl as f32 / from.px() as f32;
        let (nw, nh) = (((from.w as f32 * s).round() as u32).max(1), ((from.h as f32 * s).round() as u32).max(1));
        // Each level is made from the one above it, so this is mostly a 2:1 reduction, for
        // which a triangle filter is as good as Lanczos and much faster.
        let filter = if from.px() <= lvl * 2 { image::imageops::FilterType::Triangle } else { image::imageops::FilterType::Lanczos3 };
        all.push(Raster::pixels(image::imageops::resize(src, nw, nh, filter)));
    }
    all.retain(|r| r.px() <= MAX_PX);
    if all.is_empty() {
        return Err("no image could be decoded".into());
    }
    all.sort_by_key(Raster::px);
    Ok(Override { reps: all.iter().map(|r| (r.px(), leak(wrap_png(r)))).collect() })
}

fn encode_png(img: &image::RgbaImage) -> Vec<u8> {
    use image::ImageEncoder;
    let mut buf = Vec::new();
    let enc = image::codecs::png::PngEncoder::new_with_quality(&mut buf, image::codecs::png::CompressionType::Fast, image::codecs::png::FilterType::Adaptive);
    if enc.write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8).is_err() {
        buf.clear();
    }
    buf
}

/// An SVG document showing the PNG, centred in a square canvas.
fn wrap_png(r: &Raster) -> String {
    let encoded;
    let png = match (&r.png, &r.img) {
        (Some(p), _) => p,
        (None, Some(img)) => {
            encoded = encode_png(img);
            &encoded
        }
        (None, None) => unreachable!("a raster has bytes or pixels"),
    };
    let (w, h, s) = (r.w, r.h, r.px());
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="{s}" height="{s}" viewBox="0 0 {s} {s}"><image x="{}" y="{}" width="{w}" height="{h}" xlink:href="data:image/png;base64,{}"/></svg>"#,
        (s - w) / 2,
        (s - h) / 2,
        base64(png)
    )
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Leaked once per icon and size: the set of icons is small and fixed.
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> TempDir {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static N: AtomicUsize = AtomicUsize::new(0);
            let p = std::env::temp_dir().join(format!("macsuite-icon-ovr-{}-{tag}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        fn put(&self, name: &str, data: &[u8]) {
            std::fs::write(self.0.join(name), data).unwrap();
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn solid(px: u32, rgba: [u8; 4]) -> icns::Image {
        let data = rgba.iter().copied().cycle().take((px * px * 4) as usize).collect();
        icns::Image::from_data(icns::PixelFormat::RGBA, px, px, data).unwrap()
    }

    /// A generated `.icns` with solid-colour images of the given types.
    fn make_icns(types: &[icns::IconType], rgba: [u8; 4]) -> Vec<u8> {
        let mut fam = icns::IconFamily::new();
        for &t in types {
            fam.add_icon_with_type(&solid(t.pixel_width(), rgba), t).unwrap();
        }
        let mut out = Vec::new();
        fam.write(&mut out).unwrap();
        out
    }

    fn make_png(px: u32, rgba: [u8; 4]) -> Vec<u8> {
        encode_png(&image::RgbaImage::from_pixel(px, px, image::Rgba(rgba)))
    }

    const RED: [u8; 4] = [255, 0, 0, 255];
    const GREEN: [u8; 4] = [0, 255, 0, 255];
    const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect id="marker" width="10" height="10" fill="blue"/></svg>"#;

    fn load_in(dirs: &[&TempDir], name: &str) -> Option<Override> {
        Index::scan(&dirs.iter().map(|d| d.0.clone()).collect::<Vec<_>>()).load(name)
    }

    /// Render an override's SVG and return the centre pixel.
    fn centre(svg: &str, px: u32) -> [u8; 4] {
        let tree = resvg::usvg::Tree::from_str(svg, &resvg::usvg::Options::default(), &resvg::usvg::Resolvers::default()).unwrap();
        let mut pm = resvg::tiny_skia::Pixmap::new(px, px).unwrap();
        let s = px as f32 / tree.size().width();
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
        let c = pm.pixel(px / 2, px / 2).unwrap();
        [c.red(), c.green(), c.blue(), c.alpha()]
    }

    #[test]
    fn apple_name_maps_to_icon_and_dark_variant() {
        use icns::IconType::*;
        let d = TempDir::new("apple");
        d.put("GenericFolderIcon.icns", &make_icns(&[RGBA32_256x256, RGBA32_32x32], RED));
        let o = load_in(&[&d], "folder").expect("folder from GenericFolderIcon.icns");
        assert_eq!(centre(o.largest(), 64), RED, "the embedded PNG renders through resvg");
        assert!(load_in(&[&d], "folder-dark").is_some(), "light override used for dark too");
        assert!(load_in(&[&d], "folder-desktop").is_none());
        assert!(load_in(&[&d], "doc-generic").is_none());
    }

    #[test]
    fn our_name_and_case_insensitive_apple_name() {
        use icns::IconType::*;
        let d = TempDir::new("ours");
        d.put("folder-desktop.icns", &make_icns(&[RGBA32_128x128], GREEN));
        d.put("trashicon.ICNS", &make_icns(&[RGBA32_128x128], RED));
        assert_eq!(centre(load_in(&[&d], "folder-desktop").unwrap().largest(), 32), GREEN);
        assert_eq!(centre(load_in(&[&d], "trash-empty").unwrap().largest(), 32), RED);
    }

    #[test]
    fn precedence_svg_png_icns_and_names() {
        use icns::IconType::*;
        let d = TempDir::new("prec");
        d.put("GenericFolderIcon.icns", &make_icns(&[RGBA32_256x256], RED));
        d.put("folder.icns", &make_icns(&[RGBA32_256x256], GREEN));
        assert_eq!(centre(load_in(&[&d], "folder").unwrap().largest(), 32), GREEN, "our name beats Apple's");
        d.put("folder.png", &make_png(48, [0, 0, 255, 255]));
        let o = load_in(&[&d], "folder").unwrap();
        assert_eq!(centre(o.largest(), 32), [0, 0, 255, 255], "png beats icns");
        assert_eq!(o.sizes(), vec![16, 32, 48]);
        d.put("folder.svg", SVG.as_bytes());
        assert!(load_in(&[&d], "folder").unwrap().largest().contains("marker"), "svg beats png");
    }

    #[test]
    fn user_dir_beats_system_dirs_and_dark_file_beats_light() {
        use icns::IconType::*;
        let user = TempDir::new("user");
        let sys = TempDir::new("sys");
        sys.put("folder.svg", SVG.as_bytes());
        sys.put("folder-dark.svg", SVG.as_bytes());
        user.put("GenericFolderIcon.icns", &make_icns(&[RGBA32_128x128], RED));
        assert_eq!(centre(load_in(&[&user, &sys], "folder").unwrap().largest(), 32), RED);
        assert_eq!(centre(load_in(&[&user, &sys], "folder-dark").unwrap().largest(), 32), RED, "user's light file beats system dark");
        assert!(load_in(&[&sys, &user], "folder").unwrap().largest().contains("marker"));
        user.put("folder-dark.icns", &make_icns(&[RGBA32_128x128], GREEN));
        assert_eq!(centre(load_in(&[&user, &sys], "folder-dark").unwrap().largest(), 32), GREEN);
        assert_eq!(centre(load_in(&[&user, &sys], "folder").unwrap().largest(), 32), RED);
    }

    #[test]
    fn corrupt_files_fall_back() {
        use icns::IconType::*;
        let d = TempDir::new("corrupt");
        d.put("folder.icns", b"icns\0\0\0\x20garbage-garbage-garbage!");
        d.put("folder.png", b"\x89PNG\r\n\x1a\nnot really");
        d.put("folder.svg", b"<svg");
        assert!(load_in(&[&d], "folder").is_none(), "nothing usable: bundled art is used");
        d.put("GenericFolderIcon.icns", &make_icns(&[RGBA32_64x64], RED));
        assert_eq!(centre(load_in(&[&d], "folder").unwrap().largest(), 32), RED, "next candidate after the corrupt ones");
        // A huge element length must not allocate or panic.
        d.put("TrashIcon.icns", b"icns\xff\xff\xff\xffic09\xff\xff\xff\xff");
        assert!(load_in(&[&d], "trash-empty").is_none());
        let empty = TempDir::new("empty");
        assert!(load_in(&[&empty], "folder").is_none());
        assert!(Index::scan(&[empty.0.join("missing")]).files.is_empty());
    }

    #[test]
    fn jpeg2000_only_icns_is_skipped() {
        let mut fam = icns::IconFamily::new();
        let mut jp2 = b"\0\0\0\x0cjP  \r\n\x87\n".to_vec();
        jp2.extend_from_slice(&[0; 32]);
        fam.elements.push(icns::IconElement::new(icns::OSType(*b"ic09"), jp2));
        let mut bytes = Vec::new();
        fam.write(&mut bytes).unwrap();
        let d = TempDir::new("jp2");
        d.put("folder.icns", &bytes);
        assert!(load_in(&[&d], "folder").is_none());
    }

    #[test]
    fn legacy_types_and_size_levels() {
        use icns::IconType::*;
        let d = TempDir::new("legacy");
        // it32 + t8mk (RLE 24-bit with mask) and ic04 (ARGB), no PNG at all.
        d.put("folder.icns", &make_icns(&[RGB24_128x128, RGBA32_16x16_ARGB], GREEN));
        let o = load_in(&[&d], "folder").unwrap();
        assert_eq!(o.sizes(), vec![16, 32, 64, 128]);
        assert_eq!(centre(o.largest(), 32), GREEN);
        assert_eq!(centre(o.for_px(16.0), 16), GREEN);
        // Picking: smallest size that covers the request.
        assert!(std::ptr::eq(o.for_px(20.0), o.reps[1].1));
        assert!(std::ptr::eq(o.for_px(5000.0), o.largest()));
        // A 1024 px source is downscaled to 512 and below.
        d.put("folder-home.icns", &make_icns(&[RGBA32_512x512_2x], RED));
        let o = load_in(&[&d], "folder-home").unwrap();
        assert_eq!(o.sizes(), LEVELS.to_vec());
        assert_eq!(centre(o.largest(), 64), RED);
    }

    #[test]
    fn name_tables_cover_the_bundled_icons() {
        for (_, n) in APPLE_NAMES {
            assert!(NAMES.contains(n), "{n}");
        }
        let src = include_str!("icons.rs");
        for n in NAMES {
            assert!(src.contains(&format!("icon!(\"{n}\")")), "{n} is not an icon in icons.rs");
        }
        assert_eq!(src.matches("icon!(\"").count(), NAMES.len(), "every icon in icons.rs is listed in NAMES");
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
