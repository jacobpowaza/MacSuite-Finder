//! Compress (ZIP) and Expand (ZIP, 7z, tar with gzip/bzip2/xz/zstd, single-file
//! gzip/bzip2/xz/zstd), and extracting chosen entries of an archive (dragging items out of an
//! archive opened as a folder, Quick Look of an item inside an archive).
//!
//! Expanding writes into a hidden temporary folder next to the archive. When the archive holds
//! one top-level item, that item is moved out (with a Keep Both name if needed); otherwise the
//! temporary folder becomes a folder named after the archive — like Archive Utility.
//!
//! Extraction is hardened against hostile archives: absolute paths and `..` escapes are
//! rejected, files are created with `O_EXCL | O_NOFOLLOW` inside directories created by the
//! extractor, symbolic links are created only after all files and are removed again unless
//! they resolve inside the extraction folder, hard links must point at extracted files, and
//! device nodes are skipped. Set-user/group-ID bits are dropped.

use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, ErrorKind, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use super::control::{Ctx, Halt, R};
use super::fileops::{self, io_err, remove_tree_quiet, rename_noreplace};
use super::names::{archive_stem, compress_name, keep_both_name, partial_name};
use super::transfer::Out;
use super::{Phase, file_name};
use crate::error::{ErrorCode, FsError, display_name};
use crate::timefmt;

// ---------------------------------------------------------------------------------------------
// Compress

fn zip_err(e: zip::result::ZipError, p: &Path) -> Halt {
    match e {
        zip::result::ZipError::Io(io) => io_err(io, p),
        other => Halt::Error(FsError::with_code(ErrorCode::BadArchive, p, format!("The archive “{}” can’t be written: {other}", display_name(p)))),
    }
}

fn zip_time(secs: i64) -> zip::DateTime {
    let t = timefmt::local(secs);
    let year = t.year.clamp(1980, 2107) as u16;
    zip::DateTime::from_date_and_time(year, t.month as u8, t.day as u8, t.hour as u8, t.minute as u8, t.second as u8).unwrap_or_default()
}

/// Compress `items` (all in one folder) into a ZIP next to them.
pub(crate) fn run_compress(ctx: &mut Ctx, items: &[PathBuf], out: &mut Out) -> R<()> {
    let Some(first) = items.first() else { return Ok(()) };
    let dir = first.parent().unwrap_or(Path::new("/")).to_path_buf();
    ctx.set_phase(Phase::Preparing);
    let (bytes, n) = fileops::scan(ctx, items)?;
    ctx.total_bytes = bytes;
    ctx.total_items = n;
    ctx.set_phase(Phase::Running);
    let name = compress_name(&dir, items);
    let tmp = partial_name(&dir, &name);
    let r = write_zip(ctx, items, &tmp);
    if let Err(h) = r {
        if matches!(h, Halt::Cancelled) {
            ctx.set_phase(Phase::Cancelling);
        }
        let _ = std::fs::remove_file(&tmp);
        return Err(h);
    }
    // The chosen name may have been taken meanwhile: pick the next free one.
    let mut dst = dir.join(&name);
    loop {
        match rename_noreplace(&tmp, &dst) {
            Ok(()) => break,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => dst = dir.join(keep_both_name(&dir, &name, false)),
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                return Err(io_err(e, &dst));
            }
        }
    }
    fileops::sync_dir(&dir);
    out.created.push(dst.clone());
    out.results.push(dst);
    Ok(())
}

fn write_zip(ctx: &mut Ctx, items: &[PathBuf], tmp: &Path) -> R<()> {
    let f = OpenOptions::new().write(true).create_new(true).mode(0o644).open(tmp).map_err(|e| io_err(e, tmp))?;
    let mut zw = zip::ZipWriter::new(BufWriter::with_capacity(1 << 20, f));
    for it in items {
        let name = file_name(it).to_string_lossy().into_owned();
        add_to_zip(ctx, &mut zw, it, &name, tmp)?;
    }
    let w = zw.finish().map_err(|e| zip_err(e, tmp))?;
    let f = w.into_inner().map_err(|e| io_err(e.into_error(), tmp))?;
    f.sync_all().map_err(|e| io_err(e, tmp))?;
    Ok(())
}

fn add_to_zip(ctx: &mut Ctx, zw: &mut zip::ZipWriter<BufWriter<File>>, p: &Path, rel: &str, archive: &Path) -> R<()> {
    ctx.checkpoint()?;
    ctx.set_current(p);
    let m = fileops::lstat(p)?;
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .last_modified_time(zip_time(m.mtime()))
        .unix_permissions(m.mode() & 0o7777);
    if m.file_type().is_symlink() {
        let target = std::fs::read_link(p).map_err(|e| io_err(e, p))?;
        zw.add_symlink(rel, target.to_string_lossy(), opts).map_err(|e| zip_err(e, archive))?;
    } else if m.is_dir() {
        zw.add_directory(format!("{rel}/"), opts).map_err(|e| zip_err(e, archive))?;
        let mut children: Vec<PathBuf> = std::fs::read_dir(p).map_err(|e| io_err(e, p))?.flatten().map(|e| e.path()).collect();
        children.sort();
        for c in children {
            let child_rel = format!("{rel}/{}", file_name(&c).to_string_lossy());
            add_to_zip(ctx, zw, &c, &child_rel, archive)?;
        }
    } else if m.is_file() {
        let opts = opts.large_file(m.len() >= 0xFFFF_FFFF);
        zw.start_file(rel, opts).map_err(|e| zip_err(e, archive))?;
        let mut f = File::open(p).map_err(|e| io_err(e, p))?;
        let mut buf = vec![0u8; fileops::CHUNK];
        loop {
            ctx.checkpoint()?;
            let n = match f.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(io_err(e, p)),
            };
            zw.write_all(&buf[..n]).map_err(|e| io_err(e, archive))?;
            ctx.add_bytes(n as u64);
        }
    }
    // FIFOs, sockets and devices are not archived.
    ctx.item_done();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Expand

/// Archive formats Expand understands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    TarBz2,
    TarXz,
    TarZst,
    Gz,
    Bz2,
    Xz,
    Zst,
    /// 7-Zip (`.7z`), read with the pure-Rust `sevenz-rust2` decoder (LZMA, LZMA2, PPMd,
    /// BZip2, Deflate, Zstandard, AES-256).
    SevenZ,
}

