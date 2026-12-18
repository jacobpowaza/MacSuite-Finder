//! Archives as folders: read-only browsing of ZIP, TAR (plain, gzip, bzip2, xz, zstd) and 7z
//! archives.
//!
//! * [`is_browsable_archive`] / [`is_browsable_mime`] — should double-click open it like a folder?
//! * [`list`] — stream the entries on a worker thread ([`ListEvent`]s, cancellable);
//!   [`list_sync`] does the same on the calling thread.
//! * [`ArchiveTree`] — the entries as a folder tree (intermediate folders are synthesized), one
//!   level at a time for the views; [`ArchiveNode::to_entry`] makes a listing [`Entry`](crate::Entry).
//! * Extracting items is an engine job:
//!   [`JobSpec::ExtractEntries`](crate::JobSpec::ExtractEntries) (progress, conflicts, cancel,
//!   undo), or [`JobSpec::ExtractAll`](crate::JobSpec::ExtractAll) for the whole archive in
//!   the same layout as Expand.
//! * [`extract_to_cache`] — extract one item into a private cache for Quick Look / Open;
//!   [`clear_archive_cache`] on exit.
//!
//! Encrypted entries are flagged ([`ArchiveEntry::encrypted`]); 7z archives with encrypted
//! headers can't even be listed without the password: [`list`] then finishes with
//! [`ErrorCode::PasswordRequired`] (or
//! [`ErrorCode::WrongPassword`]); ask and list again with
//! [`list_with_password`].

mod cache;
mod tree;

use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, ErrorKind, Read};
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub use cache::{PreviewCache, archive_cache_dir, clear_archive_cache, extract_to_cache, extract_to_cache_with};
pub use tree::{ArchiveNode, ArchiveTree};

use crate::error::{ErrorCode, FsError, display_name};
use crate::ops::ArchiveFormat;
use crate::ops::archive as core;

/// What an archive entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ArchiveEntryKind {
    File,
    Dir,
    Symlink,
    /// A tar hard link to another entry (`link_target`); its `size` is the target's.
    HardLink,
    /// Devices, FIFOs (never extracted).
    Special,
}

/// One entry of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Path inside the archive, relative and normalized (`docs/readme.txt`); never absolute,
    /// never with `..`.
    pub path: PathBuf,
    pub kind: ArchiveEntryKind,
    /// Uncompressed size in bytes (0 for folders).
    pub size: u64,
    /// Compressed size, where the format records it per entry (ZIP, 7z non-solid).
    pub compressed_size: Option<u64>,
    /// Modification time, Unix seconds.
    pub modified: Option<i64>,
    /// Unix permission bits, when stored.
    pub mode: Option<u32>,
    /// The entry's data is encrypted (extracting it needs a password).
    pub encrypted: bool,
    /// Symlink / hard link target as stored.
    pub link_target: Option<PathBuf>,
}

impl ArchiveEntry {
    pub fn is_dir(&self) -> bool {
        self.kind == ArchiveEntryKind::Dir
    }

    /// The last path component.
    pub fn name(&self) -> &std::ffi::OsStr {
        self.path.file_name().unwrap_or(self.path.as_os_str())
    }
}

/// Totals of a finished listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListSummary {
    pub format: ArchiveFormat,
    /// Entries delivered.
    pub entries: usize,
    /// Entries left out because their path is absolute or escapes the archive.
    pub rejected: usize,
    /// Entries whose data is encrypted.
    pub encrypted: usize,
}

/// A listing event.
#[derive(Debug)]
pub enum ListEvent {
    /// More entries (in archive order).
    Entries(Vec<ArchiveEntry>),
    /// The end: the summary, or why the archive can't be read (also `Cancelled`).
    Finished(Result<ListSummary, FsError>),
}

