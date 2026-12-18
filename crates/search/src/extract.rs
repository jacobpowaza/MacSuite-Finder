//! Text extraction from documents, with a content cache keyed by (path, mtime, size).
//!
//! * Plain text and code: read directly; UTF-8 and UTF-16 (BOM) are decoded, binary files
//!   (NUL bytes in the first 8 KiB) are rejected.
//! * PDF: `pdftotext` (poppler) when it is on `$PATH`, with a timeout.
//! * Office Open XML (`.docx`, `.pptx`, `.xlsx`), OpenDocument (`.odt`, `.ods`, `.odp`, `.odg`) and
//!   EPUB: the relevant XML parts are read from the zip container and stripped of markup.

use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;

/// Largest uncompressed XML part read from a container.
const MAX_PART: u64 = 64 << 20;
/// Largest extracted text kept.
const MAX_TEXT: usize = 32 << 20;
const PDF_TIMEOUT: Duration = Duration::from_secs(20);

/// Document formats with extractable text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DocFormat {
    Pdf,
    Docx,
    Pptx,
    Xlsx,
    /// Any OpenDocument file (`content.xml`).
    OpenDocument,
    Epub,
}

/// Format of a file name by extension.
pub fn doc_format(name: &[u8]) -> Option<DocFormat> {
    let dot = memchr::memrchr(b'.', name)?;
    let ext = name[dot + 1..].to_ascii_lowercase();
    Some(match ext.as_slice() {
        b"pdf" => DocFormat::Pdf,
        b"docx" | b"docm" | b"dotx" => DocFormat::Docx,
        b"pptx" | b"pptm" | b"potx" => DocFormat::Pptx,
        b"xlsx" | b"xlsm" | b"xltx" => DocFormat::Xlsx,
        b"odt" | b"ott" | b"ods" | b"ots" | b"odp" | b"otp" | b"odg" => DocFormat::OpenDocument,
        b"epub" => DocFormat::Epub,
        _ => return None,
    })
}

/// Whether `pdftotext` is available.
pub fn has_pdftotext() -> bool {
    static HAS: OnceLock<bool> = OnceLock::new();
    *HAS.get_or_init(|| {
        std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).any(|d| d.join("pdftotext").is_file()))
            .unwrap_or(false)
    })
}

/// Decodes text file contents: strips a UTF-8 BOM, decodes UTF-16 with BOM, rejects binary data.
pub fn decode_text(bytes: &[u8]) -> Option<Cow<'_, str>> {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return Some(String::from_utf8_lossy(rest));
    }
    let utf16 = |b: &[u8], le: bool| -> String {
        let units: Vec<u16> = b
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                if le {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16_lossy(&units)
    };
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return Some(Cow::Owned(utf16(rest, true)));
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return Some(Cow::Owned(utf16(rest, false)));
    }
    if memchr::memchr(0, &bytes[..bytes.len().min(8192)]).is_some() {
        return None;
    }
    Some(String::from_utf8_lossy(bytes))
}

/// Extracts the text of a document.
pub fn extract(path: &Path, fmt: DocFormat) -> io::Result<String> {
    let mut s = match fmt {
        DocFormat::Pdf => pdf(path)?,
        DocFormat::Docx => {
            let mut z = open_zip(path)?;
            let mut out = String::new();
            for part in [
                "word/document.xml",
                "word/footnotes.xml",
                "word/endnotes.xml",
            ] {
                if let Some(x) = read_part(&mut z, part)? {
                    out.push_str(&strip_xml(&x));
                }
            }
            out
        }
        DocFormat::Pptx => {
            let mut z = open_zip(path)?;
            let mut slides: Vec<(u32, String)> = z
                .file_names()
                .filter_map(|n| n.ok().map(|n| n.into_owned()))
                .filter_map(|n| {
                    let num = n
                        .strip_prefix("ppt/slides/slide")?
                        .strip_suffix(".xml")?
                        .parse()
                        .ok()?;
                    Some((num, n.to_string()))
                })
                .collect();
            slides.sort();
            let mut out = String::new();
            for (_, name) in slides {
                if let Some(x) = read_part(&mut z, &name)? {
                    out.push_str(&strip_xml(&x));
                    out.push('\n');
                }
            }
            out
        }
        DocFormat::Xlsx => {
            let mut z = open_zip(path)?;
            let mut out = String::new();
            if let Some(x) = read_part(&mut z, "xl/sharedStrings.xml")? {
                out.push_str(&strip_xml(&x));
            }
            out
        }
        DocFormat::OpenDocument => {
            let mut z = open_zip(path)?;
            match read_part(&mut z, "content.xml")? {
                Some(x) => strip_xml(&x),
                None => String::new(),
            }
        }
        DocFormat::Epub => {
            let mut z = open_zip(path)?;
            let mut names: Vec<String> = z
                .file_names()
                .filter_map(|n| n.ok().map(|n| n.into_owned()))
                .filter(|n| {
                    let l = n.to_ascii_lowercase();
                    l.ends_with(".xhtml") || l.ends_with(".html") || l.ends_with(".htm")
                })
                .collect();
            names.sort();
            let mut out = String::new();
            for n in names {
                if let Some(x) = read_part(&mut z, &n)? {
                    out.push_str(&strip_xml(&x));
                    out.push('\n');
                }
                if out.len() > MAX_TEXT {
                    break;
                }
            }
            out
        }
    };
    if s.len() > MAX_TEXT {
        let mut cut = MAX_TEXT;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    Ok(s)
}

fn open_zip(path: &Path) -> io::Result<zip::ZipArchive<std::fs::File>> {
    let f = std::fs::File::open(path)?;
    zip::ZipArchive::new(f).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))
}