impl ArchiveFormat {
    /// True for formats that hold several entries (shown as a folder); false for single-file
    /// compression (`.gz`, `.bz2`, `.xz`, `.zst`).
    pub fn is_multi_entry(self) -> bool {
        !matches!(self, ArchiveFormat::Gz | ArchiveFormat::Bz2 | ArchiveFormat::Xz | ArchiveFormat::Zst)
    }
}

/// The archive format of a file, from its name, falling back to its leading bytes.
pub fn archive_format(path: &Path) -> Option<ArchiveFormat> {
    if let Some(f) = format_by_name(path) {
        return Some(f);
    }
    format_by_magic(path)
}

/// The archive format from the name's extension alone.
pub(crate) fn format_by_name(path: &Path) -> Option<ArchiveFormat> {
    let n = file_name(path).to_string_lossy().to_lowercase();
    let by_name = [
        (".tar.gz", ArchiveFormat::TarGz),
        (".tgz", ArchiveFormat::TarGz),
        (".tar.bz2", ArchiveFormat::TarBz2),
        (".tbz2", ArchiveFormat::TarBz2),
        (".tbz", ArchiveFormat::TarBz2),
        (".tar.xz", ArchiveFormat::TarXz),
        (".txz", ArchiveFormat::TarXz),
        (".tar.zst", ArchiveFormat::TarZst),
        (".tzst", ArchiveFormat::TarZst),
        (".tar", ArchiveFormat::Tar),
        (".zip", ArchiveFormat::Zip),
        (".7z", ArchiveFormat::SevenZ),
        (".gz", ArchiveFormat::Gz),
        (".bz2", ArchiveFormat::Bz2),
        (".xz", ArchiveFormat::Xz),
        (".zst", ArchiveFormat::Zst),
    ];
    by_name.iter().find(|(e, _)| n.len() > e.len() && n.ends_with(e)).map(|(_, f)| *f)
}

/// The archive format from the file's leading bytes.
pub(crate) fn format_by_magic(path: &Path) -> Option<ArchiveFormat> {
    let head = fileops::read_head(path, 512).ok()?;
    if head.starts_with(b"PK\x03\x04") || head.starts_with(b"PK\x05\x06") {
        Some(ArchiveFormat::Zip)
    } else if head.starts_with(SEVENZ_MAGIC) {
        Some(ArchiveFormat::SevenZ)
    } else if head.starts_with(&[0x1f, 0x8b]) {
        Some(ArchiveFormat::Gz)
    } else if head.starts_with(b"BZh") {
        Some(ArchiveFormat::Bz2)
    } else if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
        Some(ArchiveFormat::Xz)
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        Some(ArchiveFormat::Zst)
    } else if head.len() >= 262 && &head[257..262] == b"ustar" {
        Some(ArchiveFormat::Tar)
    } else {
        None
    }
}

/// 7z signature.
pub(crate) const SEVENZ_MAGIC: &[u8] = &[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C];

pub(crate) fn bad_archive(p: &Path, detail: impl std::fmt::Display) -> Halt {
    Halt::Error(FsError::with_code(ErrorCode::BadArchive, p, format!("Unable to expand “{}”. It is in an unsupported format or is damaged ({detail}).", display_name(p))))
}

/// An encrypted entry needs a password ([`ErrorCode::PasswordRequired`]).
pub(crate) fn password_required(archive: &Path, entry: &str) -> FsError {
    let what = if entry.is_empty() { String::new() } else { format!("The item “{entry}” in ") };
    let msg = if what.is_empty() {
        format!("“{}” is protected by a password. Enter the password to open it.", display_name(archive))
    } else {
        format!("{what}“{}” is protected by a password. Enter the password to expand it.", display_name(archive))
    };
    FsError::with_code(ErrorCode::PasswordRequired, archive, msg)
}

/// The password didn't decrypt the archive ([`ErrorCode::WrongPassword`]).
pub(crate) fn wrong_password(archive: &Path) -> FsError {
    FsError::with_code(ErrorCode::WrongPassword, archive, format!("The password for “{}” is incorrect. Please try again.", display_name(archive)))
}

pub(crate) fn unsafe_entry(archive: &Path, entry: &str, why: &str) -> FsError {
    FsError::with_code(ErrorCode::UnsafeArchive, archive, format!("The item “{entry}” in “{}” was not expanded because it {why}.", display_name(archive)))
}

/// Process umask (read without changing it).
fn umask() -> u32 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix("Umask:").and_then(|v| u32::from_str_radix(v.trim(), 8).ok())))
        .unwrap_or(0o022)
}

/// A relative path inside the extraction root, normalised lexically. `None` if it is absolute
/// or climbs out of the root.
pub(crate) fn sanitize(raw: &[u8]) -> Option<PathBuf> {
    if raw.contains(&0) {
        return None;
    }
    let p = Path::new(OsStr::from_bytes(raw));
    let mut out: Vec<&OsStr> = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(n) => out.push(n),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if out.is_empty() {
        return None;
    }
    Some(out.iter().collect())
}

/// Is `raw` the archive's root folder itself (`.`, `./`, `.//`), as written by
/// `tar -C dir .`? Such entries carry no item and are skipped silently, unlike unsafe paths.
pub(crate) fn is_root_entry(raw: &[u8]) -> bool {
    !raw.is_empty() && !raw.contains(&0) && Path::new(OsStr::from_bytes(raw)).components().all(|c| matches!(c, Component::CurDir))
}

enum Step {
    Up,
    Name(OsString),
}

/// The steps of a relative link target; `None` for absolute targets.
fn steps(p: &Path) -> Option<Vec<Step>> {
    let mut v = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(n) => v.push(Step::Name(n.to_os_string())),
            Component::ParentDir => v.push(Step::Up),
            Component::CurDir => {}
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(v)
}

/// Does symlink `link_rel` (relative to `root`) resolve inside `root`? Follows existing
/// symlinks below the root step by step, so chains of links can't escape either.
pub(crate) fn link_stays_inside(root: &Path, link_rel: &Path) -> bool {
    let Ok(target) = std::fs::read_link(root.join(link_rel)) else { return false };
    let mut cur: Vec<OsString> = link_rel.parent().map(|p| p.components().map(|c| c.as_os_str().to_os_string()).collect()).unwrap_or_default();
    let Some(first) = steps(&target) else { return false };
    let mut pending: std::collections::VecDeque<Step> = first.into();
    let mut hops = 0;
    while let Some(step) = pending.pop_front() {
        match step {
            Step::Up => {
                if cur.pop().is_none() {
                    return false;
                }
            }
            Step::Name(n) => {
                let mut p = root.to_path_buf();
                p.extend(&cur);
                p.push(&n);
                match std::fs::symlink_metadata(&p) {
                    Ok(m) if m.file_type().is_symlink() => {
                        hops += 1;
                        if hops > 40 {
                            return false;
                        }
                        let Some(more) = std::fs::read_link(&p).ok().as_deref().and_then(steps) else { return false };
                        for s in more.into_iter().rev() {
                            pending.push_front(s);
                        }
                    }
                    _ => cur.push(n),
                }
            }
        }
    }
    true
}

