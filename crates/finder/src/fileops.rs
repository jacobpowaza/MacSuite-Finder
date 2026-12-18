//! Name generation for a new folder in the browser. File operations and undo go through `fsx`.

use std::path::Path;

/// Finder-style unique name in `dir`: "untitled folder", "untitled folder 2", …
pub fn unique_name(dir: &Path, base: &str) -> String {
    if std::fs::symlink_metadata(dir.join(base)).is_err() {
        return base.to_string();
    }
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > 0 => (&base[..i], &base[i..]),
        _ => (base, ""),
    };
    (2..)
        .map(|n| format!("{stem} {n}{ext}"))
        .find(|n| std::fs::symlink_metadata(dir.join(n)).is_err())
        .unwrap_or_else(|| base.to_string())
}
