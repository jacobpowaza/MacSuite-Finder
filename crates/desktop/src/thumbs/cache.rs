//! The on-disk thumbnail cache of the freedesktop Thumbnail Managing Standard:
//! `$XDG_CACHE_HOME/thumbnails/{normal,large,x-large,xx-large}/<md5(uri)>.png`, validated by the
//! `Thumb::URI` and `Thumb::MTime` text chunks, plus `fail/<app>/` markers.
//!
//! All functions do blocking filesystem I/O.

use std::io::Cursor;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

/// The standard thumbnail sizes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ThumbSize {
    /// 128×128
    Normal,
    /// 256×256
    Large,
    /// 512×512
    XLarge,
    /// 1024×1024
    XXLarge,
}

impl ThumbSize {
    pub const ALL: [ThumbSize; 4] = [ThumbSize::Normal, ThumbSize::Large, ThumbSize::XLarge, ThumbSize::XXLarge];

    /// Maximum edge length in pixels.
    pub fn pixels(self) -> u32 {
        match self {
            ThumbSize::Normal => 128,
            ThumbSize::Large => 256,
            ThumbSize::XLarge => 512,
            ThumbSize::XXLarge => 1024,
        }
    }

    /// Cache subdirectory name.
    pub fn dir_name(self) -> &'static str {
        match self {
            ThumbSize::Normal => "normal",
            ThumbSize::Large => "large",
            ThumbSize::XLarge => "x-large",
            ThumbSize::XXLarge => "xx-large",
        }
    }

    /// The smallest standard size that is at least `px` device pixels.
    pub fn for_pixels(px: u32) -> ThumbSize {
        ThumbSize::ALL.into_iter().find(|s| s.pixels() >= px).unwrap_or(ThumbSize::XXLarge)
    }
}

/// Lower-case hex MD5 of a URI: the cache file stem.
pub fn uri_hash(uri: &str) -> String {
    format!("{:x}", md5::compute(uri.as_bytes()))
}

/// `<cache_dir>/<size>/<md5>.png` where `cache_dir` is `$XDG_CACHE_HOME/thumbnails`.
pub fn thumbnail_path(cache_dir: &Path, uri: &str, size: ThumbSize) -> PathBuf {
    cache_dir.join(size.dir_name()).join(format!("{}.png", uri_hash(uri)))
}

/// `<cache_dir>/fail/<app>/<md5>.png`.
pub fn fail_path(cache_dir: &Path, uri: &str, app: &str) -> PathBuf {
    cache_dir.join("fail").join(app).join(format!("{}.png", uri_hash(uri)))
}

/// Text metadata of a cached thumbnail.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThumbMeta {
    pub uri: Option<String>,
    /// `Thumb::MTime` as written (integer seconds; some writers add a fraction).
    pub mtime: Option<String>,
    pub size: Option<u64>,
    pub mime: Option<String>,
    pub software: Option<String>,
}

/// Read the `Thumb::*` text chunks (tEXt, zTXt or iTXt) of a PNG without decoding pixels.
pub fn read_meta(png_path: &Path) -> Option<ThumbMeta> {
    let f = std::fs::File::open(png_path).ok()?;
    let dec = png::Decoder::new(std::io::BufReader::new(f));
    let reader = dec.read_info().ok()?;
    let info = reader.info();
    let mut pairs: Vec<(String, String)> = info.uncompressed_latin1_text.iter().map(|t| (t.keyword.clone(), t.text.clone())).collect();
    for z in &info.compressed_latin1_text {
        if let Ok(t) = z.get_text() {
            pairs.push((z.keyword.clone(), t));
        }
    }
    for i in &info.utf8_text {
        if let Ok(t) = i.get_text() {
            pairs.push((i.keyword.clone(), t));
        }
    }
    let mut m = ThumbMeta::default();
    for (k, v) in pairs {
        match k.as_str() {
            "Thumb::URI" => m.uri = Some(v),
            "Thumb::MTime" => m.mtime = Some(v),
            "Thumb::Size" => m.size = v.trim().parse().ok(),
            "Thumb::Mimetype" => m.mime = Some(v),
            "Software" => m.software = Some(v),
            _ => {}
        }
    }
    Some(m)
}

/// The modification time of a file as the standard records it (whole seconds).
pub fn file_mtime(meta: &std::fs::Metadata) -> i64 {
    meta.mtime()
}

/// Whether the metadata of a cached thumbnail matches the original: same URI, same
/// modification time (whole seconds) and, if recorded, the same size.
pub fn meta_matches(m: &ThumbMeta, uri: &str, mtime: i64, size: u64) -> bool {
    let mtime_ok = m.mtime.as_deref().and_then(|s| s.trim().parse::<f64>().ok()).is_some_and(|t| t.floor() as i64 == mtime);
    m.uri.as_deref() == Some(uri) && mtime_ok && m.size.is_none_or(|s| s == size)
}

/// Whether `png_path` is a valid thumbnail for the file with this URI, mtime and size.
pub fn is_valid(png_path: &Path, uri: &str, mtime: i64, size: u64) -> bool {
    read_meta(png_path).is_some_and(|m| meta_matches(&m, uri, mtime, size))
}

/// Create a cache directory (and parents) with mode 0700 as the standard requires.
pub fn ensure_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)
}