/// Maps an entry's sanitized path to its path under the extraction root (`None`: not
/// extracted).
pub(crate) type EntryMap<'m> = &'m dyn Fn(&Path) -> Option<PathBuf>;

fn identity(p: &Path) -> Option<PathBuf> {
    Some(p.to_path_buf())
}

/// Creates entries under the extraction root.
pub(crate) struct Extractor<'a> {
    pub root: PathBuf,
    pub archive: &'a Path,
    pub umask: u32,
    /// Only some entries are extracted: entries with unsafe paths can't be among them and are
    /// passed over silently instead of being reported.
    pub partial: bool,
    /// Symlinks to create at the end: (relative path, target).
    links: Vec<(PathBuf, PathBuf)>,
    /// Folder modes/times to apply at the end (deepest first).
    dirs: Vec<(PathBuf, u32, Option<i64>)>,
}

impl Extractor<'_> {
    /// Create (or verify) all parent folders of `rel`, refusing anything that isn't a real
    /// folder created inside the root.
    pub(crate) fn parents(&self, rel: &Path) -> Result<(), FsError> {
        let mut cur = self.root.clone();
        if let Some(parent) = rel.parent() {
            for c in parent.components() {
                cur.push(c);
                match std::fs::symlink_metadata(&cur) {
                    Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
                    Ok(_) => return Err(unsafe_entry(self.archive, &rel.to_string_lossy(), "would be written through a link or file")),
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        std::fs::create_dir(&cur).map_err(|e| FsError::from_io(&e, &cur))?;
                    }
                    Err(e) => return Err(FsError::from_io(&e, &cur)),
                }
            }
        }
        Ok(())
    }

    pub(crate) fn dir(&mut self, rel: &Path, mode: Option<u32>, mtime: Option<i64>) -> Result<(), FsError> {
        self.parents(rel)?;
        let p = self.root.join(rel);
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {}
            Ok(_) => return Err(unsafe_entry(self.archive, &rel.to_string_lossy(), "conflicts with another item")),
            Err(_) => std::fs::create_dir(&p).map_err(|e| FsError::from_io(&e, &p))?,
        }
        let mode = mode.map(|m| (m & 0o777) | 0o700).unwrap_or(0o777 & !self.umask);
        self.dirs.push((rel.to_path_buf(), mode, mtime));
        Ok(())
    }

    /// Create a regular file and return it for writing.
    pub(crate) fn file(&mut self, rel: &Path) -> Result<File, FsError> {
        self.parents(rel)?;
        let p = self.root.join(rel);
        let open = || OpenOptions::new().write(true).create_new(true).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(&p);
        match open() {
            Ok(f) => Ok(f),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                // A later entry with the same name replaces an earlier regular file (as tar does).
                match std::fs::symlink_metadata(&p) {
                    Ok(m) if m.is_file() => {
                        std::fs::remove_file(&p).map_err(|e| FsError::from_io(&e, &p))?;
                        open().map_err(|e| FsError::from_io(&e, &p))
                    }
                    _ => Err(unsafe_entry(self.archive, &rel.to_string_lossy(), "conflicts with another item")),
                }
            }
            Err(e) => Err(FsError::from_io(&e, &p)),
        }
    }

    pub(crate) fn finish_file(&self, f: File, rel: &Path, mode: Option<u32>, mtime: Option<i64>) -> Result<(), FsError> {
        let p = self.root.join(rel);
        let mode = mode.map(|m| m & 0o1777).unwrap_or(0o666 & !self.umask);
        f.set_permissions(std::fs::Permissions::from_mode(mode)).map_err(|e| FsError::from_io(&e, &p))?;
        f.sync_all().map_err(|e| FsError::from_io(&e, &p))?;
        drop(f);
        if let Some(t) = mtime {
            let _ = fileops::set_mtime(&p, t);
        }
        Ok(())
    }

    fn hard_link(&mut self, rel: &Path, target_raw: &[u8], map: EntryMap<'_>) -> Result<(), FsError> {
        let name = rel.to_string_lossy().into_owned();
        let Some(target) = sanitize(target_raw) else { return Err(unsafe_entry(self.archive, &name, "links outside the archive")) };
        let Some(target) = map(&target) else { return Err(unsafe_entry(self.archive, &name, "links to an item that isn’t being expanded")) };
        let tp = self.root.join(&target);
        // The target must be a regular file already extracted, reached without symlinks.
        self.parents(&target).map_err(|_| unsafe_entry(self.archive, &name, "links outside the archive"))?;
        match std::fs::symlink_metadata(&tp) {
            Ok(m) if m.is_file() => {}
            _ => return Err(unsafe_entry(self.archive, &name, "links to an item that isn’t in the archive")),
        }
        self.parents(rel)?;
        let p = self.root.join(rel);
        std::fs::hard_link(&tp, &p).map_err(|e| FsError::from_io(&e, &p))
    }

    /// Create the deferred symlinks, then remove any that resolve outside the root.
    pub(crate) fn finish(&mut self, ctx: &mut Ctx) -> R<()> {
        let links = std::mem::take(&mut self.links);
        let mut created = Vec::new();
        for (rel, target) in links {
            let name = rel.to_string_lossy().into_owned();
            if target.is_absolute() {
                ctx.attempt(|_| -> R<()> { Err(Halt::Error(unsafe_entry(self.archive, &name, "is a link to an absolute path"))) })?;
                continue;
            }
            let r = self.parents(&rel).and_then(|_| {
                let p = self.root.join(&rel);
                std::os::unix::fs::symlink(&target, &p).map_err(|e| FsError::from_io(&e, &p))
            });
            match r {
                Ok(()) => created.push(rel),
                Err(e) => {
                    ctx.attempt(|_| -> R<()> { Err(Halt::Error(e.clone())) })?;
                }
            }
        }
        let bad: Vec<PathBuf> = created.iter().filter(|rel| !link_stays_inside(&self.root, rel)).cloned().collect();
        for rel in &bad {
            let _ = std::fs::remove_file(self.root.join(rel));
        }
        for rel in bad {
            let name = rel.to_string_lossy().into_owned();
            ctx.attempt(|_| -> R<()> { Err(Halt::Error(unsafe_entry(self.archive, &name, "is a link that points outside the archive"))) })?;
        }
        let mut dirs = std::mem::take(&mut self.dirs);
        dirs.sort_by_key(|(p, _, _)| std::cmp::Reverse(p.components().count()));
        for (rel, mode, mtime) in dirs {
            let p = self.root.join(&rel);
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(mode));
            if let Some(t) = mtime {
                let _ = fileops::set_mtime(&p, t);
            }
        }
        Ok(())
    }
}