/// A running listing; dropping it cancels the listing.
pub struct ListHandle {
    cancel: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl ListHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Block until the listing has finished and its last event was delivered.
    pub fn wait(mut self) {
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for ListHandle {
    fn drop(&mut self) {
        if self.thread.is_some() {
            self.cancel.store(true, Ordering::Relaxed);
        }
    }
}

const BATCH_EVERY: Duration = Duration::from_millis(50);
const BATCH_MAX: usize = 2048;

/// Stream the entries of `archive` on a worker thread: [`ListEvent::Entries`] batches (at
/// least every 50 ms while entries arrive), then one [`ListEvent::Finished`].
pub fn list(archive: impl Into<PathBuf>, on_event: impl Fn(ListEvent) + Send + 'static) -> ListHandle {
    list_with_password(archive, None, on_event)
}

/// [`list`] for 7z archives with encrypted headers (the password is ignored by other formats:
/// their names are never encrypted).
pub fn list_with_password(archive: impl Into<PathBuf>, password: Option<String>, on_event: impl Fn(ListEvent) + Send + 'static) -> ListHandle {
    let archive = archive.into();
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    let thread = std::thread::Builder::new()
        .name("fsx-archive-list".into())
        .spawn(move || {
            let r = list_sync(&archive, password.as_deref(), &c, &mut |batch| on_event(ListEvent::Entries(batch)));
            on_event(ListEvent::Finished(r));
        })
        .map_err(|e| log::error!("cannot spawn archive listing thread: {e}"))
        .ok();
    ListHandle { cancel, thread }
}

/// Reader that fails once `cancel` is set.
struct Cancellable<'c, R> {
    inner: R,
    cancel: &'c AtomicBool,
}

impl<R: Read> Read for Cancellable<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            // Not `Interrupted`: readers retry those forever.
            return Err(std::io::Error::other("cancelled"));
        }
        self.inner.read(buf)
    }
}

/// Batches entries for the callback.
struct Batcher<'f> {
    buf: Vec<ArchiveEntry>,
    last: Instant,
    sink: &'f mut dyn FnMut(Vec<ArchiveEntry>),
    count: usize,
    encrypted: usize,
}

impl Batcher<'_> {
    fn push(&mut self, e: ArchiveEntry) {
        self.count += 1;
        if e.encrypted {
            self.encrypted += 1;
        }
        self.buf.push(e);
        if self.buf.len() >= BATCH_MAX || self.last.elapsed() >= BATCH_EVERY {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.last = Instant::now();
        if !self.buf.is_empty() {
            (self.sink)(std::mem::take(&mut self.buf));
        }
    }
}

fn bad(archive: &Path, detail: impl std::fmt::Display) -> FsError {
    FsError::with_code(ErrorCode::BadArchive, archive, format!("“{}” can’t be opened. It is in an unsupported format or is damaged ({detail}).", display_name(archive)))
}

/// The format to browse `archive` as, or `None` if it isn't a multi-entry archive.
pub fn browse_format(archive: &Path) -> Option<ArchiveFormat> {
    let f = core::archive_format(archive)?;
    if f.is_multi_entry() {
        return Some(f);
    }
    // `foo.gz` may still be a tar inside.
    let tarred = match f {
        ArchiveFormat::Gz => ArchiveFormat::TarGz,
        ArchiveFormat::Bz2 => ArchiveFormat::TarBz2,
        ArchiveFormat::Xz => ArchiveFormat::TarXz,
        ArchiveFormat::Zst => ArchiveFormat::TarZst,
        other => other,
    };
    let file = File::open(archive).ok()?;
    let mut d = decoder(tarred, BufReader::new(file)).ok()?;
    let mut head = vec![0u8; 512];
    let mut n = 0;
    while n < head.len() {
        match d.read(&mut head[n..]) {
            Ok(0) | Err(_) => break,
            Ok(k) => n += k,
        }
    }
    (n >= 262 && &head[257..262] == b"ustar").then_some(tarred)
}

/// Decompressing reader for the tar family.
fn decoder<'a, R: Read + 'a>(fmt: ArchiveFormat, r: R) -> std::io::Result<Box<dyn Read + 'a>> {
    Ok(match fmt {
        ArchiveFormat::TarGz | ArchiveFormat::Gz => Box::new(flate2::read::MultiGzDecoder::new(r)),
        ArchiveFormat::TarBz2 | ArchiveFormat::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(r)),
        ArchiveFormat::TarXz | ArchiveFormat::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(r)),
        ArchiveFormat::TarZst | ArchiveFormat::Zst => Box::new(zstd::stream::read::Decoder::new(r)?),
        _ => Box::new(r),
    })
}

/// MIME types that open as folders.
const BROWSABLE_MIME: &[&str] = &[
    "application/zip",
    "application/x-zip",
    "application/x-zip-compressed",
    "application/x-tar",
    "application/x-gtar",
    "application/x-compressed-tar",
    "application/x-bzip-compressed-tar",
    "application/x-bzip2-compressed-tar",
    "application/x-xz-compressed-tar",
    "application/x-zstd-compressed-tar",
    "application/x-7z-compressed",
];

/// Check extension only. Unlike is_browsable_archive this never opens or stats the file.
pub fn browsable_name(path: &Path) -> bool {
    core::format_by_name(path).is_some_and(ArchiveFormat::is_multi_entry)
}

