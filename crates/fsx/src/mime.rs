//! MIME type detection from the freedesktop shared-mime-info database (globs2, aliases,
//! subclasses, comments) with content sniffing for common formats, and macOS-style "Kind"
//! descriptions.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use parking_lot::Mutex;

pub const DIRECTORY: &str = "inode/directory";
pub const SYMLINK: &str = "inode/symlink";
pub const OCTET: &str = "application/octet-stream";
pub const TEXT: &str = "text/plain";
pub const EMPTY: &str = "application/x-zerosize";

#[derive(Debug)]
struct Glob {
    weight: u32,
    mime: String,
    pattern: String,
    case_sensitive: bool,
}

#[derive(Default, Debug)]
pub struct MimeDb {
    /// Lowercased extension (without dot) -> (weight, mime). Covers `*.ext` globs.
    ext: HashMap<String, (u32, String)>,
    ext_cs: HashMap<String, (u32, String)>,
    /// Literal file names.
    literal: HashMap<String, (u32, String)>,
    /// Remaining glob patterns.
    other: Vec<Glob>,
    aliases: HashMap<String, String>,
    parents: HashMap<String, Vec<String>>,
    generic_icons: HashMap<String, String>,
    dirs: Vec<PathBuf>,
    comments: Mutex<HashMap<String, Option<String>>>,
}

fn data_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(h) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share"))) {
        v.push(h);
    }
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    for d in sys.split(':').filter(|s| !s.is_empty()) {
        v.push(PathBuf::from(d));
    }
    v
}

