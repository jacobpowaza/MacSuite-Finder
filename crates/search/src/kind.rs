//! Broad file kinds used by `kind:` filters and stored compactly (one byte) in the index.

use std::collections::HashMap;
use std::sync::OnceLock;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

/// Broad kind of an item, as Finder's "Kind" search attribute understands it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub enum Kind {
    Other = 0,
    Folder = 1,
    Pdf = 2,
    Image = 3,
    Music = 4,
    Movie = 5,
    Text = 6,
    Code = 7,
    Archive = 8,
    Application = 9,
    Document = 10,
    Presentation = 11,
    Spreadsheet = 12,
    Font = 13,
    DiskImage = 14,
    Executable = 15,
}

impl Kind {
    pub fn from_u8(v: u8) -> Kind {
        match v {
            1 => Kind::Folder,
            2 => Kind::Pdf,
            3 => Kind::Image,
            4 => Kind::Music,
            5 => Kind::Movie,
            6 => Kind::Text,
            7 => Kind::Code,
            8 => Kind::Archive,
            9 => Kind::Application,
            10 => Kind::Document,
            11 => Kind::Presentation,
            12 => Kind::Spreadsheet,
            13 => Kind::Font,
            14 => Kind::DiskImage,
            15 => Kind::Executable,
            _ => Kind::Other,
        }
    }

    /// Kinds selected by a `kind:` value. `None` if the word is not a kind.
    pub fn parse_filter(word: &str) -> Option<Vec<Kind>> {
        let w = word.to_ascii_lowercase();
        Some(match w.as_str() {
            "pdf" => vec![Kind::Pdf],
            "image" | "images" | "picture" | "pictures" | "photo" | "photos" => vec![Kind::Image],
            "folder" | "folders" | "dir" | "directory" => vec![Kind::Folder],
            "app" | "apps" | "application" | "applications" => vec![Kind::Application],
            "music" | "audio" | "sound" => vec![Kind::Music],
            "movie" | "movies" | "video" | "videos" => vec![Kind::Movie],
            "text" | "txt" => vec![Kind::Text, Kind::Code],
            "code" | "source" | "sourcecode" => vec![Kind::Code],
            "archive" | "archives" | "zip" | "compressed" => vec![Kind::Archive],
            "document" | "documents" | "doc" | "docs" => {
                vec![
                    Kind::Document,
                    Kind::Pdf,
                    Kind::Presentation,
                    Kind::Spreadsheet,
                    Kind::Text,
                ]
            }
            "word" | "wordprocessing" => vec![Kind::Document],
            "presentation" | "presentations" | "slides" | "keynote" => vec![Kind::Presentation],
            "spreadsheet" | "spreadsheets" | "sheet" | "numbers" => vec![Kind::Spreadsheet],
            "font" | "fonts" => vec![Kind::Font],
            "diskimage" | "disk" | "iso" => vec![Kind::DiskImage],
            "executable" | "exec" | "binary" => vec![Kind::Executable],
            "other" => vec![Kind::Other],
            _ => return None,
        })
    }

    /// Whether the content of files of this kind is text (searchable without extraction).
    pub fn is_texty(self) -> bool {
        matches!(self, Kind::Text | Kind::Code)
    }
}

/// Kind for a lowercase extension, from a built-in table of common formats.
fn table(ext: &str) -> Option<Kind> {
    Some(match ext {
        "pdf" => Kind::Pdf,
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff" | "svg" | "svgz"
        | "ico" | "heic" | "heif" | "avif" | "jxl" | "raw" | "cr2" | "cr3" | "nef" | "arw"
        | "dng" | "orf" | "rw2" | "psd" | "xcf" | "kra" | "exr" | "hdr" | "tga" | "qoi"
        | "icns" | "xpm" | "pbm" | "pgm" | "ppm" => Kind::Image,
        "mp3" | "flac" | "ogg" | "oga" | "opus" | "wav" | "aiff" | "aif" | "m4a" | "aac"
        | "wma" | "alac" | "ape" | "mid" | "midi" | "mka" | "wv" => Kind::Music,
        "mp4" | "m4v" | "mkv" | "webm" | "avi" | "mov" | "wmv" | "flv" | "mpg" | "mpeg" | "3gp"
        | "ogv" | "mts" | "m2ts" | "vob" => Kind::Movie,
        "txt" | "md" | "markdown" | "rst" | "org" | "tex" | "log" | "csv" | "tsv" | "rtf"
        | "nfo" | "srt" | "vtt" | "adoc" | "asciidoc" | "textile" | "ini" | "cfg" | "conf"
        | "toml" | "yaml" | "yml" | "json" | "jsonc" | "json5" | "xml" | "plist" | "properties"
        | "env" | "lock" | "diff" | "patch" | "bib" | "ics" | "vcf" | "desktop.in" | "service"
        | "html" | "htm" | "xhtml" => Kind::Text,
        "rs" | "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "m" | "mm" | "swift"
        | "go" | "py" | "pyi" | "rb" | "js" | "mjs" | "cjs" | "jsx" | "ts" | "tsx" | "java"
        | "kt" | "kts" | "scala" | "cs" | "fs" | "fsx" | "vb" | "php" | "pl" | "pm" | "lua"
        | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "cmd" | "css" | "scss" | "sass"
        | "less" | "vue" | "svelte" | "astro" | "dart" | "zig" | "nim" | "hs" | "ml" | "mli"
        | "ex" | "exs" | "erl" | "hrl" | "clj" | "cljs" | "el" | "lisp" | "scm" | "rkt" | "jl"
        | "r" | "sql" | "graphql" | "proto" | "cmake" | "mk" | "make" | "gradle" | "groovy"
        | "tf" | "nix" | "v" | "sv" | "vhdl" | "asm" | "s" | "wgsl" | "glsl" | "hlsl" | "frag"
        | "vert" | "ipynb" | "d" | "f90" | "f" | "for" | "pas" | "ada" | "adb" | "cr" | "odin"
        | "gleam" | "elm" | "purs" | "sol" | "qml" => Kind::Code,
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "tbz" | "tbz2" | "xz" | "txz" | "zst" | "tzst"
        | "7z" | "rar" | "lz" | "lzma" | "lz4" | "z" | "cpio" | "ar" | "deb" | "rpm" | "jar"
        | "war" | "apk" | "cab" | "zstd" => Kind::Archive,
        "desktop" | "appimage" | "flatpakref" | "flatpak" | "snap" | "app" => Kind::Application,
        "doc" | "docx" | "odt" | "ott" | "pages" | "wpd" | "abw" | "fodt" | "epub" | "mobi"
        | "azw3" | "djvu" => Kind::Document,
        "ppt" | "pptx" | "odp" | "otp" | "key" | "fodp" => Kind::Presentation,
        "xls" | "xlsx" | "xlsm" | "ods" | "ots" | "numbers" | "fods" => Kind::Spreadsheet,
        "ttf" | "otf" | "woff" | "woff2" | "pfb" | "pcf" | "bdf" => Kind::Font,
        "iso" | "img" | "dmg" | "qcow2" | "vdi" | "vmdk" | "vhd" | "vhdx" => Kind::DiskImage,
        "exe" | "msi" | "elf" | "bin" | "run" | "so" | "o" | "a" | "ko" => Kind::Executable,
        _ => return None,
    })
}