/// True for the MIME types of archives that open like folders (ZIP, TAR family, 7z). Documents
/// that are ZIP containers (`.docx`, `.odt`, `.epub`, `.jar`, …) have their own types and are
/// not browsable.
pub fn is_browsable_mime(mime: &str) -> bool {
    BROWSABLE_MIME.contains(&mime)
}

/// Should `path` open like a folder? Decided by the file name (extension, then the
/// shared-mime-info type), falling back to the leading bytes for names that say nothing.
/// Reads at most a few hundred bytes; folders and missing files are `false`.
pub fn is_browsable_archive(path: &Path) -> bool {
    if let Some(f) = core::format_by_name(path) {
        return f.is_multi_entry() || (std::fs::metadata(path).is_ok_and(|m| m.is_file()) && browse_format(path).is_some());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let db = crate::mime::MimeDb::get();
    if let Some(m) = db.from_name(&name) {
        return is_browsable_mime(db.unalias(m));
    }
    std::fs::metadata(path).is_ok_and(|m| m.is_file()) && core::format_by_magic(path).is_some() && browse_format(path).is_some()
}

/// For a path that may point inside an archive (`/x/a.zip/docs/readme.txt`), the archive and
/// the path inside it (`/x/a.zip`, `docs/readme.txt`). `None` when no ancestor is a browsable
/// archive file. Stats the ancestors (blocking).
pub fn split_archive_path(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut cur = path;
    loop {
        match std::fs::metadata(cur) {
            Ok(m) if m.is_file() => {
                if is_browsable_archive(cur) {
                    let inner = path.strip_prefix(cur).ok()?.to_path_buf();
                    return Some((cur.to_path_buf(), inner));
                }
                return None;
            }
            Ok(_) => return None,
            Err(_) => cur = cur.parent()?,
        }
    }
}

/// List `archive` on the calling thread, handing batches of entries to `on_batch`. Stops early
/// (with `ErrorCode::Cancelled`) once `cancel` is set.
pub fn list_sync(archive: &Path, password: Option<&str>, cancel: &AtomicBool, on_batch: &mut dyn FnMut(Vec<ArchiveEntry>)) -> Result<ListSummary, FsError> {
    let format = browse_format(archive).ok_or_else(|| {
        if std::fs::metadata(archive).is_err() {
            FsError::from_io(&std::io::Error::from(ErrorKind::NotFound), archive)
        } else {
            bad(archive, "unknown format")
        }
    })?;
    let mut b = Batcher { buf: Vec::new(), last: Instant::now(), sink: on_batch, count: 0, encrypted: 0 };
    let rejected = match format {
        ArchiveFormat::Zip => list_zip(archive, cancel, &mut b)?,
        ArchiveFormat::SevenZ => list_7z(archive, password, cancel, &mut b)?,
        _ => list_tar(archive, format, cancel, &mut b)?,
    };
    b.flush();
    Ok(ListSummary { format, entries: b.count, rejected, encrypted: b.encrypted })
}

fn cancelled(cancel: &AtomicBool, archive: &Path) -> Result<(), FsError> {
    if cancel.load(Ordering::Relaxed) { Err(FsError::cancelled(archive)) } else { Ok(()) }
}

fn list_zip(archive: &Path, cancel: &AtomicBool, b: &mut Batcher<'_>) -> Result<usize, FsError> {
    if !core::zip_has_end_record(archive).map_err(|e| FsError::from_io(&e, archive))? {
        return Err(bad(archive, "the end of the archive is missing"));
    }
    let f = File::open(archive).map_err(|e| FsError::from_io(&e, archive))?;
    let za = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| match e {
        zip::result::ZipError::Io(io) => FsError::from_io(&io, archive),
        other => bad(archive, other),
    })?;
    let mut rejected = 0;
    for i in 0..za.len() {
        if i % 1024 == 0 {
            cancelled(cancel, archive)?;
        }
        let Ok(e) = za.by_index_data(i) else {
            rejected += 1;
            continue;
        };
        let raw = e.name_raw().to_vec();
        let name = e.name().ok().map(|n| n.into_owned().into_bytes()).unwrap_or(raw);
        if core::is_root_entry(&name) {
            continue;
        }
        let Some(path) = core::sanitize(&name) else {
            rejected += 1;
            continue;
        };
        let kind = if e.is_dir() {
            ArchiveEntryKind::Dir
        } else if e.is_symlink() {
            ArchiveEntryKind::Symlink
        } else {
            ArchiveEntryKind::File
        };
        let modified = e.last_modified().and_then(|dt| {
            crate::timefmt::from_local(crate::timefmt::LocalTime {
                year: dt.year() as i32,
                month: dt.month() as u32,
                day: dt.day() as u32,
                hour: dt.hour() as u32,
                minute: dt.minute() as u32,
                second: dt.second() as u32,
            })
        });
        b.push(ArchiveEntry {
            path,
            kind,
            size: if kind == ArchiveEntryKind::Dir { 0 } else { e.size() },
            compressed_size: Some(e.compressed_size()),
            modified,
            mode: e.unix_mode().map(|m| m & 0o7777),
            encrypted: e.encrypted(),
            link_target: None,
        });
    }
    Ok(rejected)
}