impl MimeDb {
    /// The process-wide database, loaded on first use.
    pub fn get() -> &'static MimeDb {
        static DB: OnceLock<MimeDb> = OnceLock::new();
        DB.get_or_init(MimeDb::load)
    }

    pub fn load() -> MimeDb {
        let mut db = MimeDb::default();
        // Lower priority directories first so user overrides win.
        let mut dirs: Vec<PathBuf> = data_dirs().into_iter().map(|d| d.join("mime")).filter(|d| d.join("globs2").exists() || d.join("aliases").exists()).collect();
        dirs.reverse();
        for d in &dirs {
            db.load_globs2(&d.join("globs2"));
            for line in read_lines(&d.join("aliases")) {
                if let Some((a, m)) = line.split_once(' ') {
                    db.aliases.insert(a.to_string(), m.to_string());
                }
            }
            for line in read_lines(&d.join("subclasses")) {
                if let Some((c, p)) = line.split_once(' ') {
                    db.parents.entry(c.to_string()).or_default().push(p.to_string());
                }
            }
            for line in read_lines(&d.join("generic-icons")) {
                if let Some((m, i)) = line.split_once(':') {
                    db.generic_icons.insert(m.to_string(), i.to_string());
                }
            }
        }
        dirs.reverse();
        db.dirs = dirs;
        db
    }

    fn load_globs2(&mut self, p: &Path) {
        for line in read_lines(p) {
            let mut it = line.splitn(4, ':');
            let (Some(w), Some(mime), Some(pat)) = (it.next(), it.next(), it.next()) else { continue };
            let flags = it.next().unwrap_or("");
            let weight: u32 = w.parse().unwrap_or(50);
            let cs = flags.split(',').any(|f| f == "cs");
            if pat.starts_with("__NOGLOBS__") {
                continue;
            }
            if let Some(ext) = pat.strip_prefix("*.")
                && !ext.contains(['*', '?', '['])
            {
                let (map, key) = if cs { (&mut self.ext_cs, ext.to_string()) } else { (&mut self.ext, ext.to_lowercase()) };
                let e = map.entry(key).or_insert((0, String::new()));
                if weight >= e.0 && e.1.is_empty() || weight > e.0 {
                    *e = (weight, mime.to_string());
                }
                continue;
            }
            if !pat.contains(['*', '?', '[']) {
                let key = if cs { pat.to_string() } else { pat.to_lowercase() };
                self.literal.entry(key).or_insert((weight, mime.to_string()));
                continue;
            }
            self.other.push(Glob { weight, mime: mime.to_string(), pattern: pat.to_string(), case_sensitive: cs });
        }
    }

    pub fn unalias<'a>(&'a self, m: &'a str) -> &'a str {
        self.aliases.get(m).map(|s| s.as_str()).unwrap_or(m)
    }

    /// MIME type from the file name alone.
    pub fn from_name(&self, name: &str) -> Option<&str> {
        let lower = name.to_lowercase();
        if let Some((_, m)) = self.literal.get(name).or_else(|| self.literal.get(&lower)) {
            return Some(m);
        }
        // Longest extension first: "archive.tar.gz" matches "tar.gz" before "gz".
        let mut idx = 0;
        while let Some(pos) = name[idx..].find('.') {
            let start = idx + pos + 1;
            if start > 1 || idx > 0 {
                let ext = &name[start..];
                if let Some((_, m)) = self.ext_cs.get(ext) {
                    return Some(m);
                }
                if let Some((_, m)) = self.ext.get(&ext.to_lowercase()) {
                    return Some(m);
                }
            }
            idx = start;
        }
        let mut best: Option<&Glob> = None;
        for g in &self.other {
            let ok = if g.case_sensitive { glob_match(&g.pattern, name) } else { glob_match(&g.pattern.to_lowercase(), &lower) };
            if ok && best.map(|b| g.weight > b.weight).unwrap_or(true) {
                best = Some(g);
            }
        }
        best.map(|g| g.mime.as_str())
    }

    /// Detect from name, falling back to sniffing the first bytes of the file.
    pub fn detect(&self, path: &Path, name: &str, size: u64) -> String {
        if let Some(m) = self.from_name(name) {
            return self.unalias(m).to_string();
        }
        if size == 0 {
            return TEXT.to_string();
        }
        sniff_path(path).unwrap_or(OCTET).to_string()
    }

    pub fn is_subclass(&self, mime: &str, parent: &str) -> bool {
        let mime = self.unalias(mime);
        if mime == parent {
            return true;
        }
        if parent == TEXT && mime.starts_with("text/") {
            return true;
        }
        if parent == OCTET && !mime.starts_with("inode/") {
            return true;
        }
        let mut stack = vec![mime.to_string()];
        let mut seen = 0;
        while let Some(m) = stack.pop() {
            seen += 1;
            if seen > 64 {
                break;
            }
            if let Some(ps) = self.parents.get(&m) {
                for p in ps {
                    if p == parent {
                        return true;
                    }
                    stack.push(p.clone());
                }
            }
        }
        false
    }

    /// All ancestors of a type (for "Open With" lookup).
    pub fn ancestors(&self, mime: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![self.unalias(mime).to_string()];
        while let Some(m) = stack.pop() {
            if out.contains(&m) || out.len() > 32 {
                continue;
            }
            if let Some(ps) = self.parents.get(&m) {
                stack.extend(ps.iter().cloned());
            }
            out.push(m);
        }
        if out.iter().any(|m| m.starts_with("text/")) && !out.iter().any(|m| m == TEXT) {
            out.push(TEXT.into());
        }
        if !out.iter().any(|m| m == OCTET) && !mime.starts_with("inode/") {
            out.push(OCTET.into());
        }
        out
    }

    /// English description from the shared-mime-info XML (e.g. "PDF document").
    pub fn comment(&self, mime: &str) -> Option<String> {
        let mime = self.unalias(mime).to_string();
        if let Some(c) = self.comments.lock().get(&mime) {
            return c.clone();
        }
        let mut found = None;
        for d in &self.dirs {
            let p = d.join(format!("{mime}.xml"));
            if let Ok(s) = std::fs::read_to_string(&p) {
                // The untranslated <comment> has no xml:lang attribute.
                let mut rest = s.as_str();
                while let Some(i) = rest.find("<comment") {
                    rest = &rest[i + 8..];
                    let Some(close) = rest.find('>') else { break };
                    let attrs = &rest[..close];
                    let body_start = close + 1;
                    let Some(end) = rest[body_start..].find("</comment>") else { break };
                    if !attrs.contains("xml:lang") {
                        found = Some(xml_unescape(&rest[body_start..body_start + end]));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
        }
        self.comments.lock().insert(mime, found.clone());
        found
    }

    pub fn generic_icon(&self, mime: &str) -> Option<&str> {
        self.generic_icons.get(self.unalias(mime)).map(|s| s.as_str())
    }
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

fn read_lines(p: &Path) -> Vec<String> {
    std::fs::read_to_string(p).map(|s| s.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).map(String::from).collect()).unwrap_or_default()
}

/// Minimal fnmatch: `*`, `?` and `[...]` classes.
pub fn glob_match(pat: &str, s: &str) -> bool {
    let p: Vec<char> = pat.chars().collect();
    let t: Vec<char> = s.chars().collect();
    fn rec(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') => (0..=t.len()).any(|i| rec(&p[1..], &t[i..])),
            Some('?') => !t.is_empty() && rec(&p[1..], &t[1..]),
            Some('[') => {
                let Some(end) = p.iter().position(|&c| c == ']') else { return !t.is_empty() && t[0] == '[' && rec(&p[1..], &t[1..]) };
                if t.is_empty() {
                    return false;
                }
                let class = &p[1..end];
                let (neg, class) = if class.first() == Some(&'!') { (true, &class[1..]) } else { (false, class) };
                let mut ok = false;
                let mut i = 0;
                while i < class.len() {
                    if i + 2 < class.len() && class[i + 1] == '-' {
                        if class[i] <= t[0] && t[0] <= class[i + 2] {
                            ok = true;
                        }
                        i += 3;
                    } else {
                        if class[i] == t[0] {
                            ok = true;
                        }
                        i += 1;
                    }
                }
                ok != neg && rec(&p[end + 1..], &t[1..])
            }
            Some(&c) => !t.is_empty() && t[0] == c && rec(&p[1..], &t[1..]),
        }
    }
    rec(&p, &t)
}

fn sniff_path(path: &Path) -> Option<&'static str> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut buf = [0u8; 512];
    let n = f.read(&mut buf).ok()?;
    Some(sniff(&buf[..n]))
}