/// Encode RGBA8 pixels as PNG with the standard's text chunks.
pub fn encode_png(width: u32, height: u32, rgba: &[u8], text: &[(&str, String)]) -> std::io::Result<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(Cursor::new(&mut out), width, height);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        for (k, v) in text {
            // tEXt is Latin-1; URIs are ASCII (percent-encoded). Anything else goes in iTXt.
            let res = if v.chars().all(|c| (c as u32) < 0x80) { enc.add_text_chunk(k.to_string(), v.clone()) } else { enc.add_itxt_chunk(k.to_string(), v.clone()) };
            res.map_err(std::io::Error::other)?;
        }
        let mut w = enc.write_header().map_err(std::io::Error::other)?;
        w.write_image_data(rgba).map_err(std::io::Error::other)?;
        w.finish().map_err(std::io::Error::other)?;
    }
    Ok(out)
}

/// Text chunks for a thumbnail of `uri`.
pub fn standard_text(uri: &str, mtime: i64, size: u64, mime: Option<&str>, software: &str) -> Vec<(&'static str, String)> {
    let mut v = vec![("Thumb::URI", uri.to_string()), ("Thumb::MTime", mtime.to_string()), ("Thumb::Size", size.to_string())];
    if let Some(m) = mime {
        v.push(("Thumb::Mimetype", m.to_string()));
    }
    v.push(("Software", software.to_string()));
    v
}

/// Write a thumbnail PNG atomically (mode 0600) at `dest`, creating 0700 directories.
pub fn write_thumbnail(dest: &Path, width: u32, height: u32, rgba: &[u8], text: &[(&str, String)]) -> std::io::Result<()> {
    if let Some(d) = dest.parent() {
        ensure_dir(d)?;
    }
    let data = encode_png(width, height, rgba, text)?;
    crate::xdg::atomic_write(dest, &data, 0o600)
}

/// Record a failed attempt: a 1×1 transparent PNG with the URI and mtime under `fail/<app>/`.
pub fn write_fail_marker(cache_dir: &Path, app: &str, uri: &str, mtime: i64, size: u64, software: &str) -> std::io::Result<()> {
    write_thumbnail(&fail_path(cache_dir, uri, app), 1, 1, &[0, 0, 0, 0], &standard_text(uri, mtime, size, None, software))
}

/// Decode a cached PNG to RGBA8.
pub fn load_rgba(png_path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::ImageReader::open(png_path).ok()?.with_guessed_format().ok()?.decode().ok()?.to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

/// Whether `path` lies inside the thumbnail cache (such files are never thumbnailed).
pub fn is_inside_cache(cache_dir: &Path, path: &Path) -> bool {
    let abs = crate::xdg::absolute_normalized(path);
    if abs.starts_with(crate::xdg::absolute_normalized(cache_dir)) {
        return true;
    }
    match (std::fs::canonicalize(&abs), std::fs::canonicalize(cache_dir)) {
        (Ok(p), Ok(c)) => p.starts_with(c),
        _ => false,
    }
}

/// Delete thumbnails (all sizes) and fail markers of `uri`, e.g. after the file was deleted.
pub fn remove_thumbnails(cache_dir: &Path, uri: &str, app: &str) {
    for s in ThumbSize::ALL {
        let _ = std::fs::remove_file(thumbnail_path(cache_dir, uri, s));
    }
    let _ = std::fs::remove_file(fail_path(cache_dir, uri, app));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_follow_standard() {
        // Example from the Thumbnail Managing Standard.
        let uri = "file:///home/jens/photos/me.png";
        assert_eq!(uri_hash(uri), "c6ee772d9e49320e97ec29a7eb5b1697");
        let c = Path::new("/c/thumbnails");
        assert_eq!(thumbnail_path(c, uri, ThumbSize::Normal), PathBuf::from("/c/thumbnails/normal/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(thumbnail_path(c, uri, ThumbSize::XXLarge), PathBuf::from("/c/thumbnails/xx-large/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(fail_path(c, uri, "app-1.0"), PathBuf::from("/c/thumbnails/fail/app-1.0/c6ee772d9e49320e97ec29a7eb5b1697.png"));
        assert_eq!(ThumbSize::for_pixels(100), ThumbSize::Normal);
        assert_eq!(ThumbSize::for_pixels(129), ThumbSize::Large);
        assert_eq!(ThumbSize::for_pixels(5000), ThumbSize::XXLarge);
    }

    #[test]
    fn write_and_validate() {
        let t = tempfile::tempdir().unwrap();
        let cache = t.path().join("thumbnails");
        let uri = "file:///tmp/x%20y.png";
        let dest = thumbnail_path(&cache, uri, ThumbSize::Large);
        let px = vec![255u8; 4 * 3 * 2];
        write_thumbnail(&dest, 3, 2, &px, &standard_text(uri, 1_700_000_000, 42, Some("image/png"), "test")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&dest).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(dest.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        let m = read_meta(&dest).unwrap();
        assert_eq!(m.uri.as_deref(), Some(uri));
        assert_eq!(m.mime.as_deref(), Some("image/png"));
        assert!(is_valid(&dest, uri, 1_700_000_000, 42));
        assert!(!is_valid(&dest, uri, 1_700_000_001, 42), "stale mtime");
        assert!(!is_valid(&dest, "file:///other", 1_700_000_000, 42), "other URI");
        assert!(!is_valid(&dest, uri, 1_700_000_000, 43), "size changed");
        assert_eq!(load_rgba(&dest).unwrap(), (3, 2, px));
        let frac = ThumbMeta { uri: Some(uri.into()), mtime: Some("1700000000.25".into()), ..Default::default() };
        assert!(meta_matches(&frac, uri, 1_700_000_000, 7));

        write_fail_marker(&cache, "app", uri, 5, 1, "test").unwrap();
        assert!(is_valid(&fail_path(&cache, uri, "app"), uri, 5, 1));
        remove_thumbnails(&cache, uri, "app");
        assert!(!dest.exists());
        assert!(is_inside_cache(&cache, &cache.join("normal/x.png")));
        assert!(!is_inside_cache(&cache, t.path()));
    }
}