fn read_part(z: &mut zip::ZipArchive<std::fs::File>, name: &str) -> io::Result<Option<String>> {
    let f = match z.by_name(name) {
        Ok(f) => f,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(e) => return Err(io::Error::new(io::ErrorKind::InvalidData, e.to_string())),
    };
    let mut buf = Vec::new();
    f.take(MAX_PART).read_to_end(&mut buf)?;
    Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
}

fn pdf(path: &Path) -> io::Result<String> {
    if !has_pdftotext() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "pdftotext is not installed",
        ));
    }
    let mut child = Command::new("pdftotext")
        .args(["-q", "-enc", "UTF-8", "-nopgbrk"])
        .arg(path)
        .arg("-")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = (&mut stdout).take(MAX_TEXT as u64).read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + PDF_TIMEOUT;
    loop {
        match child.try_wait()? {
            Some(_) => break,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pdftotext timed out",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    let buf = reader.join().unwrap_or_default();
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Strips XML/HTML markup, turning block ends into newlines and cells/tabs into tabs, and
/// decoding entities. Content of `<script>` and `<style>` is dropped.
pub fn strip_xml(x: &str) -> String {
    let b = x.as_bytes();
    let mut out = String::with_capacity(x.len() / 3);
    let mut i = 0;
    let mut skip_until: Option<&'static str> = None;
    while i < b.len() {
        if b[i] == b'<' {
            let end = match memchr::memchr(b'>', &b[i..]) {
                Some(e) => i + e,
                None => break,
            };
            let tag = &x[i + 1..end];
            i = end + 1;
            if tag.starts_with('!') || tag.starts_with('?') {
                if let Some(rest) = tag.strip_prefix("![CDATA[") {
                    // CDATA may contain '>' — find the real terminator.
                    let start = end - tag.len() + "![CDATA[".len();
                    if let Some(close) = x[start..].find("]]>") {
                        if skip_until.is_none() {
                            out.push_str(&x[start..start + close]);
                        }
                        i = start + close + 3;
                    } else {
                        out.push_str(rest);
                    }
                }
                continue;
            }
            let closing = tag.starts_with('/');
            let self_closing = tag.ends_with('/');
            let name = tag
                .trim_start_matches('/')
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or("");
            let lname = name.to_ascii_lowercase();
            if let Some(until) = skip_until {
                if closing && lname == until {
                    skip_until = None;
                }
                continue;
            }
            if !closing && !self_closing && (lname == "script" || lname == "style") {
                skip_until = Some(if lname == "script" { "script" } else { "style" });
                continue;
            }
            let block = matches!(
                lname.as_str(),
                "w:p"
                    | "text:p"
                    | "text:h"
                    | "a:p"
                    | "p"
                    | "div"
                    | "li"
                    | "tr"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "row"
                    | "table:table-row"
                    | "si"
                    | "title"
                    | "blockquote"
                    | "pre"
                    | "section"
                    | "article"
            );
            let line_break = matches!(
                lname.as_str(),
                "w:br" | "w:cr" | "text:line-break" | "br" | "a:br"
            );
            let tab = matches!(lname.as_str(), "w:tab" | "text:tab" | "text:s");
            let cell = matches!(lname.as_str(), "table:table-cell" | "td" | "th" | "c");
            if (closing && block) || line_break {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
            } else if tab && lname == "text:s" {
                out.push(' ');
            } else if tab || (closing && cell) {
                out.push('\t');
            }
            continue;
        }
        let next = memchr::memchr(b'<', &b[i..])
            .map(|e| i + e)
            .unwrap_or(b.len());
        if skip_until.is_none() {
            decode_entities(&x[i..next], &mut out);
        }
        i = next;
    }
    out
}

fn decode_entities(s: &str, out: &mut String) {
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';').filter(|&p| p <= 10) else {
            out.push('&');
            rest = after;
            continue;
        };
        let ent = &after[..semi];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some('\u{a0}'),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &after[semi + 1..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
}

struct CacheEntry {
    mtime: i64,
    size: u64,
    text: Arc<str>,
    used: u64,
}

/// Extracted-text cache: in memory (bounded) and on disk for slow formats.
pub struct TextCache {
    mem: Mutex<(HashMap<PathBuf, CacheEntry>, usize, u64)>,
    budget: usize,
    dir: Option<PathBuf>,
}

impl TextCache {
    /// `dir`: on-disk cache directory (None disables the disk cache).
    pub fn new(budget: usize, dir: Option<PathBuf>) -> TextCache {
        TextCache {
            mem: Mutex::new((HashMap::new(), 0, 0)),
            budget,
            dir,
        }
    }

    fn disk_key(path: &Path, mtime: i64, size: u64) -> String {
        let mut h = xxhash_rust::xxh3::Xxh3::new();
        h.update(path.as_os_str().as_bytes());
        h.update(&mtime.to_le_bytes());
        h.update(&size.to_le_bytes());
        format!("{:016x}.txt", h.digest())
    }

    /// Text of `path` in format `fmt`, extracting on a miss. `None` if extraction fails.
    pub fn get(&self, path: &Path, mtime: i64, size: u64, fmt: DocFormat) -> Option<Arc<str>> {
        {
            let mut g = self.mem.lock();
            g.2 += 1;
            let tick = g.2;
            if let Some(e) = g.0.get_mut(path) {
                if e.mtime == mtime && e.size == size {
                    e.used = tick;
                    return Some(e.text.clone());
                }
            }
        }
        let disk = self
            .dir
            .as_ref()
            .map(|d| d.join(Self::disk_key(path, mtime, size)));
        let text: Arc<str> = match disk.as_ref().and_then(|p| std::fs::read(p).ok()) {
            Some(b) => String::from_utf8_lossy(&b).into(),
            None => {
                let t = extract(path, fmt).ok()?;
                if let Some(p) = &disk {
                    // Only slow formats benefit from the disk cache.
                    if fmt == DocFormat::Pdf || t.len() > 4096 {
                        let _ = crate::paths::write_atomic(p, t.as_bytes());
                    }
                }
                t.into()
            }
        };
        self.insert(path, mtime, size, text.clone());
        Some(text)
    }

    fn insert(&self, path: &Path, mtime: i64, size: u64, text: Arc<str>) {
        if text.len() > self.budget / 4 {
            return;
        }
        let mut g = self.mem.lock();
        g.2 += 1;
        let tick = g.2;
        let len = text.len();
        if let Some(old) = g.0.insert(
            path.to_path_buf(),
            CacheEntry {
                mtime,
                size,
                text,
                used: tick,
            },
        ) {
            g.1 -= old.text.len();
        }
        g.1 += len;
        while g.1 > self.budget {
            let Some(oldest) =
                g.0.iter()
                    .min_by_key(|(_, e)| e.used)
                    .map(|(p, _)| p.clone())
            else {
                break;
            };
            if let Some(e) = g.0.remove(&oldest) {
                g.1 -= e.text.len();
            }
        }
    }

    /// Deletes the oldest on-disk cache files until the total is below `max_bytes`.
    pub fn prune_disk(&self, max_bytes: u64) {
        let Some(dir) = &self.dir else { return };
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = rd
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let m = e.metadata().ok()?;
                m.is_file().then(|| {
                    (
                        m.modified().unwrap_or(std::time::UNIX_EPOCH),
                        m.len(),
                        e.path(),
                    )
                })
            })
            .collect();
        let mut total: u64 = files.iter().map(|f| f.1).sum();
        files.sort();
        for (_, len, p) in files {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(path: &Path, parts: &[(&str, &str)]) {
        let f = std::fs::File::create(path).unwrap();
        let mut z = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, body) in parts {
            z.start_file(*name, opts).unwrap();
            z.write_all(body.as_bytes()).unwrap();
        }
        z.finish().unwrap();
    }

    #[test]
    fn strips_markup() {
        let s = strip_xml(
            "<w:p><w:r><w:t>Hello &amp; welcome</w:t></w:r></w:p><w:p><w:t>Line&#32;two</w:t></w:p>",
        );
        assert_eq!(s, "Hello & welcome\nLine two\n");
        let h = strip_xml(
            "<html><head><style>p{}</style><script>var x = '<p>';</script></head><body><p>A<br/>B</p></body></html>",
        );
        assert_eq!(h, "A\nB\n");
        assert_eq!(strip_xml("<a><![CDATA[x > y]]></a>"), "x > y");
    }

    #[test]
    fn extracts_docx_and_odt() {
        let t = tempfile::tempdir().unwrap();
        let docx = t.path().join("a.docx");
        make_zip(
            &docx,
            &[
                ("[Content_Types].xml", "<Types/>"),
                (
                    "word/document.xml",
                    "<w:document><w:body><w:p><w:r><w:t>Quarterly</w:t></w:r><w:r><w:t xml:space=\"preserve\"> budget report</w:t></w:r></w:p></w:body></w:document>",
                ),
            ],
        );
        assert_eq!(
            extract(&docx, doc_format(b"a.docx").unwrap()).unwrap(),
            "Quarterly budget report\n"
        );
        let odt = t.path().join("b.odt");
        make_zip(
            &odt,
            &[
                ("mimetype", "application/vnd.oasis.opendocument.text"),
                (
                    "content.xml",
                    "<office:document-content><office:body><office:text><text:h>Title</text:h><text:p>Body<text:tab/>text</text:p></office:text></office:body></office:document-content>",
                ),
            ],
        );
        assert_eq!(
            extract(&odt, DocFormat::OpenDocument).unwrap(),
            "Title\nBody\ttext\n"
        );
        let pptx = t.path().join("c.pptx");
        make_zip(
            &pptx,
            &[
                (
                    "ppt/slides/slide2.xml",
                    "<p:sld><a:p><a:t>Second</a:t></a:p></p:sld>",
                ),
                (
                    "ppt/slides/slide1.xml",
                    "<p:sld><a:p><a:t>First</a:t></a:p></p:sld>",
                ),
            ],
        );
        let p = extract(&pptx, DocFormat::Pptx).unwrap();
        assert!(p.find("First").unwrap() < p.find("Second").unwrap());
        let xlsx = t.path().join("d.xlsx");
        make_zip(
            &xlsx,
            &[(
                "xl/sharedStrings.xml",
                "<sst><si><t>Revenue</t></si><si><t>Costs</t></si></sst>",
            )],
        );
        assert_eq!(extract(&xlsx, DocFormat::Xlsx).unwrap(), "Revenue\nCosts\n");
    }

    #[test]
    fn decodes_encodings() {
        assert_eq!(decode_text(b"\xEF\xBB\xBFhi").unwrap(), "hi");
        assert_eq!(decode_text(&[0xFF, 0xFE, b'h', 0, b'i', 0]).unwrap(), "hi");
        assert_eq!(decode_text(&[0xFE, 0xFF, 0, b'h', 0, b'i']).unwrap(), "hi");
        assert!(decode_text(b"ab\0cd").is_none());
    }

    #[test]
    fn cache_hits_and_invalidation() {
        let t = tempfile::tempdir().unwrap();
        let odt = t.path().join("x.odt");
        make_zip(&odt, &[("content.xml", "<text:p>one</text:p>")]);
        let c = TextCache::new(1 << 20, Some(t.path().join("cache")));
        assert_eq!(
            &*c.get(&odt, 1, 10, DocFormat::OpenDocument).unwrap(),
            "one\n"
        );
        make_zip(&odt, &[("content.xml", "<text:p>two</text:p>")]);
        // Same key: served from memory.
        assert_eq!(
            &*c.get(&odt, 1, 10, DocFormat::OpenDocument).unwrap(),
            "one\n"
        );
        // New mtime: re-extracted.
        assert_eq!(
            &*c.get(&odt, 2, 10, DocFormat::OpenDocument).unwrap(),
            "two\n"
        );
    }
}