/// Recognise common formats from their first bytes.
pub fn sniff(b: &[u8]) -> &'static str {
    let starts = |s: &[u8]| b.starts_with(s);
    if starts(b"\x7fELF") {
        // e_type at offset 16: 2 = executable, 3 = shared object (PIE executables too).
        return match b.get(16) {
            Some(1) => "application/x-object",
            Some(3) => "application/x-sharedlib",
            _ => "application/x-executable",
        };
    }
    if starts(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if starts(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return "image/gif";
    }
    if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return "image/webp";
    }
    if starts(b"%PDF-") {
        return "application/pdf";
    }
    if starts(b"PK\x03\x04") {
        return "application/zip";
    }
    if starts(b"\x1f\x8b") {
        return "application/gzip";
    }
    if starts(b"\xfd7zXZ\x00") {
        return "application/x-xz";
    }
    if starts(b"(\xb5/\xfd") {
        return "application/zstd";
    }
    if starts(b"BZh") {
        return "application/x-bzip2";
    }
    if starts(b"7z\xbc\xaf\x27\x1c") {
        return "application/x-7z-compressed";
    }
    if starts(b"Rar!\x1a\x07") {
        return "application/vnd.rar";
    }
    if starts(b"#!") {
        let line = b.split(|&c| c == b'\n').next().unwrap_or(b);
        let l = String::from_utf8_lossy(line);
        if l.contains("python") {
            return "text/x-python3";
        }
        if l.contains("sh") {
            return "application/x-shellscript";
        }
        return "text/plain";
    }
    if b.len() > 262 && &b[257..262] == b"ustar" {
        return "application/x-tar";
    }
    if starts(b"OggS") {
        return "audio/ogg";
    }
    if starts(b"fLaC") {
        return "audio/flac";
    }
    if starts(b"ID3") {
        return "audio/mpeg";
    }
    if b.len() > 12 && &b[4..8] == b"ftyp" {
        return match &b[8..12] {
            b"heic" | b"heix" | b"mif1" => "image/heif",
            b"avif" => "image/avif",
            b"M4A " => "audio/mp4",
            b"qt  " => "video/quicktime",
            _ => "video/mp4",
        };
    }
    if starts(b"\x1aE\xdf\xa3") {
        return "video/x-matroska";
    }
    if starts(b"SQLite format 3\x00") {
        return "application/vnd.sqlite3";
    }
    if starts(b"<?xml") || starts(b"<svg") {
        let s = String::from_utf8_lossy(b);
        if s.contains("<svg") {
            return "image/svg+xml";
        }
        return "application/xml";
    }
    let s = std::str::from_utf8(b);
    let textual = match s {
        Ok(_) => !b.contains(&0),
        // A multi-byte sequence cut at the buffer end is still text.
        Err(e) => e.error_len().is_none() && !b.contains(&0),
    };
    if textual { TEXT } else { OCTET }
}

