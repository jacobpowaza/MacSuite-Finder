//! Thumbnails for icons, the preview column, gallery view and Quick Look.
//!
//! Requests come from drawing code (`draw_thumbnail`). Workers decode off the UI thread, newest
//! request first (what is on screen now), and post the RGBA result back through the event loop,
//! where it is uploaded to the GPU (`deliver`). Results are cached per (path, mtime, size).

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

use ahash::AHashMap;
use gfx::{ImageKey, Rect};
use ui::Ui;

/// Largest dimension of generated thumbnails (px). 512 covers the largest icon size at 1x and
/// gallery view; Quick Look decodes full images separately.
pub const MAX_DIM: u32 = 512;
/// Files larger than this are not decoded for thumbnails.
const MAX_BYTES: u64 = 96 * 1024 * 1024;

pub struct ThumbReady {
    pub key: ImageKey,
    pub w: u32,
    pub h: u32,
    /// RGBA8, premultiplied alpha. Empty when generation failed.
    pub rgba: Vec<u8>,
    /// No transparent pixels (only opaque images get the frame shadow; on transparent ones it
    /// would show through as a gray box, which Finder doesn't draw).
    pub opaque: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Pending,
    /// Ready; `true` when the image is fully opaque.
    Ready(bool),
    Failed,
}

struct Queue {
    jobs: Mutex<Vec<(ImageKey, PathBuf)>>,
    cv: Condvar,
}

thread_local! {
    static STATE: RefCell<Option<Thumbs>> = const { RefCell::new(None) };
}

struct Thumbs {
    states: AHashMap<ImageKey, State>,
    queue: Arc<Queue>,
}

/// Start the worker threads. `post` delivers results to the UI thread.
pub fn init(post: impl Fn(ThumbReady) + Send + Sync + 'static) {
    let queue = Arc::new(Queue { jobs: Mutex::new(Vec::new()), cv: Condvar::new() });
    let post = Arc::new(post);
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2).clamp(1, 4);
    for i in 0..n {
        let q = queue.clone();
        let post = post.clone();
        std::thread::Builder::new()
            .name(format!("thumb-{i}"))
            .spawn(move || {
                // Background priority: thumbnails must never compete with the UI.
                unsafe {
                    libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                }
                loop {
                    let job = {
                        let mut jobs = q.jobs.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if let Some(j) = jobs.pop() {
                                break j;
                            }
                            jobs = q.cv.wait(jobs).unwrap_or_else(|e| e.into_inner());
                        }
                    };
                    let (key, path) = job;
                    let (w, h, rgba) = generate(&path).unwrap_or((0, 0, Vec::new()));
                    let opaque = rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255);
                    post(ThumbReady { key, w, h, rgba, opaque });
                }
            })
            .ok();
    }
    STATE.with(|s| *s.borrow_mut() = Some(Thumbs { states: AHashMap::new(), queue }));
}

fn thumb_key(e: &fsx::Entry) -> ImageKey {
    use std::hash::{Hash, Hasher};
    let mut h = ahash::AHasher::default();
    "thumb".hash(&mut h);
    e.path.hash(&mut h);
    e.modified.hash(&mut h);
    e.size.hash(&mut h);
    h.finish() | (1 << 62)
}

/// Request the icon image of a file (an application's desktop file or an image) for a menu.
/// Returns the image key it will be uploaded under; draw it only once resident. `res`, when
/// given, lets an image evicted from the GPU cache be requested again.
pub fn request_icon(path: &std::path::Path, res: Option<&gfx::Resources>) -> ImageKey {
    use std::hash::{Hash, Hasher};
    let mut h = ahash::AHasher::default();
    "menu-icon".hash(&mut h);
    path.hash(&mut h);
    let key = h.finish() | (1 << 62);
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(t) = s.as_mut() else { return };
        let evicted = matches!(t.states.get(&key), Some(State::Ready(_))) && res.is_some_and(|r| !r.has_image(key));
        if evicted || !t.states.contains_key(&key) {
            t.states.insert(key, State::Pending);
            let mut jobs = t.queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.push((key, path.to_path_buf()));
            t.queue.cv.notify_one();
        }
    });
    key
}

/// Whether we can make a thumbnail for this kind of file.
pub fn supported(e: &fsx::Entry) -> bool {
    if e.is_dir() || e.size == 0 || e.size > MAX_BYTES {
        return false;
    }
    let m: &str = &e.mime;
    if m == "application/x-desktop" || e.name.ends_with(".desktop") || e.path.extension().is_some_and(|x| x == "desktop") {
        return true;
    }
    matches!(m, "image/png" | "image/jpeg" | "image/gif" | "image/webp" | "image/bmp" | "image/tiff" | "image/x-icon" | "image/vnd.microsoft.icon" | "image/svg+xml")
}

/// Draw the thumbnail of `e` fitted in `r` if it is ready; requests it otherwise. Returns false
/// when nothing was drawn (draw the generic icon instead).
pub fn draw_thumbnail(ui: &mut Ui, e: &fsx::Entry, r: Rect) -> bool {
    draw_thumbnail_ex(ui, e, r, true)
}