/// Reader that reports consumed archive bytes.
struct Progressed<'a, 'b, R: Read> {
    inner: R,
    ctx: &'a std::cell::RefCell<&'b mut Ctx>,
}

impl<R: Read> Read for Progressed<'_, '_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let mut c = self.ctx.borrow_mut();
        if c.checkpoint().is_err() {
            // Not `Interrupted`: readers retry those forever.
            return Err(std::io::Error::other("cancelled"));
        }
        let n = self.inner.read(buf)?;
        c.add_bytes(n as u64);
        Ok(n)
    }
}

/// Expand `archive` into `dest_dir` (default: the archive's folder).
pub(crate) fn run_extract(ctx: &mut Ctx, archive: &Path, dest_dir: Option<&Path>, password: Option<&str>, out: &mut Out) -> R<()> {
    let dest = dest_dir.map(Path::to_path_buf).unwrap_or_else(|| archive.parent().unwrap_or(Path::new("/")).to_path_buf());
    ctx.set_phase(Phase::Preparing);
    let fmt = archive_format(archive).ok_or_else(|| bad_archive(archive, "unknown format"))?;
    let am = fileops::lstat(archive)?;
    let root = partial_name(&dest, &file_name(archive));
    std::fs::DirBuilder::new().mode(0o700).create(&root).map_err(|e| io_err(e, &dest))?;
    let mut ex = Extractor { root: root.clone(), archive, umask: umask(), partial: false, links: Vec::new(), dirs: Vec::new() };
    let r = (|| -> R<()> {
        match fmt {
            ArchiveFormat::Zip => extract_zip(ctx, &mut ex, &identity, password)?,
            ArchiveFormat::SevenZ => extract_7z(ctx, &mut ex, &identity, password)?,
            ArchiveFormat::Tar | ArchiveFormat::TarGz | ArchiveFormat::TarBz2 | ArchiveFormat::TarXz | ArchiveFormat::TarZst => {
                ctx.total_bytes = am.len();
                ctx.set_phase(Phase::Running);
                extract_tar(ctx, &mut ex, fmt, &identity)?;
            }
            ArchiveFormat::Gz | ArchiveFormat::Bz2 | ArchiveFormat::Xz | ArchiveFormat::Zst => {
                ctx.total_bytes = am.len();
                ctx.total_items = 1;
                ctx.set_phase(Phase::Running);
                extract_single(ctx, &mut ex, fmt)?;
            }
        }
        ex.finish(ctx)?;
        ctx.checkpoint()?;
        Ok(())
    })();
    if let Err(h) = r {
        if matches!(h, Halt::Cancelled) {
            ctx.set_phase(Phase::Cancelling);
        }
        let _ = remove_tree_quiet(&root);
        return Err(h);
    }
    // Finder layout: one top-level item is moved out; several stay in a folder named after
    // the archive.
    let top = match std::fs::read_dir(&root).and_then(|rd| rd.map(|e| e.map(|e| e.path())).collect::<std::io::Result<Vec<_>>>()) {
        Ok(top) => top,
        Err(e) => {
            let _ = remove_tree_quiet(&root);
            return Err(io_err(e, &root));
        }
    };
    let result = if top.len() == 1 {
        let item = &top[0];
        let is_dir = std::fs::symlink_metadata(item).map(|m| m.is_dir()).unwrap_or(false);
        let n = file_name(item);
        let mut dst = dest.join(keep_both_name(&dest, &n, is_dir));
        loop {
            match rename_noreplace(item, &dst) {
                Ok(()) => break,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => dst = dest.join(keep_both_name(&dest, &n, is_dir)),
                Err(e) => {
                    let _ = remove_tree_quiet(&root);
                    return Err(io_err(e, &dst));
                }
            }
        }
        let _ = std::fs::remove_dir(&root);
        dst
    } else {
        let stem = archive_stem(&file_name(archive));
        let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o777 & !ex.umask));
        let mut dst = dest.join(keep_both_name(&dest, &stem, true));
        loop {
            match rename_noreplace(&root, &dst) {
                Ok(()) => break,
                Err(e) if e.kind() == ErrorKind::AlreadyExists => dst = dest.join(keep_both_name(&dest, &stem, true)),
                Err(e) => {
                    let _ = remove_tree_quiet(&root);
                    return Err(io_err(e, &dst));
                }
            }
        }
        dst
    };
    fileops::sync_dir(&dest);
    out.created.push(result.clone());
    out.results.push(result);
    Ok(())
}

fn zip_secs(dt: Option<zip::DateTime>) -> Option<i64> {
    let dt = dt?;
    timefmt::from_local(timefmt::LocalTime {
        year: dt.year() as i32,
        month: dt.month() as u32,
        day: dt.day() as u32,
        hour: dt.hour() as u32,
        minute: dt.minute() as u32,
        second: dt.second() as u32,
    })
}

/// The entry name of a ZIP entry as bytes (decoded per the UTF-8 flag / CP437, else raw).
fn zip_name(raw: &[u8], decoded: Option<String>) -> Vec<u8> {
    decoded.map(String::into_bytes).unwrap_or_else(|| raw.to_vec())
}

/// Does the file end with a ZIP end-of-central-directory record? (The `zip` crate can spin on
/// some truncated files, so damaged archives are caught before it sees them.)
pub(crate) fn zip_has_end_record(path: &Path) -> std::io::Result<bool> {
    use std::io::{Seek, SeekFrom};
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    if len < 22 {
        return Ok(false);
    }
    let tail = len.min(22 + 65535);
    f.seek(SeekFrom::Start(len - tail))?;
    let mut buf = Vec::with_capacity(tail as usize);
    f.take(tail).read_to_end(&mut buf)?;
    Ok(buf.windows(4).any(|w| w == b"PK\x05\x06"))
}

