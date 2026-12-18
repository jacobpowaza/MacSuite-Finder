//! Symbol lookup.
//!
//! The app ships its own original glyphs (`ui::symbols`). Apple's SF Symbols may not be
//! redistributed or used outside Apple platforms by this project, but a user who has the SF
//! Symbols app can export glyphs themselves and drop them into
//! `$XDG_DATA_HOME/macsuite-finder/symbols/<name>.svg` (or any `$XDG_DATA_DIRS` equivalent);
//! those files then replace the built-in glyph of the same name. Both plain SVGs and SF Symbols
//! "template" exports work: for templates the `Regular-M` variant is cropped out.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

fn override_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(d) = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).or_else(|| crate::model::home_dir().map(|h| h.join(".local/share"))) {
        v.push(d.join("macsuite-finder/symbols"));
    }
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    v.extend(sys.split(':').filter(|s| !s.is_empty()).map(|s| PathBuf::from(s).join("macsuite-finder/symbols")));
    v
}

/// Crop an SF Symbols template export to its Regular/Medium glyph by wrapping the document in
/// an SVG whose viewBox is a square around that glyph's bounds.
fn crop_template(src: &str) -> Option<String> {
    if !src.contains("Regular-M") {
        return Some(src.to_string());
    }
    let tree = resvg::usvg::Tree::from_str(src, &resvg::usvg::Options::default(), &resvg::usvg::Resolvers::default()).ok()?;
    let node = tree.node_by_id("Regular-M")?;
    let b = node.abs_bounding_box()?;
    let side = b.width().max(b.height()) * 1.08;
    let (cx, cy) = (b.x() + b.width() * 0.5, b.y() + b.height() * 0.5);
    let body = src.find("<svg").and_then(|i| src[i..].find('>').map(|j| &src[i + j + 1..]))?;
    let body = body.rsplit_once("</svg>").map(|(a, _)| a).unwrap_or(body);
    Some(format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{} {} {} {}">{}</svg>"#,
        cx - side * 0.5,
        cy - side * 0.5,
        side,
        side,
        body
    ))
}

fn user_symbol(name: &str) -> Option<&'static str> {
    static CACHE: Mutex<Option<HashMap<String, Option<&'static str>>>> = Mutex::new(None);
    static DIRS: std::sync::OnceLock<Vec<PathBuf>> = std::sync::OnceLock::new();
    let dirs = DIRS.get_or_init(|| override_dirs().into_iter().filter(|d| d.is_dir()).collect());
    if dirs.is_empty() {
        return None;
    }
    let mut g = CACHE.lock().ok()?;
    let map = g.get_or_insert_with(HashMap::new);
    if let Some(v) = map.get(name) {
        return *v;
    }
    let found = dirs
        .iter()
        .find_map(|d| std::fs::read_to_string(d.join(format!("{name}.svg"))).ok())
        .and_then(|s| crop_template(&s))
        // Leaked once per symbol name: the set of names is small and fixed.
        .map(|s| &*Box::leak(s.into_boxed_str()));
    map.insert(name.to_string(), found);
    found
}

pub fn get(name: &str) -> Option<&'static str> {
    user_symbol(name).or_else(|| ui::symbols::by_name(name))
}
