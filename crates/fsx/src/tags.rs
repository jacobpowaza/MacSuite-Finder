//! Finder tags and comments stored in extended attributes.
//!
//! Tags live in `user.xdg.tags` as a comma-separated UTF-8 list, the format KDE Dolphin / Baloo
//! use, so tags set here show up there and vice versa. Comments live in `user.xdg.comment`
//! (also Dolphin compatible). Finder's seven color tags are ordinary tags with the well-known
//! names `Red`, `Orange`, `Yellow`, `Green`, `Blue`, `Purple` and `Gray`; any other name is a
//! custom tag.
//!
//! Attributes are read and written on the item itself (symbolic links are followed, as Linux
//! does not allow `user.*` attributes on links). File systems without extended attribute support
//! read as "no tags" and report [`ErrorCode::NotSupported`] when written to.

use std::io::ErrorKind;
use std::path::Path;

use crate::error::{ErrorCode, FsError, display_name};

/// Extended attribute holding the tag list.
pub const TAGS_XATTR: &str = "user.xdg.tags";
/// Extended attribute holding the Finder comment.
pub const COMMENT_XATTR: &str = "user.xdg.comment";

/// Finder's color tags, in Finder's menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TagColor {
    Red,
    Orange,
    Yellow,
    Green,
    Blue,
    Purple,
    Gray,
}

impl TagColor {
    /// All color tags in Finder's order.
    pub const ALL: [TagColor; 7] = [TagColor::Red, TagColor::Orange, TagColor::Yellow, TagColor::Green, TagColor::Blue, TagColor::Purple, TagColor::Gray];

    /// The tag name stored on disk and shown in the UI.
    pub fn name(self) -> &'static str {
        match self {
            TagColor::Red => "Red",
            TagColor::Orange => "Orange",
            TagColor::Yellow => "Yellow",
            TagColor::Green => "Green",
            TagColor::Blue => "Blue",
            TagColor::Purple => "Purple",
            TagColor::Gray => "Gray",
        }
    }

    /// The color tag a tag name refers to (case-insensitive; `Grey` is accepted for Gray).
    pub fn from_name(name: &str) -> Option<TagColor> {
        let n = name.trim();
        TagColor::ALL.into_iter().find(|c| c.name().eq_ignore_ascii_case(n)).or_else(|| n.eq_ignore_ascii_case("grey").then_some(TagColor::Gray))
    }

    /// Finder's dot color (sRGB) for the tag.
    pub fn rgb(self) -> [u8; 3] {
        match self {
            TagColor::Red => [0xFF, 0x45, 0x3A],
            TagColor::Orange => [0xFF, 0x9F, 0x0A],
            TagColor::Yellow => [0xFF, 0xD6, 0x0A],
            TagColor::Green => [0x32, 0xD7, 0x4B],
            TagColor::Blue => [0x0A, 0x84, 0xFF],
            TagColor::Purple => [0xBF, 0x5A, 0xF2],
            TagColor::Gray => [0x98, 0x98, 0x9D],
        }
    }
}

/// The color of a tag, if it is one of Finder's color tags.
pub fn tag_color(tag: &str) -> Option<TagColor> {
    TagColor::from_name(tag)
}

fn is_unsupported(e: &std::io::Error) -> bool {
    matches!(e.raw_os_error(), Some(libc::ENOTSUP) | Some(libc::ENOSYS)) || e.kind() == ErrorKind::Unsupported
}

fn unsupported(path: &Path, what: &str) -> FsError {
    FsError::with_code(ErrorCode::NotSupported, path, format!("{what} can’t be saved for “{}” because its volume doesn’t support them.", display_name(path)))
}