pub(crate) fn extract_zip(ctx: &mut Ctx, ex: &mut Extractor<'_>, map: EntryMap<'_>, password: Option<&str>) -> R<()> {
    let archive = ex.archive;
    if !zip_has_end_record(archive).map_err(|e| io_err(e, archive))? {
        return Err(bad_archive(archive, "the end of the archive is missing"));
    }
    let f = File::open(archive).map_err(|e| io_err(e, archive))?;
    let mut za = zip::ZipArchive::new(BufReader::new(f)).map_err(|e| bad_archive(archive, e))?;
    // Which entries to extract, and the totals for progress.
    let mut chosen: Vec<(usize, PathBuf, PathBuf)> = Vec::new();
    let mut total = 0u64;
    for i in 0..za.len() {
        let Ok(e) = za.by_index_data(i) else { continue };
        let raw = e.name_raw().to_vec();
        let name = zip_name(&raw, e.name().ok().map(|n| n.into_owned()));
        if is_root_entry(&name) {
            continue;
        }
        let Some(rel) = sanitize(&name) else {
            if ex.partial {
                continue;
            }
            let shown = String::from_utf8_lossy(&raw).into_owned();
            let err = unsafe_entry(archive, &shown, "has an absolute path or a path outside the archive");
            ctx.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
            continue;
        };
        let Some(out) = map(&rel) else { continue };
        if e.encrypted() && password.is_none() {
            return Err(Halt::Error(password_required(archive, &rel.to_string_lossy())));
        }
        total += e.size();
        chosen.push((i, rel, out));
    }
    ctx.total_bytes = total;
    ctx.total_items = chosen.len() as u64;
    ctx.set_phase(Phase::Running);
    for (i, shown_rel, rel) in chosen {
        ctx.checkpoint()?;
        let encrypted = za.by_index_data(i).map(|e| e.encrypted()).unwrap_or(false);
        let opened = match (encrypted, password) {
            (true, Some(pw)) => za.by_index_decrypt(i, pw.as_bytes()),
            _ => za.by_index(i),
        };
        let mut e = match opened {
            Ok(e) => e,
            Err(zip::result::ZipError::InvalidPassword) => return Err(Halt::Error(wrong_password(archive))),
            Err(zip::result::ZipError::UnsupportedArchive(m)) if m == zip::result::ZipError::PASSWORD_REQUIRED => {
                return Err(Halt::Error(password_required(archive, &shown_rel.to_string_lossy())));
            }
            Err(er) => return Err(bad_archive(archive, er)),
        };
        // A damaged stream in an encrypted entry almost always means a wrong password
        // (ZipCrypto's check byte lets 1 in 256 wrong passwords through).
        let read_fail = |er: std::io::Error| if encrypted { Halt::Error(wrong_password(archive)) } else { bad_archive(archive, er) };
        ctx.set_current(&ex.root.join(&rel));
        let mode = e.unix_mode().map(|m| m & 0o7777);
        let mtime = zip_secs(e.last_modified());
        if e.is_dir() {
            let r = ex.dir(&rel, mode, mtime);
            if let Err(err) = r {
                ctx.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
            }
        } else if e.is_symlink() {
            let mut t = Vec::new();
            e.read_to_end(&mut t).map_err(read_fail)?;
            ex.links.push((rel, PathBuf::from(OsString::from_vec(t))));
        } else {
            let file = match ex.file(&rel) {
                Ok(f) => f,
                Err(err) => {
                    ctx.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
                    ctx.item_done();
                    continue;
                }
            };
            let mut w = BufWriter::with_capacity(1 << 20, file);
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                ctx.checkpoint()?;
                let n = match e.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(er) if er.kind() == ErrorKind::Interrupted => continue,
                    Err(er) => {
                        drop(w);
                        let _ = std::fs::remove_file(ex.root.join(&rel));
                        return Err(read_fail(er));
                    }
                };
                w.write_all(&buf[..n]).map_err(|er| io_err(er, &ex.root.join(&rel)))?;
                ctx.add_bytes(n as u64);
            }
            let file = w.into_inner().map_err(|er| io_err(er.into_error(), &ex.root.join(&rel)))?;
            ex.finish_file(file, &rel, mode.filter(|m| *m != 0).map(|m| m & !0o6000), mtime)?;
        }
        ctx.item_done();
    }
    Ok(())
}

fn tar_reader<'a, 'b: 'a>(fmt: ArchiveFormat, r: Progressed<'a, 'b, BufReader<File>>) -> R<Box<dyn Read + 'a>> {
    Ok(match fmt {
        ArchiveFormat::Tar => Box::new(r),
        ArchiveFormat::TarGz | ArchiveFormat::Gz => Box::new(flate2::read::MultiGzDecoder::new(r)),
        ArchiveFormat::TarBz2 | ArchiveFormat::Bz2 => Box::new(bzip2::read::MultiBzDecoder::new(r)),
        ArchiveFormat::TarXz | ArchiveFormat::Xz => Box::new(liblzma::read::XzDecoder::new_multi_decoder(r)),
        ArchiveFormat::TarZst | ArchiveFormat::Zst => Box::new(zstd::stream::read::Decoder::new(r).map_err(|e| Halt::Error(FsError::from_io(&e, Path::new(""))))?),
        ArchiveFormat::Zip | ArchiveFormat::SevenZ => return Err(Halt::Stopped),
    })
}

/// Map a read error inside a decoder: our cancellation marker becomes `Cancelled`.
fn read_halt(e: std::io::Error, ctx: &std::cell::RefCell<&mut Ctx>, archive: &Path) -> Halt {
    if ctx.borrow().is_cancelled() {
        Halt::Cancelled
    } else {
        bad_archive(archive, e)
    }
}

