//! Settings ▸ Actions helpers: the "Show for" choices, icon symbols and ready-made actions.
//! Matching and running live in the `ext` crate, wired up by `quick.rs`; nothing here runs a
//! command.

use std::path::PathBuf;

use crate::prefs::CustomAction;

/// Choices for "Show for" (key, label).
pub const SHOW_FOR: [(&str, &str); 5] = [
    ("items", "Files and Folders"),
    ("files", "Files Only"),
    ("folders", "Folders Only"),
    ("background", "Folder Background"),
    ("all", "Everywhere"),
];

/// Symbols offered for action icons (all have original glyphs).
pub const SYMBOLS: [&str; 16] = [
    "terminal",
    "chevron.left.forwardslash.chevron.right",
    "bolt",
    "gearshape",
    "folder",
    "doc.text",
    "pencil",
    "square.and.arrow.up",
    "archivebox",
    "photo",
    "music.note",
    "film",
    "link",
    "lock.fill",
    "star",
    "network",
];

/// The desktop file behind an "app:<id>" icon (None while the application index loads).
fn app_file(id: &str) -> Option<PathBuf> {
    crate::appdb::get()?.app(id).map(|a| a.path.clone())
}

/// The file an icon spec is drawn from, if it isn't a symbol.
pub fn icon_file(icon: &str) -> Option<PathBuf> {
    if let Some(id) = icon.strip_prefix("app:") {
        app_file(id)
    } else if icon.is_empty() || icon.starts_with("symbol:") {
        None
    } else {
        Some(crate::gosheet::expand(icon))
    }
}

/// The `'static` name of one of the app's symbols, for menus. None for an unknown name (an
/// extension may ask for any symbol).
pub fn static_symbol(name: &str) -> Option<&'static str> {
    ui::symbols::ALL.iter().find(|(n, _)| *n == name).map(|(n, _)| *n)
}

/// Load the image icons of `actions` ahead of the first menu (UI thread).
pub fn preload_icons(actions: &[CustomAction]) {
    for a in actions {
        if let Some(f) = icon_file(&a.icon) {
            crate::thumbs::request_icon(&f, None);
        }
    }
}

/// Ready-made actions offered by the + button: (menu label, action). Editors are only offered
/// when installed.
pub fn presets() -> Vec<(String, CustomAction)> {
    let mut v = Vec::new();
    let editors = [
        ("code.desktop", "code", "VS Code"),
        ("visual-studio-code.desktop", "code", "VS Code"),
        ("com.visualstudio.code.desktop", "code", "VS Code"),
        ("code-oss.desktop", "code-oss", "Code - OSS"),
        ("codium.desktop", "codium", "VSCodium"),
        ("vscodium.desktop", "codium", "VSCodium"),
        ("dev.zed.Zed.desktop", "zeditor", "Zed"),
        ("sublime_text.desktop", "subl", "Sublime Text"),
    ];
    if let Some(db) = crate::appdb::get() {
        let mut seen = Vec::new();
        for (id, bin, label) in editors {
            if seen.contains(&label) || db.app(id).is_none() {
                continue;
            }
            seen.push(label);
            v.push((
                format!("Open in {label}"),
                CustomAction { name: format!("Open in {label}"), icon: format!("app:{id}"), command: format!("{bin} %F"), show_for: "all".into(), terminal: false, enabled: true, show_in_menu: Some(true) },
            ));
        }
    }
    v.push(("Open in Terminal".into(), CustomAction { name: "Open in Terminal".into(), icon: "symbol:terminal".into(), command: String::new(), show_for: "all".into(), terminal: true, enabled: true, show_in_menu: Some(true) }));
    v.push(("Make Executable".into(), CustomAction { name: "Make Executable".into(), icon: "symbol:lock.fill".into(), command: "chmod +x %F".into(), show_for: "files".into(), terminal: false, enabled: true, show_in_menu: Some(true) }));
    v.push(("Compress as .tar.gz".into(), CustomAction { name: "Compress as .tar.gz".into(), icon: "symbol:archivebox".into(), command: "f=\"$(basename %f).tar.gz\"; if [ -e \"$f\" ]; then echo \"$f already exists.\" >&2; exit 1; fi; tar -czf \"$f\" -- %n".into(), show_for: "items".into(), terminal: false, enabled: true, show_in_menu: Some(true) }));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every ready-made action converts to a runnable Quick Action.
    #[test]
    fn presets_convert() {
        for (i, (_, a)) in presets().into_iter().enumerate() {
            let def = crate::quick::def(&a);
            let act = ext::from_custom(i, &def).unwrap_or_else(|e| panic!("{}: {e}", a.name));
            assert_eq!(act.terminal, a.terminal);
        }
    }
}
