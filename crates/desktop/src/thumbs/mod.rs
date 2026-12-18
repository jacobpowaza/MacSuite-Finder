//! Thumbnails following the freedesktop Thumbnail Managing Standard.
//!
//! * [`cache`]: paths, validation and atomic writing of cached thumbnails and fail markers.
//! * [`Thumbnailer::generate`]: the blocking pipeline for one file — valid cached thumbnail,
//!   else built-in generation (raster images, SVG), else an external thumbnailer; the result is
//!   written to the cache.
//! * [`ThumbnailService`]: a bounded worker pool with priorities and cancellation that delivers
//!   RGBA8 results to a callback (on a worker thread). Request thumbnails for visible items
//!   with a high priority and cancel them when they scroll away.

pub mod cache;
pub mod external;
pub mod generate;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};

pub use cache::ThumbSize;
pub use external::ExternalThumbnailer;

use crate::xdg::XdgDirs;

/// Thumbnailing settings.
#[derive(Debug, Clone)]
pub struct ThumbnailConfig {
    /// `$XDG_CACHE_HOME/thumbnails`.
    pub cache_dir: PathBuf,
    /// Data directories searched for `thumbnailers/*.thumbnailer`.
    pub data_dirs: Vec<PathBuf>,
    /// Files larger than this are not thumbnailed.
    pub max_file_size: u64,
    /// Worker threads of a [`ThumbnailService`].
    pub workers: usize,
    /// Time limit for one external thumbnailer run.
    pub external_timeout: Duration,
    /// Run external thumbnailers inside bubblewrap when it is available.
    pub sandbox: bool,
    /// Store generated thumbnails and fail markers in the cache.
    pub write_cache: bool,
    /// Directory name under `fail/` for failure markers.
    pub fail_app: String,
}

impl ThumbnailConfig {
    pub fn new(xdg: &XdgDirs) -> ThumbnailConfig {
        let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        ThumbnailConfig {
            cache_dir: xdg.cache_home.join("thumbnails"),
            data_dirs: xdg.all_data_dirs(),
            max_file_size: 512 * 1024 * 1024,
            workers: (cpus / 2).clamp(1, 4),
            external_timeout: Duration::from_secs(20),
            sandbox: true,
            write_cache: true,
            fail_app: format!("macsuite-finder-{}", env!("CARGO_PKG_VERSION")),
        }
    }
}

/// A thumbnail image.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    /// Straight (non-premultiplied) RGBA8, `width * height * 4` bytes.
    pub rgba: Arc<Vec<u8>>,
    /// The cache file it was read from or written to.
    pub cache_path: Option<PathBuf>,
    pub from_cache: bool,
}

/// Why no thumbnail was produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbError {
    /// The file does not exist (any more).
    NotFound,
    /// Not a regular file, or no generator for its type.
    Unsupported,
    /// Larger than [`ThumbnailConfig::max_file_size`].
    TooLarge,
    /// The file is itself in the thumbnail cache.
    InThumbnailCache,
    /// A previous attempt failed and the file has not changed since.
    PreviouslyFailed,
    /// The request was cancelled.
    Cancelled,
    /// Generation failed.
    Failed(String),
}

impl std::fmt::Display for ThumbError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ThumbError::NotFound => f.write_str("file not found"),
            ThumbError::Unsupported => f.write_str("no thumbnailer for this kind of file"),
            ThumbError::TooLarge => f.write_str("file too large to thumbnail"),
            ThumbError::InThumbnailCache => f.write_str("file is in the thumbnail cache"),
            ThumbError::PreviouslyFailed => f.write_str("thumbnailing failed before"),
            ThumbError::Cancelled => f.write_str("cancelled"),
            ThumbError::Failed(m) => write!(f, "thumbnailing failed: {m}"),
        }
    }
}

impl std::error::Error for ThumbError {}

/// The thumbnailing pipeline (thread-safe; share behind an `Arc`).
#[derive(Debug)]
pub struct Thumbnailer {
    config: ThumbnailConfig,
    externals: OnceLock<Vec<ExternalThumbnailer>>,
}