/// `draw_thumbnail` without the frame shadow (large previews, where a shadow would show through
/// transparent images).
pub fn draw_thumbnail_ex(ui: &mut Ui, e: &fsx::Entry, r: Rect, frame: bool) -> bool {
    if !supported(e) {
        return false;
    }
    let key = thumb_key(e);
    let state = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let t = s.as_mut()?;
        match t.states.get(&key) {
            Some(st) => Some(*st),
            None => {
                t.states.insert(key, State::Pending);
                let mut jobs = t.queue.jobs.lock().unwrap_or_else(|e| e.into_inner());
                jobs.push((key, e.path.to_path_buf()));
                // Bound the backlog: drop the oldest requests (scrolled away).
                let len = jobs.len();
                if len > 512 {
                    let drop: Vec<_> = jobs.drain(..len - 512).collect();
                    for (k, _) in drop {
                        t.states.remove(&k);
                    }
                }
                t.queue.cv.notify_one();
                Some(State::Pending)
            }
        }
    });
    match state {
        Some(State::Ready(opaque)) => {
            if !ui.res.has_image(key) {
                // Evicted from the GPU cache: generate again.
                STATE.with(|s| {
                    if let Some(t) = s.borrow_mut().as_mut() {
                        t.states.remove(&key);
                    }
                });
                return false;
            }
            // Thumbnails get a subtle frame like Finder's image icons.
            let fit = gfx::fit_rect(ui.res.image_size(key).map(|s| s.0 as f32).unwrap_or(1.0), ui.res.image_size(key).map(|s| s.1 as f32).unwrap_or(1.0), r);
            if frame && opaque {
                ui.shadow(fit, 2.0, gfx::pt(0.0, 1.0), 2.0, 0.0, gfx::Color::rgba(0.0, 0.0, 0.0, 0.25));
            }
            ui.image(key, fit, 2.0, 1.0);
            true
        }
        _ => false,
    }
}

/// The icon file of a desktop entry (worker thread).
fn desktop_icon(path: &std::path::Path) -> Option<PathBuf> {
    static THEME: std::sync::OnceLock<desktop::icons::IconTheme> = std::sync::OnceLock::new();
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let mut icon = None;
    for line in text.lines() {
        let l = line.trim();
        if l.starts_with('[') {
            in_entry = l == "[Desktop Entry]";
            continue;
        }
        if in_entry && let Some(v) = l.strip_prefix("Icon=") {
            icon = Some(v.trim().to_string());
            break;
        }
    }
    let icon = icon?;
    if icon.starts_with('/') {
        return Some(PathBuf::from(icon));
    }
    THEME.get_or_init(desktop::icons::IconTheme::from_env).lookup_with_fallbacks(&icon, 256, 1)
}

/// Upload a finished thumbnail (UI thread).
pub fn deliver(res: &mut gfx::Resources, t: ThumbReady) {
    let ok = !t.rgba.is_empty();
    if ok {
        res.set_image(t.key, t.w, t.h, t.rgba);
    }
    STATE.with(|s| {
        if let Some(th) = s.borrow_mut().as_mut() {
            th.states.insert(t.key, if ok { State::Ready(t.opaque) } else { State::Failed });
        }
    });
}

fn premultiply(mut v: Vec<u8>) -> Vec<u8> {
    for px in v.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a < 255 {
            px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
        }
    }
    v
}

/// Decode and downscale an image file.
pub fn generate(path: &std::path::Path) -> Option<(u32, u32, Vec<u8>)> {
    let lower = path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase());
    if lower.as_deref() == Some("desktop") {
        // Applications show their own icon (from the icon theme or an absolute path).
        return generate(&desktop_icon(path)?);
    }
    if lower.as_deref() == Some("svg") {
        let data = std::fs::read(path).ok()?;
        let opt = resvg::usvg::Options::default();
        let src = String::from_utf8_lossy(&data);
        let tree = resvg::usvg::Tree::from_str(&src, &opt, &resvg::usvg::Resolvers::default()).ok()?;
        let sz = tree.size();
        let s = (MAX_DIM as f32 / sz.width().max(sz.height())).min(4.0);
        let (w, h) = (((sz.width() * s).ceil() as u32).max(1), ((sz.height() * s).ceil() as u32).max(1));
        let mut pm = resvg::tiny_skia::Pixmap::new(w, h)?;
        resvg::render(&tree, resvg::tiny_skia::Transform::from_scale(s, s), &mut pm.as_mut());
        return Some((w, h, pm.take()));
    }
    let reader = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?;
    let mut dec = reader.into_decoder().ok()?;
    let orientation = image::ImageDecoder::orientation(&mut dec).ok();
    let mut img = image::DynamicImage::from_decoder(dec).ok()?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    let img = if img.width() > MAX_DIM || img.height() > MAX_DIM { img.thumbnail(MAX_DIM, MAX_DIM) } else { img };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Some((w, h, premultiply(rgba.into_raw())))
}