pub(crate) fn extract_tar(ctx: &mut Ctx, ex: &mut Extractor<'_>, fmt: ArchiveFormat, map: EntryMap<'_>) -> R<()> {
    let archive = ex.archive;
    let f = File::open(archive).map_err(|e| io_err(e, archive))?;
    let cell = std::cell::RefCell::new(ctx);
    let reader = tar_reader(fmt, Progressed { inner: BufReader::new(f), ctx: &cell })?;
    let mut ta = tar::Archive::new(reader);
    let entries = ta.entries().map_err(|e| read_halt(e, &cell, archive))?;
    // Errors that the user must decide about are collected and asked after releasing the
    // reader borrow (the decoder holds the context while reading).
    for ent in entries {
        let mut ent = ent.map_err(|e| read_halt(e, &cell, archive))?;
        let raw = ent.path_bytes().into_owned();
        let shown = String::from_utf8_lossy(&raw).into_owned();
        let header = ent.header();
        let et = header.entry_type();
        let mode = header.mode().ok().map(|m| m & 0o7777);
        let mtime = header.mtime().ok().map(|t| t as i64);
        let ask = |err: FsError| -> R<()> {
            let mut c = cell.borrow_mut();
            c.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
            Ok(())
        };
        if is_root_entry(&raw) {
            continue;
        }
        let Some(rel) = sanitize(&raw) else {
            if ex.partial || et.is_pax_global_extensions() || et.is_pax_local_extensions() || et.is_gnu_longname() || et.is_gnu_longlink() {
                continue;
            }
            ask(unsafe_entry(archive, &shown, "has an absolute path or a path outside the archive"))?;
            continue;
        };
        let Some(rel) = map(&rel) else { continue };
        cell.borrow_mut().set_current(&ex.root.join(&rel));
        if et.is_dir() {
            if let Err(e) = ex.dir(&rel, mode, mtime) {
                ask(e)?;
            }
        } else if et.is_symlink() {
            match ent.link_name_bytes() {
                Some(t) => ex.links.push((rel, PathBuf::from(OsString::from_vec(t.into_owned())))),
                None => ask(unsafe_entry(archive, &shown, "is a link without a target"))?,
            }
        } else if et.is_hard_link() {
            let target = ent.link_name_bytes().map(|t| t.into_owned()).unwrap_or_default();
            if let Err(e) = ex.hard_link(&rel, &target, map) {
                ask(e)?;
            }
        } else if et.is_file() || et.is_contiguous() || et.is_gnu_sparse() {
            let file = match ex.file(&rel) {
                Ok(f) => f,
                Err(e) => {
                    ask(e)?;
                    continue;
                }
            };
            let mut w = BufWriter::with_capacity(1 << 20, file);
            let copied = std::io::copy(&mut ent, &mut w);
            if let Err(e) = copied {
                let p = ex.root.join(&rel);
                drop(w);
                let _ = std::fs::remove_file(&p);
                return Err(read_halt(e, &cell, archive));
            }
            let file = w.into_inner().map_err(|e| io_err(e.into_error(), &ex.root.join(&rel)))?;
            ex.finish_file(file, &rel, mode.filter(|m| *m != 0).map(|m| m & !0o6000), mtime)?;
        }
        // Character/block devices and FIFOs are skipped, like Archive Utility.
        cell.borrow_mut().item_done();
    }
    Ok(())
}

fn extract_single(ctx: &mut Ctx, ex: &mut Extractor<'_>, fmt: ArchiveFormat) -> R<()> {
    let archive = ex.archive;
    let name = file_name(archive);
    let b = name.as_bytes();
    let stripped: Option<&[u8]> = b.iter().rposition(|&c| c == b'.').filter(|&i| i > 0).map(|i| &b[..i]);
    let out_name = match stripped {
        Some(s) if !s.is_empty() => OsString::from_vec(s.to_vec()),
        _ => {
            let mut n = name.clone();
            n.push(" (expanded)");
            n
        }
    };
    let rel = PathBuf::from(&out_name);
    let am = fileops::lstat(archive)?;
    let f = File::open(archive).map_err(|e| io_err(e, archive))?;
    let file = ex.file(&rel)?;
    let cell = std::cell::RefCell::new(ctx);
    let mut reader = tar_reader(fmt, Progressed { inner: BufReader::new(f), ctx: &cell })?;
    let mut w = BufWriter::with_capacity(1 << 20, file);
    std::io::copy(&mut reader, &mut w).map_err(|e| read_halt(e, &cell, archive))?;
    let file = w.into_inner().map_err(|e| io_err(e.into_error(), &ex.root.join(&rel)))?;
    drop(reader);
    ex.finish_file(file, &rel, Some(am.mode() & 0o666), Some(am.mtime()))?;
    cell.borrow_mut().item_done();
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// 7z

/// Unix mode stored by p7zip / 7-Zip on Unix in the high 16 bits of the attributes.
pub(crate) fn sevenz_unix_mode(e: &sevenz_rust2::ArchiveEntry) -> Option<u32> {
    (e.has_windows_attributes && e.windows_attributes & 0x8000 != 0).then_some(e.windows_attributes >> 16)
}

pub(crate) fn sevenz_is_symlink(e: &sevenz_rust2::ArchiveEntry) -> bool {
    !e.is_directory && sevenz_unix_mode(e).is_some_and(|m| m & 0o170000 == 0o120000)
}

pub(crate) fn sevenz_mtime(e: &sevenz_rust2::ArchiveEntry) -> Option<i64> {
    if !e.has_last_modified_date {
        return None;
    }
    let st: std::time::SystemTime = e.last_modified_date.into();
    Some(match st.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    })
}

/// Open a 7z archive's headers, mapping password problems to their error codes.
pub(crate) fn sevenz_open(archive: &Path, password: Option<&str>) -> Result<(sevenz_rust2::Archive, File, sevenz_rust2::Password), FsError> {
    let mut f = File::open(archive).map_err(|e| FsError::from_io(&e, archive))?;
    let pw = password.map(sevenz_rust2::Password::from).unwrap_or_else(sevenz_rust2::Password::empty);
    match sevenz_rust2::Archive::read(&mut f, &pw) {
        Ok(a) => Ok((a, f, pw)),
        Err(e) => Err(sevenz_error(e, archive, password.is_some())),
    }
}

pub(crate) fn sevenz_error(e: sevenz_rust2::Error, archive: &Path, had_password: bool) -> FsError {
    use sevenz_rust2::Error as E;
    match e {
        E::PasswordRequired => password_required(archive, ""),
        E::MaybeBadPassword(_) => wrong_password(archive),
        E::ChecksumVerificationFailed | E::NextHeaderCrcMismatch if had_password => wrong_password(archive),
        E::Io(io, _) | E::FileOpen(io, _) if io.kind() != ErrorKind::InvalidData => FsError::from_io(&io, archive),
        other => match bad_archive(archive, other) {
            Halt::Error(e) => e,
            _ => FsError::with_code(ErrorCode::BadArchive, archive, "The archive is damaged."),
        },
    }
}