impl Thumbnailer {
    pub fn new(config: ThumbnailConfig) -> Thumbnailer {
        Thumbnailer { config, externals: OnceLock::new() }
    }

    pub fn config(&self) -> &ThumbnailConfig {
        &self.config
    }

    /// Installed external thumbnailers (discovered on first use; blocking I/O).
    pub fn externals(&self) -> &[ExternalThumbnailer] {
        self.externals.get_or_init(|| external::discover(&self.config.data_dirs))
    }

    /// Whether some generator handles `mime` (may discover thumbnailers: blocking I/O once).
    pub fn can_thumbnail(&self, mime: &str) -> bool {
        generate::can_generate(mime) || external::find_for_mime(self.externals(), mime).is_some()
    }

    /// The path of a valid cached thumbnail of `path` at `size` or larger, if any (blocking
    /// I/O: a stat and a PNG header read per size).
    pub fn cached(&self, path: &Path, size: ThumbSize) -> Option<PathBuf> {
        let meta = std::fs::metadata(path).ok()?;
        let uri = crate::uri::path_to_uri(path);
        ThumbSize::ALL.into_iter().filter(|s| *s >= size).map(|s| cache::thumbnail_path(&self.config.cache_dir, &uri, s)).find(|p| cache::is_valid(p, &uri, cache::file_mtime(&meta), meta.len()))
    }

    /// Produce a thumbnail for `path` (blocking; CPU and I/O heavy). See the module docs.
    pub fn generate(&self, path: &Path, size: ThumbSize, cancel: Option<&AtomicBool>) -> Result<Thumbnail, ThumbError> {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(|e| if e.kind() == std::io::ErrorKind::NotFound { ThumbError::NotFound } else { ThumbError::Failed(e.to_string()) })?;
        if !meta.is_file() {
            return Err(ThumbError::Unsupported);
        }
        let cfg = &self.config;
        if cache::is_inside_cache(&cfg.cache_dir, path) {
            return Err(ThumbError::InThumbnailCache);
        }
        let uri = crate::uri::path_to_uri(path);
        let (mtime, fsize) = (meta.mtime(), meta.len());
        for s in ThumbSize::ALL.into_iter().filter(|s| *s >= size) {
            let p = cache::thumbnail_path(&cfg.cache_dir, &uri, s);
            if cache::is_valid(&p, &uri, mtime, fsize)
                && let Some((w, h, rgba)) = cache::load_rgba(&p)
            {
                return Ok(Thumbnail { width: w, height: h, rgba: Arc::new(rgba), cache_path: Some(p), from_cache: true });
            }
        }
        if cache::is_valid(&cache::fail_path(&cfg.cache_dir, &uri, &cfg.fail_app), &uri, mtime, fsize) {
            return Err(ThumbError::PreviouslyFailed);
        }
        if fsize > cfg.max_file_size {
            return Err(ThumbError::TooLarge);
        }
        let name = crate::uri::display_name(path);
        let mime = fsx::mime::MimeDb::get().detect(path, &name, fsize);
        let px = size.pixels();
        let result = match generate::generate(path, &mime, px) {
            Some(r) => r.map_err(ThumbError::Failed),
            None => match external::find_for_mime(self.externals(), &mime) {
                Some(t) => external::run(t, path, &uri, px, cfg.external_timeout, cfg.sandbox, cancel).map_err(|e| match e {
                    external::RunError::Cancelled => ThumbError::Cancelled,
                    external::RunError::Failed(m) => ThumbError::Failed(m),
                }),
                None => Err(ThumbError::Unsupported),
            },
        };
        let software = format!("MacSuite Finder {}", env!("CARGO_PKG_VERSION"));
        match result {
            Ok(img) => {
                let (w, h) = (img.width(), img.height());
                let rgba = img.into_raw();
                let mut cache_path = None;
                if cfg.write_cache {
                    let dest = cache::thumbnail_path(&cfg.cache_dir, &uri, size);
                    match cache::write_thumbnail(&dest, w, h, &rgba, &cache::standard_text(&uri, mtime, fsize, Some(&mime), &software)) {
                        Ok(()) => cache_path = Some(dest),
                        Err(e) => log::warn!("could not write thumbnail for {}: {e}", path.display()),
                    }
                }
                Ok(Thumbnail { width: w, height: h, rgba: Arc::new(rgba), cache_path, from_cache: false })
            }
            Err(ThumbError::Failed(m)) => {
                if cfg.write_cache && !cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    let _ = cache::write_fail_marker(&cfg.cache_dir, &cfg.fail_app, &uri, mtime, fsize, &software);
                }
                Err(ThumbError::Failed(m))
            }
            Err(e) => Err(e),
        }
    }
}

