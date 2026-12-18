//! `mimeapps.list` handling (Association between MIME types and applications specification).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::keyfile::{self, KeyFile};
use crate::xdg::XdgDirs;

pub const DEFAULT_GROUP: &str = "Default Applications";
pub const ADDED_GROUP: &str = "Added Associations";
pub const REMOVED_GROUP: &str = "Removed Associations";

/// One parsed `mimeapps.list` (or legacy `defaults.list`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MimeAppsList {
    pub path: PathBuf,
    pub defaults: HashMap<String, Vec<String>>,
    pub added: HashMap<String, Vec<String>>,
    pub removed: HashMap<String, Vec<String>>,
}

impl MimeAppsList {
    pub fn parse(path: &Path, text: &str) -> MimeAppsList {
        let kf = KeyFile::parse(text);
        let read = |group: &str| -> HashMap<String, Vec<String>> {
            let Some(g) = kf.group(group) else { return HashMap::new() };
            g.keys().filter(|k| !k.contains('[')).map(|k| (k.to_string(), g.list(k))).collect()
        };
        MimeAppsList { path: path.to_path_buf(), defaults: read(DEFAULT_GROUP), added: read(ADDED_GROUP), removed: read(REMOVED_GROUP) }
    }

    /// Read a file (blocking I/O); `None` if it does not exist or can't be read.
    pub fn load(path: &Path) -> Option<MimeAppsList> {
        let bytes = std::fs::read(path).ok()?;
        Some(MimeAppsList::parse(path, &String::from_utf8_lossy(&bytes)))
    }
}

/// All `mimeapps.list` locations, highest precedence first, as the specification orders them:
/// for each of config home, config dirs, data home `applications`, data dirs `applications`:
/// the desktop-specific `$desktop-mimeapps.list` files (one per entry of
/// `$XDG_CURRENT_DESKTOP`, lower-cased) and then `mimeapps.list`. The legacy
/// `applications/defaults.list` files of the data directories come last.
pub fn mimeapps_locations(xdg: &XdgDirs) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = vec![xdg.config_home.clone()];
    dirs.extend(xdg.config_dirs.iter().cloned());
    dirs.push(xdg.data_home.join("applications"));
    dirs.extend(xdg.data_dirs.iter().map(|d| d.join("applications")));
    let mut out = Vec::new();
    for d in &dirs {
        for desk in &xdg.current_desktops {
            out.push(d.join(format!("{}-mimeapps.list", desk.to_lowercase())));
        }
        out.push(d.join("mimeapps.list"));
    }
    for d in std::iter::once(&xdg.data_home).chain(xdg.data_dirs.iter()) {
        out.push(d.join("applications/defaults.list"));
    }
    let mut seen = HashSet::new();
    out.retain(|p| seen.insert(p.clone()));
    out
}

/// The merged view of every `mimeapps.list`, in precedence order.
#[derive(Debug, Clone, Default)]
pub struct Associations {
    lists: Vec<MimeAppsList>,
}

impl Associations {
    /// Load every existing file from [`mimeapps_locations`] (blocking I/O).
    pub fn load(xdg: &XdgDirs) -> Associations {
        Associations { lists: mimeapps_locations(xdg).iter().filter_map(|p| MimeAppsList::load(p)).collect() }
    }

    /// Build from already parsed lists, highest precedence first.
    pub fn from_lists(lists: Vec<MimeAppsList>) -> Associations {
        Associations { lists }
    }

    pub fn lists(&self) -> &[MimeAppsList] {
        &self.lists
    }

    /// Desktop IDs removed for `mime` by files at index `0..=upto`.
    fn removed_upto(&self, mime: &str, upto: usize) -> HashSet<&str> {
        self.lists[..=upto.min(self.lists.len().saturating_sub(1))]
            .iter()
            .flat_map(|l| l.removed.get(mime).into_iter().flatten())
            .map(|s| s.as_str())
            .collect()
    }