/// Normalise a tag name for storage: trims whitespace and replaces commas (the list separator)
/// and control characters with spaces. Color tags get their canonical spelling.
pub fn normalize_tag(tag: &str) -> String {
    if let Some(c) = TagColor::from_name(tag) {
        return c.name().to_string();
    }
    let t: String = tag.chars().map(|c| if c == ',' || c.is_control() { ' ' } else { c }).collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parse a `user.xdg.tags` value.
pub fn parse_tags(value: &[u8]) -> Vec<String> {
    let s = String::from_utf8_lossy(value);
    let mut out: Vec<String> = Vec::new();
    for t in s.split(',') {
        let t = normalize_tag(t);
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out
}

/// Serialise a tag list for `user.xdg.tags`.
pub fn format_tags(tags: &[String]) -> String {
    let mut out: Vec<String> = Vec::new();
    for t in tags {
        let t = normalize_tag(t);
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) {
            out.push(t);
        }
    }
    out.join(",")
}

/// Read the tags of an item. Items without tags, and volumes without extended attribute
/// support, give an empty list.
pub fn read_tags(path: &Path) -> Result<Vec<String>, FsError> {
    match xattr::get_deref(path, TAGS_XATTR) {
        Ok(Some(v)) => Ok(parse_tags(&v)),
        Ok(None) => Ok(Vec::new()),
        Err(e) if is_unsupported(&e) || e.raw_os_error() == Some(libc::ENODATA) => Ok(Vec::new()),
        Err(e) => Err(FsError::from_io(&e, path)),
    }
}

/// The color tags of an item as a bit mask (bit `i` = `TagColor::ALL[i]`); 0 when it has none
/// or tags can't be read.
pub fn color_mask(path: &Path) -> u8 {
    match xattr::get_deref(path, TAGS_XATTR) {
        Ok(Some(v)) => mask_of(&parse_tags(&v)),
        _ => 0,
    }
}

/// Bit mask of the color tags in a tag list.
pub fn mask_of(tags: &[String]) -> u8 {
    let mut m = 0u8;
    for t in tags {
        if let Some(c) = TagColor::from_name(t)
            && let Some(i) = TagColor::ALL.iter().position(|x| *x == c)
        {
            m |= 1 << i;
        }
    }
    m
}

/// Replace the tags of an item (an empty list removes the attribute).
pub fn write_tags(path: &Path, tags: &[String]) -> Result<(), FsError> {
    let v = format_tags(tags);
    let r = if v.is_empty() {
        match xattr::remove_deref(path, TAGS_XATTR) {
            Err(e) if e.raw_os_error() == Some(libc::ENODATA) => Ok(()),
            r => r,
        }
    } else {
        xattr::set_deref(path, TAGS_XATTR, v.as_bytes())
    };
    r.map_err(|e| if is_unsupported(&e) { unsupported(path, "Tags") } else { FsError::from_io(&e, path) })
}

/// Add a tag (no-op if present). Returns the new tag list.
pub fn add_tag(path: &Path, tag: &str) -> Result<Vec<String>, FsError> {
    let mut t = read_tags(path)?;
    let n = normalize_tag(tag);
    if !n.is_empty() && !t.iter().any(|o| o.eq_ignore_ascii_case(&n)) {
        t.push(n);
        write_tags(path, &t)?;
    }
    Ok(t)
}

/// Remove a tag (case-insensitive). Returns the new tag list.
pub fn remove_tag(path: &Path, tag: &str) -> Result<Vec<String>, FsError> {
    let mut t = read_tags(path)?;
    let n = normalize_tag(tag);
    let before = t.len();
    t.retain(|o| !o.eq_ignore_ascii_case(&n));
    if t.len() != before {
        write_tags(path, &t)?;
    }
    Ok(t)
}

/// The color tags among `tags`, in Finder's display order (most recently applied last is not
/// tracked on Linux, so Finder's menu order is used).
pub fn color_tags(tags: &[String]) -> Vec<TagColor> {
    TagColor::ALL.into_iter().filter(|c| tags.iter().any(|t| TagColor::from_name(t) == Some(*c))).collect()
}

/// Read an item's comment (empty if none or unsupported).
pub fn read_comment(path: &Path) -> Result<String, FsError> {
    match xattr::get_deref(path, COMMENT_XATTR) {
        Ok(Some(v)) => Ok(String::from_utf8_lossy(&v).into_owned()),
        Ok(None) => Ok(String::new()),
        Err(e) if is_unsupported(&e) || e.raw_os_error() == Some(libc::ENODATA) => Ok(String::new()),
        Err(e) => Err(FsError::from_io(&e, path)),
    }
}

/// Set an item's comment (empty removes it).
pub fn write_comment(path: &Path, comment: &str) -> Result<(), FsError> {
    let r = if comment.is_empty() {
        match xattr::remove_deref(path, COMMENT_XATTR) {
            Err(e) if e.raw_os_error() == Some(libc::ENODATA) => Ok(()),
            r => r,
        }
    } else {
        xattr::set_deref(path, COMMENT_XATTR, comment.as_bytes())
    };
    r.map_err(|e| if is_unsupported(&e) { unsupported(path, "Comments") } else { FsError::from_io(&e, path) })
}

/// True if the volume holding `path` supports user extended attributes (probes by reading).
pub fn supports_tags(path: &Path) -> bool {
    match xattr::list_deref(path) {
        Ok(_) => match xattr::get_deref(path, TAGS_XATTR) {
            Ok(_) => true,
            Err(e) => !is_unsupported(&e),
        },
        Err(e) => !is_unsupported(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        assert_eq!(parse_tags(b"Red, work ,red,,Grey"), vec!["Red".to_string(), "work".into(), "Gray".into()]);
        assert_eq!(format_tags(&["a,b".into(), "Blue".into(), "blue".into()]), "a b,Blue");
        assert_eq!(TagColor::from_name("purple"), Some(TagColor::Purple));
        assert_eq!(tag_color("Project"), None);
        assert_eq!(color_tags(&["Green".into(), "Red".into(), "x".into()]), vec![TagColor::Red, TagColor::Green]);
    }

    #[test]
    fn roundtrip_on_disk() {
        let t = tempfile::tempdir().expect("tempdir");
        let f = t.path().join("f.txt");
        std::fs::write(&f, b"x").expect("write");
        if !supports_tags(&f) || xattr::set(&f, "user.probe", b"1").is_err() {
            eprintln!("skipping: no user xattr support in temp dir");
            return;
        }
        assert!(read_tags(&f).expect("read").is_empty());
        write_tags(&f, &["Red".into(), "Project X".into()]).expect("write");
        assert_eq!(xattr::get(&f, TAGS_XATTR).expect("get"), Some(b"Red,Project X".to_vec()));
        assert_eq!(add_tag(&f, "blue").expect("add"), vec!["Red".to_string(), "Project X".into(), "Blue".into()]);
        assert_eq!(remove_tag(&f, "project x").expect("rm"), vec!["Red".to_string(), "Blue".into()]);
        write_tags(&f, &[]).expect("clear");
        assert_eq!(xattr::get(&f, TAGS_XATTR).expect("get"), None);
        write_comment(&f, "hello").expect("comment");
        assert_eq!(read_comment(&f).expect("comment"), "hello");
        write_comment(&f, "").expect("comment");
        assert_eq!(read_comment(&f).expect("comment"), "");
    }
}