/// Identifies a request to a [`ThumbnailService`].
pub type RequestId = u64;

/// A finished request.
#[derive(Debug, Clone)]
pub struct ThumbResult {
    pub id: RequestId,
    pub path: PathBuf,
    pub size: ThumbSize,
    pub result: Result<Thumbnail, ThumbError>,
}

struct Job {
    id: RequestId,
    path: PathBuf,
    size: ThumbSize,
}

/// Queue key: higher priority first, then first come first served.
type Key = (std::cmp::Reverse<i32>, u64);

#[derive(Default)]
struct Queue {
    jobs: BTreeMap<Key, Job>,
    keys: HashMap<RequestId, Key>,
    by_target: HashMap<(PathBuf, ThumbSize), RequestId>,
    running: HashMap<RequestId, Arc<AtomicBool>>,
    seq: u64,
    shutdown: bool,
}

struct PoolShared {
    queue: Mutex<Queue>,
    cv: Condvar,
    thumbnailer: Arc<Thumbnailer>,
    callback: Box<dyn Fn(ThumbResult) + Send + Sync>,
}

/// A pool of thumbnail workers. Dropping it cancels everything and lets the workers exit
/// (without blocking).
pub struct ThumbnailService {
    shared: Arc<PoolShared>,
    next_id: AtomicU64,
}

impl ThumbnailService {
    /// Start `thumbnailer.config().workers` worker threads. `on_result` is called on a worker
    /// thread for every finished request that was not cancelled.
    pub fn new(thumbnailer: Arc<Thumbnailer>, on_result: impl Fn(ThumbResult) + Send + Sync + 'static) -> ThumbnailService {
        let workers = thumbnailer.config().workers.max(1);
        let shared = Arc::new(PoolShared { queue: Mutex::new(Queue::default()), cv: Condvar::new(), thumbnailer, callback: Box::new(on_result) });
        for i in 0..workers {
            let s = shared.clone();
            std::thread::Builder::new().name(format!("thumbnail-{i}")).spawn(move || worker(s)).expect("spawn thumbnail worker");
        }
        ThumbnailService { shared, next_id: AtomicU64::new(1) }
    }

