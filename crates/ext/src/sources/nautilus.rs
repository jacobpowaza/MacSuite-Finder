//! Nautilus scripts: every executable file below `$XDG_DATA_HOME/nautilus/scripts`, subfolders
//! as submenus.

use std::path::Path;

use super::{Scan, is_executable, sorted_entries};
use crate::conditions::{Conditions, Kinds};
use crate::model::{Action, Exec, Icon, Problem, Source};

const MAX_DEPTH: usize = 8;

pub(crate) fn scan(root: &Path) -> Scan {
    let mut s = Scan { watch: vec![root.to_path_buf()], ..Default::default() };
    let mut seen = std::collections::HashSet::new();
    walk(root, root, &mut Vec::new(), &mut s, &mut seen);
    s
}

fn walk(root: &Path, dir: &Path, submenu: &mut Vec<String>, s: &mut Scan, seen: &mut std::collections::HashSet<(u64, u64)>) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(m) = std::fs::metadata(dir)
        && !seen.insert((m.dev(), m.ino())) {
            s.problems.push(Problem::new(Source::Nautilus, dir, None, "The folder links back to a folder already listed."));
            return;
        }
    for e in sorted_entries(dir) {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        let Ok(m) = std::fs::metadata(&path) else {
            s.problems.push(Problem::new(Source::Nautilus, &path, None, "The item can’t be read (broken link or no permission)."));
            continue;
        };
        if m.is_dir() {
            if submenu.len() >= MAX_DEPTH {
                s.problems.push(Problem::new(Source::Nautilus, &path, None, "Folders are nested too deeply."));
                continue;
            }
            s.watch.push(path.clone());
            submenu.push(name);
            walk(root, &path, submenu, s, seen);
            submenu.pop();
        } else if m.is_file() {
            // Watched even when not executable, so `chmod +x` is noticed (it changes ctime).
            s.watch.push(path.clone());
            if !is_executable(&m) {
                log::debug!("quick actions: {} is not executable; Nautilus ignores it too", path.display());
                continue;
            }
            let rel = path.strip_prefix(root).unwrap_or(&path).to_string_lossy().into_owned();
            s.actions.push(Action {
                id: format!("nautilus:{rel}"),
                name,
                description: String::new(),
                icon: Icon::None,
                source: Source::Nautilus,
                submenu: submenu.clone(),
                show_in_menu: false,
                conditions: Conditions { kinds: Kinds::ALL, ..Default::default() },
                exec: Exec::NautilusScript(path.clone()),
                terminal: false,
                enabled: true,
                origin: Some(path),
            });
        }
    }
}