    /// Default application candidates for exactly `mime`, best first. An ID removed by the same
    /// or a higher-precedence file is skipped. Callers pick the first installed one.
    pub fn default_candidates(&self, mime: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (i, l) in self.lists.iter().enumerate() {
            if let Some(ids) = l.defaults.get(mime) {
                let removed = self.removed_upto(mime, i);
                for id in ids {
                    if !removed.contains(id.as_str()) && !out.contains(id) {
                        out.push(id.clone());
                    }
                }
            }
        }
        out
    }

    /// Explicitly added associations for exactly `mime`, in precedence order, without IDs
    /// removed by the same or a higher-precedence file.
    pub fn added(&self, mime: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for (i, l) in self.lists.iter().enumerate() {
            if let Some(ids) = l.added.get(mime) {
                let removed = self.removed_upto(mime, i);
                for id in ids {
                    if !removed.contains(id.as_str()) && !out.contains(id) {
                        out.push(id.clone());
                    }
                }
            }
        }
        out
    }

    /// Every ID removed for `mime` by any file. These are excluded from the associations that
    /// come from desktop files' `MimeType` keys (which rank below every `mimeapps.list`).
    pub fn removed(&self, mime: &str) -> HashSet<String> {
        self.lists.iter().flat_map(|l| l.removed.get(mime).into_iter().flatten()).cloned().collect()
    }
}

/// A line-preserving editor for a `mimeapps.list`: comments, unknown groups and key order are
/// kept as they were.
#[derive(Debug, Clone, Default)]
pub struct MimeAppsEditor {
    lines: Vec<Line>,
}

#[derive(Debug, Clone)]
enum Line {
    Raw(String),
    Group(String),
    Entry { group: String, key: String, value: String },
}

impl MimeAppsEditor {
    pub fn parse(text: &str) -> MimeAppsEditor {
        let mut lines = Vec::new();
        let mut group: Option<String> = None;
        for raw in text.lines() {
            let t = raw.trim_start();
            if let Some(rest) = t.strip_prefix('[')
                && let Some(end) = rest.rfind(']')
            {
                let name = rest[..end].to_string();
                group = Some(name.clone());
                lines.push(Line::Group(name));
            } else if let (Some(g), false, Some((k, v))) = (&group, t.starts_with('#'), t.split_once('=')) {
                lines.push(Line::Entry { group: g.clone(), key: k.trim_end().to_string(), value: v.trim_start().to_string() });
            } else {
                lines.push(Line::Raw(raw.to_string()));
            }
        }
        MimeAppsEditor { lines }
    }

    /// The list value of `key` in `group`.
    pub fn get(&self, group: &str, key: &str) -> Option<Vec<String>> {
        self.lines.iter().rev().find_map(|l| match l {
            Line::Entry { group: g, key: k, value } if g == group && k == key => Some(keyfile::split_list(value, ';')),
            _ => None,
        })
    }

    /// Set (or, with an empty list, remove) the list value of `key` in `group`, creating the
    /// group at the end of the file if needed.
    pub fn set(&mut self, group: &str, key: &str, ids: &[String]) {
        let value: String = ids.iter().map(|i| format!("{};", i.replace(';', "\\;"))).collect();
        let positions: Vec<usize> =
            self.lines.iter().enumerate().filter(|(_, l)| matches!(l, Line::Entry { group: g, key: k, .. } if g == group && k == key)).map(|(i, _)| i).collect();
        if ids.is_empty() {
            for i in positions.into_iter().rev() {
                self.lines.remove(i);
            }
            return;
        }
        if let Some((&first, rest)) = positions.split_first() {
            self.lines[first] = Line::Entry { group: group.into(), key: key.into(), value };
            for &i in rest.iter().rev() {
                self.lines.remove(i);
            }
            return;
        }
        let entry = Line::Entry { group: group.into(), key: key.into(), value };
        // Insert after the last entry of the (first) existing group with this name.
        if let Some(gpos) = self.lines.iter().position(|l| matches!(l, Line::Group(g) if g == group)) {
            let mut at = gpos + 1;
            for (i, l) in self.lines.iter().enumerate().skip(gpos + 1) {
                match l {
                    Line::Group(_) => break,
                    Line::Entry { .. } => at = i + 1,
                    Line::Raw(r) if !r.trim().is_empty() => at = i + 1,
                    Line::Raw(_) => {}
                }
            }
            self.lines.insert(at, entry);
        } else {
            if self.lines.last().is_some_and(|l| !matches!(l, Line::Raw(r) if r.trim().is_empty())) {
                self.lines.push(Line::Raw(String::new()));
            }
            self.lines.push(Line::Group(group.into()));
            self.lines.push(entry);
        }
    }