    /// Queue a thumbnail (no I/O). Larger `priority` runs first. A pending request for the same
    /// file and size is reused (its priority raised if needed) and its id returned.
    pub fn request(&self, path: &Path, size: ThumbSize, priority: i32) -> RequestId {
        let mut q = self.shared.queue.lock();
        let target = (path.to_path_buf(), size);
        if let Some(&id) = q.by_target.get(&target) {
            if let Some(&key) = q.keys.get(&id)
                && priority > key.0.0
            {
                reprioritize(&mut q, id, priority);
            }
            return id;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        q.seq += 1;
        let key = (std::cmp::Reverse(priority), q.seq);
        q.jobs.insert(key, Job { id, path: path.to_path_buf(), size });
        q.keys.insert(id, key);
        q.by_target.insert(target, id);
        drop(q);
        self.shared.cv.notify_one();
        id
    }

    /// Change the priority of a queued request (e.g. it became visible).
    pub fn set_priority(&self, id: RequestId, priority: i32) {
        reprioritize(&mut self.shared.queue.lock(), id, priority);
    }

    /// Cancel a request: drop it from the queue, or stop it if running (an external
    /// thumbnailer is killed). No result is delivered for it.
    pub fn cancel(&self, id: RequestId) {
        let mut q = self.shared.queue.lock();
        if let Some(key) = q.keys.remove(&id) {
            if let Some(job) = q.jobs.remove(&key) {
                q.by_target.remove(&(job.path, job.size));
            }
        } else if let Some(flag) = q.running.get(&id) {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Cancel every queued and running request.
    pub fn cancel_all(&self) {
        let mut q = self.shared.queue.lock();
        q.jobs.clear();
        q.keys.clear();
        q.by_target.clear();
        for f in q.running.values() {
            f.store(true, Ordering::Relaxed);
        }
    }

    /// Requests waiting or running.
    pub fn pending(&self) -> usize {
        let q = self.shared.queue.lock();
        q.jobs.len() + q.running.len()
    }

    pub fn thumbnailer(&self) -> &Arc<Thumbnailer> {
        &self.shared.thumbnailer
    }
}

fn reprioritize(q: &mut Queue, id: RequestId, priority: i32) {
    if let Some(key) = q.keys.get(&id).copied()
        && let Some(job) = q.jobs.remove(&key)
    {
        let nk = (std::cmp::Reverse(priority), key.1);
        q.jobs.insert(nk, job);
        q.keys.insert(id, nk);
    }
}

impl Drop for ThumbnailService {
    fn drop(&mut self) {
        self.cancel_all();
        self.shared.queue.lock().shutdown = true;
        self.shared.cv.notify_all();
    }
}

fn worker(s: Arc<PoolShared>) {
    loop {
        let (job, flag) = {
            let mut q = s.queue.lock();
            loop {
                if q.shutdown {
                    return;
                }
                if let Some((key, job)) = q.jobs.pop_first() {
                    let _ = key;
                    q.keys.remove(&job.id);
                    let flag = Arc::new(AtomicBool::new(false));
                    q.running.insert(job.id, flag.clone());
                    break (job, flag);
                }
                s.cv.wait(&mut q);
            }
        };
        let result = s.thumbnailer.generate(&job.path, job.size, Some(&flag));
        {
            let mut q = s.queue.lock();
            q.running.remove(&job.id);
            if q.by_target.get(&(job.path.clone(), job.size)) == Some(&job.id) {
                q.by_target.remove(&(job.path.clone(), job.size));
            }
        }
        if !flag.load(Ordering::Relaxed) && result != Err(ThumbError::Cancelled) {
            (s.callback)(ThumbResult { id: job.id, path: job.path, size: job.size, result });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, Thumbnailer) {
        let t = tempfile::tempdir().unwrap();
        let mut cfg = ThumbnailConfig::new(&XdgDirs::rooted_at(t.path()));
        cfg.workers = 2;
        cfg.data_dirs = vec![];
        (t, Thumbnailer::new(cfg))
    }

    #[test]
    fn pipeline_caches_and_validates() {
        let (t, th) = setup();
        let img = t.path().join("photo.png");
        image::RgbaImage::from_pixel(300, 300, image::Rgba([9, 8, 7, 255])).save(&img).unwrap();
        assert!(th.cached(&img, ThumbSize::Normal).is_none());
        let a = th.generate(&img, ThumbSize::Normal, None).unwrap();
        assert!(!a.from_cache);
        assert_eq!((a.width, a.height), (128, 128));
        let cp = a.cache_path.clone().unwrap();
        assert!(cp.starts_with(t.path().join("cache/thumbnails/normal")));
        let meta = cache::read_meta(&cp).unwrap();
        assert_eq!(meta.uri.as_deref(), Some(crate::uri::path_to_uri(&img).as_str()));
        assert_eq!(meta.mime.as_deref(), Some("image/png"));
        let b = th.generate(&img, ThumbSize::Normal, None).unwrap();
        assert!(b.from_cache);
        assert_eq!(b.rgba, a.rgba);
        assert_eq!(th.cached(&img, ThumbSize::Normal), Some(cp.clone()));

        // Modifying the file invalidates the thumbnail.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(10);
        std::fs::File::options().write(true).open(&img).unwrap().set_modified(later).unwrap();
        assert!(th.cached(&img, ThumbSize::Normal).is_none());
        assert!(!th.generate(&img, ThumbSize::Normal, None).unwrap().from_cache);

        // Files in the cache itself are refused.
        assert_eq!(th.generate(&cp, ThumbSize::Normal, None), Err(ThumbError::InThumbnailCache));

        // Broken image: failure marker, then PreviouslyFailed.
        let bad = t.path().join("broken.png");
        std::fs::write(&bad, b"\x89PNG garbage").unwrap();
        assert!(matches!(th.generate(&bad, ThumbSize::Large, None), Err(ThumbError::Failed(_))));
        assert_eq!(th.generate(&bad, ThumbSize::Large, None), Err(ThumbError::PreviouslyFailed));

        let txt = t.path().join("notes.txt");
        std::fs::write(&txt, "hello").unwrap();
        assert_eq!(th.generate(&txt, ThumbSize::Normal, None), Err(ThumbError::Unsupported));
        assert_eq!(th.generate(&t.path().join("gone.png"), ThumbSize::Normal, None), Err(ThumbError::NotFound));
        assert_eq!(th.generate(t.path(), ThumbSize::Normal, None), Err(ThumbError::Unsupported));
    }

    #[test]
    fn size_limit() {
        let (t, mut th) = setup();
        th.config.max_file_size = 10;
        let img = t.path().join("big.png");
        image::RgbaImage::from_pixel(10, 10, image::Rgba([0, 0, 0, 255])).save(&img).unwrap();
        assert_eq!(th.generate(&img, ThumbSize::Normal, None), Err(ThumbError::TooLarge));
    }

    #[test]
    fn service_delivers_and_cancels() {
        let (t, th) = setup();
        let mut paths = Vec::new();
        for i in 0..6 {
            let p = t.path().join(format!("img{i}.png"));
            image::RgbaImage::from_pixel(64, 32, image::Rgba([i, 0, 0, 255])).save(&p).unwrap();
            paths.push(p);
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let tx = Mutex::new(tx);
        let svc = ThumbnailService::new(Arc::new(th), move |r| {
            let _ = tx.lock().send(r);
        });
        // Cancel the lowest-priority request right away; it may already be running.
        let ids: Vec<RequestId> = {
            let ids: Vec<RequestId> = paths.iter().enumerate().map(|(i, p)| svc.request(p, ThumbSize::Normal, i as i32)).collect();
            svc.cancel(ids[0]);
            ids
        };
        // A duplicate of a pending request reuses its id; on a fast machine the original may
        // already have finished, and then the duplicate is a new request with its own result.
        let dup = svc.request(&paths[3], ThumbSize::Normal, 100);
        let mut ids = ids;
        if dup != ids[3] {
            ids.push(dup);
        }
        let mut got = Vec::new();
        while let Ok(r) = rx.recv_timeout(std::time::Duration::from_secs(10)) {
            let thumb = r.result.unwrap();
            assert_eq!((thumb.width, thumb.height), (64, 32));
            assert_eq!(thumb.rgba.len(), 64 * 32 * 4);
            got.push(r.id);
            if got.len() + 1 >= ids.len() {
                break;
            }
        }
        // The cancelled request may already have been running; otherwise it never reports.
        assert!(got.len() >= ids.len() - 1);
        assert!(got.iter().all(|id| ids.contains(id)));
        assert!(rx.recv_timeout(std::time::Duration::from_millis(300)).is_err() || got.contains(&ids[0]));
        drop(svc);
    }

    #[test]
    fn priorities_order_the_queue() {
        let mut q = Queue::default();
        for (id, prio) in [(1u64, 0), (2, 5), (3, 0), (4, 5)] {
            q.seq += 1;
            let key = (std::cmp::Reverse(prio), q.seq);
            q.jobs.insert(key, Job { id, path: PathBuf::from(format!("/{id}")), size: ThumbSize::Normal });
            q.keys.insert(id, key);
        }
        reprioritize(&mut q, 3, 10);
        let order: Vec<RequestId> = std::iter::from_fn(|| q.jobs.pop_first().map(|(_, j)| j.id)).collect();
        assert_eq!(order, vec![3, 2, 4, 1]);
    }
}