pub(crate) fn extract_7z(ctx: &mut Ctx, ex: &mut Extractor<'_>, map: EntryMap<'_>, password: Option<&str>) -> R<()> {
    let archive = ex.archive;
    let (arch, f, pw) = sevenz_open(archive, password).map_err(Halt::Error)?;
    let mut total = 0u64;
    let mut selected = 0usize;
    let mut encrypted_names: std::collections::HashSet<String> = Default::default();
    for (i, e) in arch.files.iter().enumerate() {
        if e.is_anti_item {
            continue;
        }
        if is_root_entry(e.name.as_bytes()) {
            continue;
        }
        let Some(rel) = sanitize(e.name.as_bytes()) else { continue };
        if map(&rel).is_none() {
            continue;
        }
        let enc = arch.is_file_encrypted(i);
        if enc {
            if password.is_none() {
                return Err(Halt::Error(password_required(archive, &rel.to_string_lossy())));
            }
            encrypted_names.insert(e.name.clone());
        }
        total += e.size;
        selected += 1;
    }
    ctx.total_bytes = total;
    ctx.total_items = selected as u64;
    ctx.set_phase(Phase::Running);
    let mut remaining = selected;
    let mut halt: Option<Halt> = None;
    let mut reader = sevenz_rust2::ArchiveReader::from_archive(arch, f, pw);
    let r = reader.for_each_entries_with_decision(|e, rd| {
        use sevenz_rust2::EntryDecision;
        if remaining == 0 {
            return Ok(EntryDecision::Stop);
        }
        let encrypted = encrypted_names.contains(&e.name);
        let fail = |er: std::io::Error| if encrypted { Halt::Error(wrong_password(archive)) } else { bad_archive(archive, er) };
        let target = if e.is_anti_item { None } else { sanitize(e.name.as_bytes()) };
        let Some(rel) = target.as_deref().and_then(map) else {
            // Not wanted: read past it (checking for cancellation; solid blocks must be decoded).
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                if let Err(h) = ctx.checkpoint() {
                    halt = Some(h);
                    return Ok(EntryDecision::Stop);
                }
                match rd.read(&mut buf) {
                    Ok(0) => return Ok(EntryDecision::Continue),
                    Ok(_) => {}
                    Err(er) if er.kind() == ErrorKind::Interrupted => {}
                    Err(er) => {
                        halt = Some(fail(er));
                        return Ok(EntryDecision::Stop);
                    }
                }
            }
        };
        let step = (|| -> R<()> {
            ctx.checkpoint()?;
            ctx.set_current(&ex.root.join(&rel));
            let mode = sevenz_unix_mode(e).map(|m| m & 0o7777);
            let mtime = sevenz_mtime(e);
            if e.is_directory {
                if let Err(err) = ex.dir(&rel, mode, mtime) {
                    ctx.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
                }
            } else if sevenz_is_symlink(e) {
                let mut t = Vec::new();
                rd.take(64 * 1024).read_to_end(&mut t).map_err(fail)?;
                ex.links.push((rel.clone(), PathBuf::from(OsString::from_vec(t))));
            } else {
                let file = match ex.file(&rel) {
                    Ok(f) => f,
                    Err(err) => {
                        ctx.attempt(|_| -> R<()> { Err(Halt::Error(err.clone())) })?;
                        return Ok(());
                    }
                };
                let mut w = BufWriter::with_capacity(1 << 20, file);
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    ctx.checkpoint()?;
                    let n = match rd.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(er) if er.kind() == ErrorKind::Interrupted => continue,
                        Err(er) => {
                            drop(w);
                            let _ = std::fs::remove_file(ex.root.join(&rel));
                            return Err(fail(er));
                        }
                    };
                    w.write_all(&buf[..n]).map_err(|er| io_err(er, &ex.root.join(&rel)))?;
                    ctx.add_bytes(n as u64);
                }
                let file = w.into_inner().map_err(|er| io_err(er.into_error(), &ex.root.join(&rel)))?;
                ex.finish_file(file, &rel, mode.filter(|m| *m != 0).map(|m| m & !0o6000), mtime)?;
            }
            Ok(())
        })();
        ctx.item_done();
        remaining = remaining.saturating_sub(1);
        match step {
            Ok(()) => Ok(EntryDecision::Continue),
            Err(h) => {
                halt = Some(h);
                Ok(EntryDecision::Stop)
            }
        }
    });
    if let Some(h) = halt {
        return Err(h);
    }
    r.map_err(|e| Halt::Error(sevenz_error(e, archive, !encrypted_names.is_empty())))
}

// ---------------------------------------------------------------------------------------------
// Extracting chosen entries

/// The selection of inner paths, sanitized, without items inside other selected items.
pub(crate) fn normalize_selection(archive: &Path, entries: &[PathBuf]) -> Result<Vec<PathBuf>, FsError> {
    let mut sel: Vec<PathBuf> = Vec::with_capacity(entries.len());
    for e in entries {
        let s = sanitize(e.as_os_str().as_bytes())
            .ok_or_else(|| FsError::with_code(ErrorCode::NotFound, archive, format!("The item “{}” can’t be found in “{}”.", e.display(), display_name(archive))))?;
        sel.push(s);
    }
    sel.sort();
    sel.dedup();
    let all = sel.clone();
    sel.retain(|s| !all.iter().any(|o| o != s && s.starts_with(o)));
    Ok(sel)
}

/// Run the format's extractor with `map`.
fn extract_with(ctx: &mut Ctx, ex: &mut Extractor<'_>, fmt: ArchiveFormat, map: EntryMap<'_>, password: Option<&str>) -> R<()> {
    match fmt {
        ArchiveFormat::Zip => extract_zip(ctx, ex, map, password)?,
        ArchiveFormat::SevenZ => extract_7z(ctx, ex, map, password)?,
        ArchiveFormat::Tar | ArchiveFormat::TarGz | ArchiveFormat::TarBz2 | ArchiveFormat::TarXz | ArchiveFormat::TarZst => {
            ctx.total_bytes = fileops::lstat(ex.archive)?.len();
            ctx.set_phase(Phase::Running);
            extract_tar(ctx, ex, fmt, map)?;
        }
        ArchiveFormat::Gz | ArchiveFormat::Bz2 | ArchiveFormat::Xz | ArchiveFormat::Zst => {
            return Err(bad_archive(ex.archive, "a compressed file isn’t a folder"));
        }
    }
    ex.finish(ctx)
}