/// macOS-style Kind string for a MIME type ("Folder", "PDF Document", "PNG image"...).
pub fn kind_name(mime: &str, name: &str) -> String {
    let db = MimeDb::get();
    let mime = db.unalias(mime);
    let known = match mime {
        DIRECTORY => "Folder",
        SYMLINK => "Alias",
        "application/x-desktop" => "Application",
        "application/x-executable" | "application/x-pie-executable" | "application/x-sharedlib" if !name.contains(".so") => "Unix Executable File",
        "application/x-sharedlib" => "Dynamic Library",
        "application/x-shellscript" => "Shell Script",
        "application/pdf" => "PDF Document",
        "text/plain" => "Plain Text Document",
        "text/markdown" => "Markdown Document",
        "text/html" => "HTML text",
        "text/css" => "CSS style sheet",
        "text/csv" => "CSV Document",
        "application/json" => "JSON",
        "application/xml" | "text/xml" => "XML Document",
        "application/x-yaml" | "application/yaml" => "YAML",
        "application/toml" => "TOML Document",
        "text/rust" | "text/x-rust" => "Rust Source",
        "text/x-python" | "text/x-python3" => "Python Script",
        "text/x-csrc" => "C Source",
        "text/x-chdr" => "C Header Source",
        "text/x-c++src" => "C++ Source",
        "application/javascript" | "text/javascript" => "JavaScript script",
        "application/x-typescript" | "text/x-typescript" => "TypeScript",
        "image/png" => "PNG image",
        "image/jpeg" => "JPEG image",
        "image/gif" => "GIF image",
        "image/webp" => "WebP image",
        "image/heif" | "image/heic" => "HEIF image",
        "image/avif" => "AVIF image",
        "image/svg+xml" => "SVG document",
        "image/tiff" => "TIFF image",
        "image/bmp" => "BMP image",
        "image/x-icon" | "image/vnd.microsoft.icon" => "Windows icon image",
        "audio/mpeg" => "MP3 audio",
        "audio/flac" => "FLAC audio",
        "audio/x-wav" | "audio/wav" => "Waveform audio",
        "audio/ogg" | "audio/x-vorbis+ogg" => "Ogg Vorbis audio",
        "audio/mp4" => "Apple MPEG-4 audio",
        "video/mp4" => "MPEG-4 movie",
        "video/quicktime" => "QuickTime movie",
        "video/x-matroska" => "Matroska video",
        "video/webm" => "WebM video",
        "application/zip" => "ZIP archive",
        "application/x-tar" => "tar archive",
        "application/x-compressed-tar" => "gzip compressed tar archive",
        "application/gzip" => "gzip compressed archive",
        "application/x-xz" | "application/x-xz-compressed-tar" => "XZ compressed archive",
        "application/zstd" | "application/x-zstd-compressed-tar" => "Zstandard compressed archive",
        "application/x-7z-compressed" => "7-Zip archive",
        "application/vnd.rar" | "application/x-rar" => "RAR archive",
        "application/x-iso9660-image" | "application/vnd.efi.iso" => "ISO disk image",
        "application/x-raw-disk-image" => "Disk Image",
        "application/vnd.oasis.opendocument.text" => "OpenDocument text",
        "application/vnd.oasis.opendocument.spreadsheet" => "OpenDocument spreadsheet",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "Microsoft Word document (.docx)",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "Microsoft Excel workbook (.xlsx)",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "PowerPoint presentation (.pptx)",
        "font/ttf" | "font/otf" | "font/sfnt" | "application/x-font-ttf" => "Font",
        "application/x-sqlite3" | "application/vnd.sqlite3" => "SQLite database",
        "application/octet-stream" => "Document",
        "application/x-zerosize" => "Plain Text Document",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    match db.comment(mime) {
        Some(c) => {
            let mut ch = c.chars();
            match ch.next() {
                Some(f) => f.to_uppercase().collect::<String>() + ch.as_str(),
                None => c,
            }
        }
        None => "Document".to_string(),
    }
}

/// Broad category used for icons and Quick Look.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Category {
    Folder,
    Text,
    Code,
    Image,
    Audio,
    Video,
    Pdf,
    Archive,
    DiskImage,
    Spreadsheet,
    Presentation,
    WordProcessing,
    Font,
    Html,
    Markdown,
    Executable,
    Application,
    Generic,
}