fn list_7z(archive: &Path, password: Option<&str>, cancel: &AtomicBool, b: &mut Batcher<'_>) -> Result<usize, FsError> {
    cancelled(cancel, archive)?;
    let (arch, _, _) = core::sevenz_open(archive, password)?;
    let mut rejected = 0;
    for (i, e) in arch.files.iter().enumerate() {
        if i % 1024 == 0 {
            cancelled(cancel, archive)?;
        }
        if e.is_anti_item {
            continue;
        }
        if core::is_root_entry(e.name.as_bytes()) {
            continue;
        }
        let Some(path) = core::sanitize(e.name.as_bytes()) else {
            rejected += 1;
            continue;
        };
        let unix = core::sevenz_unix_mode(e);
        let kind = if e.is_directory {
            ArchiveEntryKind::Dir
        } else if core::sevenz_is_symlink(e) {
            ArchiveEntryKind::Symlink
        } else {
            ArchiveEntryKind::File
        };
        b.push(ArchiveEntry {
            path,
            kind,
            size: e.size,
            compressed_size: (!arch.is_solid && e.has_stream).then_some(e.compressed_size).filter(|s| *s > 0),
            modified: core::sevenz_mtime(e),
            mode: unix.map(|m| m & 0o7777),
            encrypted: arch.is_file_encrypted(i),
            link_target: None,
        });
    }
    Ok(rejected)
}

fn list_tar(archive: &Path, format: ArchiveFormat, cancel: &AtomicBool, b: &mut Batcher<'_>) -> Result<usize, FsError> {
    let f = File::open(archive).map_err(|e| FsError::from_io(&e, archive))?;
    let read_err = |e: std::io::Error| if cancel.load(Ordering::Relaxed) { FsError::cancelled(archive) } else { bad(archive, e) };
    let r = decoder(format, Cancellable { inner: BufReader::with_capacity(1 << 20, f), cancel }).map_err(read_err)?;
    let mut ta = tar::Archive::new(r);
    let mut rejected = 0;
    let mut sizes: ahash::AHashMap<PathBuf, u64> = Default::default();
    for ent in ta.entries().map_err(read_err)? {
        let ent = ent.map_err(read_err)?;
        let raw = ent.path_bytes().into_owned();
        let h = ent.header();
        let et = h.entry_type();
        if et.is_pax_global_extensions() || et.is_pax_local_extensions() || et.is_gnu_longname() || et.is_gnu_longlink() {
            continue;
        }
        if core::is_root_entry(&raw) {
            continue;
        }
        let Some(path) = core::sanitize(&raw) else {
            rejected += 1;
            continue;
        };
        let link_target = ent.link_name_bytes().map(|l| PathBuf::from(OsString::from_vec(l.into_owned())));
        let kind = if et.is_dir() {
            ArchiveEntryKind::Dir
        } else if et.is_symlink() {
            ArchiveEntryKind::Symlink
        } else if et.is_hard_link() {
            ArchiveEntryKind::HardLink
        } else if et.is_file() || et.is_contiguous() || et.is_gnu_sparse() {
            ArchiveEntryKind::File
        } else {
            ArchiveEntryKind::Special
        };
        let mut size = if kind == ArchiveEntryKind::File { ent.size() } else { 0 };
        if kind == ArchiveEntryKind::HardLink {
            size = link_target.as_deref().and_then(|t| core::sanitize(t.as_os_str().as_encoded_bytes())).and_then(|t| sizes.get(&t).copied()).unwrap_or(0);
        } else if kind == ArchiveEntryKind::File {
            sizes.insert(path.clone(), size);
        }
        b.push(ArchiveEntry {
            path,
            kind,
            size,
            compressed_size: None,
            modified: h.mtime().ok().map(|t| t as i64),
            mode: h.mode().ok().map(|m| m & 0o7777),
            encrypted: false,
            link_target,
        });
    }
    cancelled(cancel, archive)?;
    Ok(rejected)
}
