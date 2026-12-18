//! Dolphin service menus: `kio/servicemenus/*.desktop` in `$XDG_DATA_HOME` and every
//! `$XDG_DATA_DIRS` entry. A file in an earlier folder hides a file with the same name in a later
//! one (the user's own folder comes first).

use std::path::{Path, PathBuf};

use super::{Scan, is_executable, sorted_entries};
use crate::conditions::{Conditions, Kinds};
use crate::keyfile;
use crate::model::{Action, Exec, Icon, Problem, Source};
use crate::template::{CommandTemplate, Cwd, Syntax};

pub(crate) fn scan(dirs: &[PathBuf], locales: &[String]) -> Scan {
    let mut s = Scan::default();
    let mut seen = std::collections::HashSet::new();
    for (k, dir) in dirs.iter().enumerate() {
        s.watch.push(dir.clone());
        for e in sorted_entries(dir) {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "desktop") {
                continue;
            }
            s.watch.push(path.clone());
            if !seen.insert(e.file_name()) {
                log::debug!("quick actions: {} is hidden by a file with the same name in an earlier folder", path.display());
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            // KIO only loads service menus from the user's own folder when they are executable.
            if k == 0 && !is_executable(&meta) {
                s.problems.push(Problem::new(Source::Dolphin, &path, None, "Service menus in your own folder must be executable, as in Dolphin (chmod +x)."));
                continue;
            }
            load(&path, locales, &mut s);
        }
    }
    s
}

fn in_path(prog: &str) -> bool {
    if prog.contains('/') {
        return std::fs::metadata(prog).is_ok_and(|m| is_executable(&m));
    }
    std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| std::fs::metadata(d.join(prog)).is_ok_and(|m| is_executable(&m))))
}

fn parse_count(g: &keyfile::Group, key: &str) -> Result<Option<usize>, String> {
    match g.string(key) {
        None => Ok(None),
        Some(v) => v.trim().parse().map(Some).map_err(|_| format!("{key} “{v}” isn’t a number.")),
    }
}

fn load(path: &Path, locales: &[String], s: &mut Scan) {
    let file_name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            s.problems.push(Problem::new(Source::Dolphin, path, None, format!("The file can’t be read: {e}.")));
            return;
        }
    };
    let groups = keyfile::parse(&text);
    let Some(entry) = groups.iter().find(|g| g.name == "Desktop Entry") else {
        s.problems.push(Problem::new(Source::Dolphin, path, None, "The file has no [Desktop Entry] group."));
        return;
    };
    let skip = |s: &mut Scan, r: String| s.problems.push(Problem::new(Source::Dolphin, path, None, r));
    if entry.string("Type").is_some_and(|t| t != "Service") {
        return skip(s, "The file isn’t a service menu (Type isn’t Service).".into());
    }
    let types: Vec<String> = entry.list("ServiceTypes").into_iter().chain(entry.list("X-KDE-ServiceTypes")).collect();
    if !types.is_empty() && !types.iter().any(|t| t == "KonqPopupMenu/Plugin") {
        return skip(s, "The service isn’t a context-menu plugin (KonqPopupMenu/Plugin).".into());
    }
    if entry.bool("Hidden") {
        return;
    }
    for key in ["X-KDE-ShowIfRunning", "X-KDE-ShowIfDBusCall"] {
        if entry.raw(key).is_some() {
            return skip(s, format!("{key} isn’t supported."));
        }
    }
    let protocols: Vec<String> = entry.list("X-KDE-Protocols").into_iter().chain(entry.list("X-KDE-Protocol")).collect();
    if !protocols.is_empty() && !protocols.iter().any(|p| p == "file" || p == "KIO::Local") {
        return skip(s, format!("Only local files are supported (X-KDE-Protocols={}).", protocols.join(",")));
    }
    if let Some(te) = entry.string("TryExec").filter(|t| !t.is_empty())
        && !in_path(&te) {
            return skip(s, format!("“{te}” (TryExec) isn’t installed."));
        }
    let mimes = entry.list("MimeType");
    if mimes.is_empty() {
        return skip(s, "The service menu has no MimeType.".into());
    }
    let (min, max) = match (parse_count(entry, "X-KDE-MinNumberOfUrls"), parse_count(entry, "X-KDE-MaxNumberOfUrls")) {
        (Ok(a), Ok(b)) => (a.unwrap_or(0), b),
        (Err(e), _) | (_, Err(e)) => return skip(s, e),
    };
    let required: Option<Vec<usize>> = match entry.raw("X-KDE-RequiredNumberOfUrls") {
        None => None,
        Some(_) => match entry.list("X-KDE-RequiredNumberOfUrls").iter().map(|v| v.parse::<usize>()).collect() {
            Ok(v) => Some(v),
            Err(_) => return skip(s, "X-KDE-RequiredNumberOfUrls isn’t a list of numbers.".into()),
        },
    };
    let conditions = match (Conditions { kinds: Kinds::ALL, mime_types: mimes, exclude_mime_types: entry.list("X-KDE-ExcludeMimeTypes"), min_count: min, max_count: max, counts: required, ..Default::default() }).compile() {
        Ok(c) => c,
        Err(e) => return skip(s, e),
    };
    let submenu: Vec<String> = entry.localized("X-KDE-Submenu", locales).map(|m| m.trim().to_string()).filter(|m| !m.is_empty()).into_iter().collect();
    let entry_icon = entry.string("Icon").unwrap_or_default();
    let ids = entry.list("Actions");
    if ids.is_empty() {
        return skip(s, "The service menu lists no Actions.".into());
    }
    for id in ids.into_iter().filter(|i| i != "_SEPARATOR_") {
        let Some(g) = groups.iter().find(|g| g.name == format!("Desktop Action {id}")) else {
            s.problems.push(Problem::new(Source::Dolphin, path, Some(&id), "The action has no [Desktop Action] group."));
            continue;
        };
        let name = g.localized("Name", locales).unwrap_or_default();
        let label = if name.is_empty() { id.clone() } else { name.clone() };
        if g.bool("NoDisplay") || g.bool("Hidden") {
            continue;
        }
        if name.trim().is_empty() {
            s.problems.push(Problem::new(Source::Dolphin, path, Some(&label), "The action has no Name."));
            continue;
        }
        let exec = g.string("Exec").unwrap_or_default();
        let mut t = match CommandTemplate::command_line(&exec, Syntax::Desktop, Cwd::Folder) {
            Ok(t) => t,
            Err(e) => {
                s.problems.push(Problem::new(Source::Dolphin, path, Some(&label), e));
                continue;
            }
        };
        let icon = g.string("Icon").filter(|i| !i.is_empty()).unwrap_or_else(|| entry_icon.clone());
        t.icon = Some(icon.clone()).filter(|i| !i.is_empty());
        t.caption = name.clone();
        t.desktop_file = Some(path.to_path_buf());
        s.actions.push(Action {
            id: format!("dolphin:{file_name}#{id}"),
            name,
            description: String::new(),
            icon: Icon::from_theme_or_path(&icon),
            source: Source::Dolphin,
            submenu: submenu.clone(),
            show_in_menu: false,
            conditions: conditions.clone(),
            exec: Exec::Command(t),
            terminal: g.bool("Terminal"),
            enabled: true,
            origin: Some(path.to_path_buf()),
        });
    }
}