pub fn category(mime: &str) -> Category {
    let db = MimeDb::get();
    let mime = db.unalias(mime);
    if mime == DIRECTORY {
        return Category::Folder;
    }
    if mime == "application/x-desktop" {
        return Category::Application;
    }
    if mime == "application/pdf" {
        return Category::Pdf;
    }
    if mime == "text/markdown" {
        return Category::Markdown;
    }
    if mime == "text/html" || mime == "application/xhtml+xml" {
        return Category::Html;
    }
    if mime.starts_with("image/") {
        return Category::Image;
    }
    if mime.starts_with("audio/") {
        return Category::Audio;
    }
    if mime.starts_with("video/") {
        return Category::Video;
    }
    if mime.starts_with("font/") || mime.contains("font") {
        return Category::Font;
    }
    if mime.contains("spreadsheet") || mime.contains("excel") || mime == "text/csv" {
        return Category::Spreadsheet;
    }
    if mime.contains("presentation") || mime.contains("powerpoint") {
        return Category::Presentation;
    }
    if mime.contains("wordprocessing") || mime.contains("msword") || mime.contains("opendocument.text") || mime == "application/rtf" {
        return Category::WordProcessing;
    }
    if mime.contains("iso9660") || mime.contains("disk-image") || mime.contains("efi.iso") || mime.ends_with("apple-diskimage") {
        return Category::DiskImage;
    }
    if matches!(mime, "application/x-executable" | "application/x-pie-executable" | "application/x-sharedlib" | "application/x-shellscript" | "application/vnd.appimage") {
        return Category::Executable;
    }
    let archive = ["zip", "tar", "gzip", "x-xz", "zstd", "bzip", "7z", "rar", "lzma", "lz4", "compress", "cpio", "archive", "x-ar", "java-archive"];
    if archive.iter().any(|a| mime.contains(a)) {
        return Category::Archive;
    }
    if mime.starts_with("text/x-") || mime.starts_with("application/x-") && db.is_subclass(mime, TEXT) || mime == "application/json" || mime == "application/javascript" || mime == "text/rust" || mime == "application/toml" || mime.contains("yaml") {
        return Category::Code;
    }
    if mime.starts_with("text/") || db.is_subclass(mime, TEXT) {
        return Category::Text;
    }
    Category::Generic
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(glob_match("*.txt", "a.txt"));
        assert!(!glob_match("*.txt", "a.txc"));
        assert!(glob_match("Makefile*", "Makefile.am"));
        assert!(glob_match("[Rr]eadme", "readme"));
        assert!(glob_match("*.[ch]", "x.h"));
        assert!(!glob_match("*.[!ch]", "x.h"));
    }

    #[test]
    fn sniffing() {
        assert_eq!(sniff(b"%PDF-1.7\n"), "application/pdf");
        assert_eq!(sniff(b"hello world\n"), TEXT);
        assert_eq!(sniff(&[0u8, 1, 2, 3]), OCTET);
        assert_eq!(sniff(b"#!/bin/sh\necho"), "application/x-shellscript");
    }

    #[test]
    fn names_with_system_db() {
        let db = MimeDb::get();
        if db.dirs.is_empty() {
            return; // no shared-mime-info on this system
        }
        assert_eq!(db.from_name("report.pdf"), Some("application/pdf"));
        assert_eq!(db.from_name("REPORT.PDF"), Some("application/pdf"));
        assert_eq!(db.from_name("x.tar.gz"), Some("application/x-compressed-tar"));
        assert_eq!(kind_name("application/pdf", "a.pdf"), "PDF Document");
        assert_eq!(category("image/png"), Category::Image);
        assert!(db.comment("application/pdf").is_some());
    }
}
