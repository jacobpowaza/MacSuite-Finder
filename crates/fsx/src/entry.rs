//! File entries and metadata.

use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::mime::{self, MimeDb};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileKind {
    Dir,
    File,
    /// Socket, FIFO, device...
    Special,
}

/// One item in a directory listing.
#[derive(Clone, Debug)]
pub struct Entry {
    pub name: Arc<str>,
    pub path: Arc<Path>,
    /// Kind of the item (for symlinks: of the target, `File` if broken).
    pub kind: FileKind,
    pub is_symlink: bool,
    pub broken_link: bool,
    pub size: u64,
    /// Nanoseconds since the Unix epoch.
    pub modified: i64,
    pub created: Option<i64>,
    pub accessed: i64,
    pub changed: i64,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub dev: u64,
    pub ino: u64,
    pub nlink: u64,
    pub hidden: bool,
    /// MIME type. Detected from the name during listing; `mime_certain` is false when the name
    /// gave no answer and the content still has to be sniffed (done lazily).
    pub mime: Arc<str>,
    pub mime_certain: bool,
    /// Color tags (bit `i` = `TagColor::ALL[i]`), read with the listing for the tag dots.
    pub tag_colors: u8,
}

fn nanos(t: std::io::Result<SystemTime>) -> Option<i64> {
    let t = t.ok()?;
    Some(match t.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_nanos() as i64,
        Err(e) => -(e.duration().as_nanos() as i64),
    })
}

/// Interned MIME strings so 100k entries share a handful of allocations.
fn intern(m: &str) -> Arc<str> {
    use parking_lot::Mutex;
    use std::sync::OnceLock;
    static POOL: OnceLock<Mutex<ahash::AHashMap<String, Arc<str>>>> = OnceLock::new();
    let pool = POOL.get_or_init(Default::default);
    let mut p = pool.lock();
    if let Some(a) = p.get(m) {
        return a.clone();
    }
    let a: Arc<str> = Arc::from(m);
    p.insert(m.to_string(), a.clone());
    a
}

impl Entry {
    /// Build an entry from a path (stat + lstat). `name` defaults to the last path component.
    pub fn from_path(path: &Path) -> std::io::Result<Entry> {
        let lmeta = std::fs::symlink_metadata(path)?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string_lossy().into_owned());
        Ok(Entry::from_meta(path.to_path_buf(), name, &lmeta))
    }

    pub fn from_meta(path: PathBuf, name: String, lmeta: &Metadata) -> Entry {
        let is_symlink = lmeta.file_type().is_symlink();
        let (meta, broken) = if is_symlink {
            match std::fs::metadata(&path) {
                Ok(m) => (Some(m), false),
                Err(_) => (None, true),
            }
        } else {
            (None, false)
        };
        let m = meta.as_ref().unwrap_or(lmeta);
        let ft = m.file_type();
        let kind = if ft.is_dir() {
            FileKind::Dir
        } else if ft.is_file() || broken || ft.is_symlink() {
            FileKind::File
        } else {
            FileKind::Special
        };
        let hidden = name.starts_with('.');
        let (mime, certain) = if kind == FileKind::Dir {
            (intern(mime::DIRECTORY), true)
        } else if kind == FileKind::Special {
            let s = if ft_is(&ft, Special::Fifo) {
                "inode/fifo"
            } else if ft_is(&ft, Special::Socket) {
                "inode/socket"
            } else if ft_is(&ft, Special::Block) {
                "inode/blockdevice"
            } else {
                "inode/chardevice"
            };
            (intern(s), true)
        } else if broken {
            (intern(mime::SYMLINK), true)
        } else {
            let db = MimeDb::get();
            match db.from_name(&name) {
                Some(mt) => (intern(db.unalias(mt)), true),
                None if m.len() == 0 => (intern(mime::TEXT), true),
                None => (intern(mime::OCTET), false),
            }
        };
        Entry {
            name: Arc::from(name.as_str()),
            path: Arc::from(path.as_path()),
            kind,
            is_symlink,
            broken_link: broken,
            size: if kind == FileKind::Dir { 0 } else { m.len() },
            modified: nanos(m.modified()).unwrap_or(0),
            created: nanos(m.created()),
            accessed: nanos(m.accessed()).unwrap_or(0),
            changed: m.ctime() * 1_000_000_000 + m.ctime_nsec(),
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            dev: m.dev(),
            ino: m.ino(),
            nlink: m.nlink(),
            hidden,
            mime,
            mime_certain: certain,
            tag_colors: if broken || kind == FileKind::Special { 0 } else { crate::tags::color_mask(&path) },
        }
    }

    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Dir
    }

    /// Resolve an uncertain MIME type by sniffing the content (blocking; call off the UI thread).
    pub fn sniff_mime(&mut self) {
        if self.mime_certain {
            return;
        }
        let m = MimeDb::get().detect(&self.path, &self.name, self.size);
        self.mime = intern(&m);
        self.mime_certain = true;
    }

    pub fn kind_name(&self) -> String {
        if self.is_symlink && !self.broken_link {
            return "Alias".to_string();
        }
        mime::kind_name(&self.mime, &self.name)
    }

    pub fn category(&self) -> mime::Category {
        mime::category(&self.mime)
    }

    /// File extension (lowercase, without dot) if the name has one and isn't a dotfile.
    pub fn extension(&self) -> Option<String> {
        let n = &*self.name;
        let i = n.rfind('.')?;
        if i == 0 || i + 1 == n.len() {
            return None;
        }
        Some(n[i + 1..].to_lowercase())
    }

    pub fn is_executable(&self) -> bool {
        self.kind == FileKind::File && self.mode & 0o111 != 0
    }

    pub fn is_desktop_file(&self) -> bool {
        &*self.mime == "application/x-desktop"
    }
}

enum Special {
    Fifo,
    Socket,
    Block,
}

fn ft_is(ft: &std::fs::FileType, s: Special) -> bool {
    use std::os::unix::fs::FileTypeExt;
    match s {
        Special::Fifo => ft.is_fifo(),
        Special::Socket => ft.is_socket(),
        Special::Block => ft.is_block_device(),
    }
}

/// Names listed in a directory's `.hidden` file (GNOME/KDE convention).
pub fn dot_hidden(dir: &Path) -> ahash::AHashSet<String> {
    std::fs::read_to_string(dir.join(".hidden")).map(|s| s.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()).unwrap_or_default()
}