    /// Make `app_id` the default for `mime`: the only entry of `[Default Applications]`, the
    /// first of `[Added Associations]`, and absent from `[Removed Associations]`.
    pub fn set_default(&mut self, mime: &str, app_id: &str) {
        self.set(DEFAULT_GROUP, mime, &[app_id.to_string()]);
        self.add_association(mime, app_id);
    }

    /// Put `app_id` first in `[Added Associations]` and drop it from `[Removed Associations]`.
    pub fn add_association(&mut self, mime: &str, app_id: &str) {
        let mut added = self.get(ADDED_GROUP, mime).unwrap_or_default();
        added.retain(|i| i != app_id);
        added.insert(0, app_id.to_string());
        self.set(ADDED_GROUP, mime, &added);
        let mut removed = self.get(REMOVED_GROUP, mime).unwrap_or_default();
        removed.retain(|i| i != app_id);
        self.set(REMOVED_GROUP, mime, &removed);
    }

    /// Drop `app_id` from the defaults and added associations and list it under
    /// `[Removed Associations]`.
    pub fn remove_association(&mut self, mime: &str, app_id: &str) {
        for g in [DEFAULT_GROUP, ADDED_GROUP] {
            if let Some(mut l) = self.get(g, mime) {
                l.retain(|i| i != app_id);
                self.set(g, mime, &l);
            }
        }
        let mut removed = self.get(REMOVED_GROUP, mime).unwrap_or_default();
        if !removed.iter().any(|i| i == app_id) {
            removed.push(app_id.to_string());
        }
        self.set(REMOVED_GROUP, mime, &removed);
    }

    /// Remove only the `[Default Applications]` entry for `mime`.
    pub fn clear_default(&mut self, mime: &str) {
        self.set(DEFAULT_GROUP, mime, &[]);
    }

    pub fn to_text(&self) -> String {
        let mut s = String::new();
        for l in &self.lines {
            match l {
                Line::Raw(r) => s.push_str(r),
                Line::Group(g) => {
                    s.push('[');
                    s.push_str(g);
                    s.push(']');
                }
                Line::Entry { key, value, .. } => {
                    s.push_str(key);
                    s.push('=');
                    s.push_str(value);
                }
            }
            s.push('\n');
        }
        s
    }
}