fn from_category(c: fsx::mime::Category) -> Kind {
    use fsx::mime::Category as C;
    match c {
        C::Folder => Kind::Folder,
        C::Text | C::Markdown | C::Html => Kind::Text,
        C::Code => Kind::Code,
        C::Image => Kind::Image,
        C::Audio => Kind::Music,
        C::Video => Kind::Movie,
        C::Pdf => Kind::Pdf,
        C::Archive => Kind::Archive,
        C::DiskImage => Kind::DiskImage,
        C::Spreadsheet => Kind::Spreadsheet,
        C::Presentation => Kind::Presentation,
        C::WordProcessing => Kind::Document,
        C::Font => Kind::Font,
        C::Executable => Kind::Executable,
        C::Application => Kind::Application,
        C::Generic => Kind::Other,
    }
}

fn mime_cache() -> &'static RwLock<HashMap<Vec<u8>, Kind>> {
    static CACHE: OnceLock<RwLock<HashMap<Vec<u8>, Kind>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Kind of a non-directory entry from its (original-case) name and whether it is executable.
/// Uses the built-in table first and the shared MIME database for anything else (cached per
/// extension so crawling a million files costs a handful of lookups).
pub fn classify(name: &[u8], executable: bool) -> Kind {
    let dot = memchr::memrchr(b'.', name);
    let ext = match dot {
        Some(i) if i > 0 && i + 1 < name.len() => &name[i + 1..],
        _ => &[][..],
    };
    if ext.len() <= 12 && !ext.is_empty() {
        let mut buf = [0u8; 12];
        for (d, s) in buf.iter_mut().zip(ext) {
            *d = s.to_ascii_lowercase();
        }
        let lower = &buf[..ext.len()];
        if let Ok(s) = std::str::from_utf8(lower) {
            if let Some(k) = table(s) {
                return k;
            }
        }
        if let Some(k) = mime_cache().read().get(lower) {
            return *k;
        }
        let k = std::str::from_utf8(name)
            .ok()
            .and_then(|n| {
                fsx::mime::MimeDb::get()
                    .from_name(n)
                    .map(|m| from_category(fsx::mime::category(m)))
            })
            .unwrap_or(Kind::Other);
        mime_cache().write().insert(lower.to_vec(), k);
        if k == Kind::Other && executable {
            return Kind::Executable;
        }
        return k;
    }
    // No extension: well-known names, then executables.
    match name {
        b"Makefile" | b"makefile" | b"GNUmakefile" | b"Dockerfile" | b"Containerfile"
        | b"Justfile" | b"justfile" | b"Rakefile" | b"Gemfile" | b"PKGBUILD"
        | b"CMakeLists.txt" | b"meson.build" | b"BUILD" | b"WORKSPACE" => Kind::Code,
        b"README" | b"LICENSE" | b"COPYING" | b"AUTHORS" | b"CHANGELOG" | b"NEWS" | b"TODO"
        | b"INSTALL" => Kind::Text,
        _ if executable => Kind::Executable,
        _ => Kind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_common_names() {
        assert_eq!(classify(b"Report.PDF", false), Kind::Pdf);
        assert_eq!(classify(b"main.rs", false), Kind::Code);
        assert_eq!(classify(b"photo.jpeg", false), Kind::Image);
        assert_eq!(classify(b"Makefile", false), Kind::Code);
        assert_eq!(classify(b"tool", true), Kind::Executable);
        assert_eq!(classify(b".bashrc", false), Kind::Other);
        assert_eq!(classify(b"notes.docx", false), Kind::Document);
    }

    #[test]
    fn parses_filters() {
        assert_eq!(Kind::parse_filter("PDF"), Some(vec![Kind::Pdf]));
        assert!(Kind::parse_filter("text").unwrap().contains(&Kind::Code));
        assert_eq!(Kind::parse_filter("nonsense"), None);
    }
}