/// Extract the chosen entries of `archive` (each with everything inside it) into `dest_dir`,
/// like dragging them out of the archive's folder: each lands under its own name, conflicts
/// are asked (Replace / Keep Both / Merge / Skip / Stop). An empty `entries` extracts every
/// top-level item.
pub(crate) fn run_extract_entries(ctx: &mut Ctx, archive: &Path, entries: &[PathBuf], dest_dir: &Path, password: Option<&str>, out: &mut Out) -> R<()> {
    ctx.set_phase(Phase::Preparing);
    let fmt = archive_format(archive).filter(|f| f.is_multi_entry()).ok_or_else(|| bad_archive(archive, "unknown format"))?;
    let sel = normalize_selection(archive, entries)?;
    let map = |rel: &Path| -> Option<PathBuf> {
        if sel.is_empty() {
            return Some(Path::new("0").join(rel));
        }
        sel.iter().enumerate().find_map(|(i, s)| {
            let rest = rel.strip_prefix(s).ok()?;
            let mut p = PathBuf::from(i.to_string());
            p.push(s.file_name()?);
            if !rest.as_os_str().is_empty() {
                p.push(rest);
            }
            Some(p)
        })
    };
    let root = partial_name(dest_dir, &file_name(archive));
    std::fs::create_dir(&root).map_err(|e| io_err(e, dest_dir))?;
    let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
    let mut ex = Extractor { root: root.clone(), archive, umask: umask(), partial: !sel.is_empty(), links: Vec::new(), dirs: Vec::new() };
    let r = extract_with(ctx, &mut ex, fmt, &map, password).and_then(|()| {
        // The extracted items, in selection order.
        let tops: Vec<PathBuf> = if sel.is_empty() {
            let d = root.join("0");
            let mut v: Vec<PathBuf> = match std::fs::read_dir(&d) {
                Ok(rd) => rd.flatten().map(|e| e.path()).collect(),
                Err(_) => Vec::new(),
            };
            v.sort();
            v
        } else {
            let mut v = Vec::new();
            for (i, s) in sel.iter().enumerate() {
                let p = root.join(i.to_string()).join(s.file_name().unwrap_or_default());
                if fileops::exists(&p) {
                    v.push(p);
                } else {
                    let e = FsError::with_code(ErrorCode::NotFound, archive, format!("The item “{}” can’t be found in “{}”.", s.display(), display_name(archive)));
                    ctx.attempt(|_| -> R<()> { Err(Halt::Error(e.clone())) })?;
                }
            }
            v
        };
        ctx.total_items += tops.len() as u64;
        for top in tops {
            let mut scratch = Out::default();
            let name = file_name(&top);
            let placed = ctx.attempt(|ctx| super::transfer::place(ctx, super::transfer::Mode::Move, &top, dest_dir, &name, false, &mut scratch))?;
            match placed {
                Some(super::transfer::Placed::At(p)) => {
                    out.created.push(p.clone());
                    out.results.push(p);
                }
                Some(super::transfer::Placed::Merged(p)) => {
                    // Only what was moved into the existing folder is new.
                    out.created.extend(scratch.moved.into_iter().map(|(_, to)| to));
                    out.results.push(p);
                }
                _ => {}
            }
        }
        Ok(())
    });
    if matches!(r, Err(Halt::Cancelled)) {
        ctx.set_phase(Phase::Cancelling);
    }
    let _ = remove_tree_quiet(&root);
    fileops::sync_dir(dest_dir);
    r
}

/// Extract `inner` (with everything inside it) into the existing, empty folder `root`, keeping
/// its path inside the archive (`root/<inner>`). Runs on the calling thread; used by the
/// archive cache. Errors that a job would ask about stop the extraction and are returned.
pub(crate) fn extract_sync(
    archive: &Path,
    inner: &Path,
    root: &Path,
    password: Option<&str>,
    cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Result<(), FsError> {
    use std::sync::Arc;
    let fmt = archive_format(archive).filter(|f| f.is_multi_entry()).ok_or_else(|| match bad_archive(archive, "unknown format") {
        Halt::Error(e) => e,
        _ => FsError::with_code(ErrorCode::BadArchive, archive, "unknown format"),
    })?;
    let sel = normalize_selection(archive, std::slice::from_ref(&inner.to_path_buf()))?;
    let map = |rel: &Path| -> Option<PathBuf> { sel.iter().any(|s| rel.starts_with(s)).then(|| rel.to_path_buf()) };
    let first_error: Arc<parking_lot::Mutex<Option<FsError>>> = Default::default();
    let ctl = Arc::new(super::control::JobControl::default());
    let fe = first_error.clone();
    let ctl2 = ctl.clone();
    let mut cbs = super::Callbacks::new().on_error(move |req| {
        fe.lock().get_or_insert_with(|| req.error.clone());
        req.reply(super::ErrorChoice::Stop, false);
    });
    if let Some(flag) = cancel.clone() {
        cbs = cbs.on_progress(move |_| {
            if flag.load(std::sync::atomic::Ordering::Relaxed) {
                ctl2.cancel();
            }
        });
    }
    if cancel.as_ref().is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed)) {
        return Err(FsError::cancelled(archive));
    }
    let shared = Arc::new(super::control::Shared { cbs: parking_lot::Mutex::new(cbs) });
    let trash = Arc::new(crate::trash::Trash::new(PathBuf::new(), crate::trash::Volumes::Only(vec![])));
    let mut ctx = Ctx::new(0, super::JobKind::Extract, ctl, shared, trash);
    let mut ex = Extractor { root: root.to_path_buf(), archive, umask: umask(), partial: true, links: Vec::new(), dirs: Vec::new() };
    let r = extract_with(&mut ctx, &mut ex, fmt, &map, password);
    match r {
        Ok(()) if fileops::exists(&root.join(&sel[0])) => Ok(()),
        Ok(()) => Err(FsError::with_code(ErrorCode::NotFound, archive, format!("The item “{}” can’t be found in “{}”.", inner.display(), display_name(archive)))),
        Err(Halt::Error(e)) => Err(e),
        Err(Halt::Cancelled) => Err(FsError::cancelled(archive)),
        Err(Halt::Stopped) => Err(first_error.lock().take().unwrap_or_else(|| FsError::cancelled(archive))),
    }
}