/// Read `path` (missing is fine), apply `f`, and write the result back atomically if it changed.
/// Blocking I/O.
pub fn edit_file(path: &Path, f: impl FnOnce(&mut MimeAppsEditor)) -> std::io::Result<()> {
    let old = match std::fs::read(path) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let mut ed = MimeAppsEditor::parse(&old);
    f(&mut ed);
    let new = ed.to_text();
    if new != old {
        crate::xdg::atomic_write(path, new.as_bytes(), 0o644)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(path: &str, text: &str) -> MimeAppsList {
        MimeAppsList::parse(Path::new(path), text)
    }

    #[test]
    fn locations_in_spec_order() {
        let t = tempfile::tempdir().unwrap();
        let mut x = XdgDirs::rooted_at(t.path());
        x.current_desktops = vec!["GNOME".into(), "ubuntu".into()];
        let locs = mimeapps_locations(&x);
        let r = |p: &str| t.path().join(p);
        assert_eq!(
            &locs[..6],
            &[
                r("config/gnome-mimeapps.list"),
                r("config/ubuntu-mimeapps.list"),
                r("config/mimeapps.list"),
                r("sysconfig/gnome-mimeapps.list"),
                r("sysconfig/ubuntu-mimeapps.list"),
                r("sysconfig/mimeapps.list"),
            ]
        );
        assert_eq!(locs[6], r("data/applications/gnome-mimeapps.list"));
        assert_eq!(locs.last().unwrap(), &r("sysdata/applications/defaults.list"));
    }

    #[test]
    fn precedence() {
        let a = Associations::from_lists(vec![
            list("/desk", "[Default Applications]\ntext/plain=missing.desktop;kate.desktop;\n"),
            list("/user", "[Default Applications]\ntext/plain=gedit.desktop\nimage/png=eog.desktop;\n[Removed Associations]\nimage/png=gimp.desktop;\n[Added Associations]\nimage/png=krita.desktop;gimp.desktop;\n"),
            list("/sys", "[Default Applications]\nimage/png=gimp.desktop;eog.desktop\n[Added Associations]\nimage/png=gimp.desktop;darktable.desktop;\n[Removed Associations]\nimage/png=krita.desktop\n"),
        ]);
        assert_eq!(a.default_candidates("text/plain"), vec!["missing.desktop", "kate.desktop", "gedit.desktop"]);
        // gimp is removed by a higher file, so the system default falls through to eog.
        assert_eq!(a.default_candidates("image/png"), vec!["eog.desktop"]);
        // krita added above the file that removes it: kept; gimp removed in the same file: dropped.
        assert_eq!(a.added("image/png"), vec!["krita.desktop", "darktable.desktop"]);
        assert!(a.removed("image/png").contains("gimp.desktop"));
        assert!(a.default_candidates("video/mp4").is_empty());
    }

    #[test]
    fn editor_preserves_content() {
        let text = "# my comment\n[Default Applications]\ntext/plain=gedit.desktop;\nimage/png=eog.desktop;\n\n[Added Associations]\ntext/plain=kate.desktop;gedit.desktop;\n\n[Removed Associations]\ntext/plain=org.kde.kwrite.desktop;\n\n[X-Custom]\nfoo=bar\n";
        let mut ed = MimeAppsEditor::parse(text);
        ed.set_default("text/plain", "org.kde.kwrite.desktop");
        let out = ed.to_text();
        assert!(out.starts_with("# my comment\n[Default Applications]\ntext/plain=org.kde.kwrite.desktop;\nimage/png=eog.desktop;\n"));
        assert!(out.contains("[Added Associations]\ntext/plain=org.kde.kwrite.desktop;kate.desktop;gedit.desktop;\n"));
        assert!(!out.contains("text/plain=org.kde.kwrite.desktop;\n\n[X-Custom]"));
        assert!(out.contains("[X-Custom]\nfoo=bar\n"));
        let parsed = list("/x", &out);
        assert!(!parsed.removed.contains_key("text/plain"));

        let mut ed = MimeAppsEditor::parse("");
        ed.set_default("video/mp4", "mpv.desktop");
        assert_eq!(ed.to_text(), "[Default Applications]\nvideo/mp4=mpv.desktop;\n\n[Added Associations]\nvideo/mp4=mpv.desktop;\n");

        let mut ed = MimeAppsEditor::parse("[Default Applications]\nvideo/mp4=mpv.desktop;\n");
        ed.remove_association("video/mp4", "mpv.desktop");
        let p = list("/x", &ed.to_text());
        assert!(p.defaults.is_empty());
        assert_eq!(p.removed["video/mp4"], vec!["mpv.desktop"]);
    }

    #[test]
    fn edit_file_atomic() {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().join("cfg/mimeapps.list");
        edit_file(&p, |e| e.set_default("text/plain", "a.desktop")).unwrap();
        edit_file(&p, |e| e.set_default("image/png", "b.desktop")).unwrap();
        let l = MimeAppsList::load(&p).unwrap();
        assert_eq!(l.defaults["text/plain"], vec!["a.desktop"]);
        assert_eq!(l.defaults["image/png"], vec!["b.desktop"]);
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1);
    }
}
