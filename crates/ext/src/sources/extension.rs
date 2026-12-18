//! Own extensions: `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/extension.toml`. The schema is
//! documented in `README.md`.

use std::path::{Component, Path};

use serde::Deserialize;

use super::{ExtensionInfo, Scan, is_executable, sorted_entries};
use crate::conditions::{Conditions, Kinds};
use crate::model::{Action, Exec, Icon, Problem, Source};
use crate::template::{CommandTemplate, Cwd};

/// The newest `schema` this version understands.
pub const SCHEMA: i64 = 1;

#[derive(Deserialize)]
#[serde(untagged)]
enum Submenu {
    Path(String),
    Parts(Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActionDoc {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    icon: String,
    submenu: Option<Submenu>,
    #[serde(default)]
    show_in_menu: bool,
    #[serde(default)]
    terminal: bool,
    exec: Option<Vec<String>>,
    script: Option<String>,
    args: Option<Vec<String>>,
    #[serde(default)]
    when: WhenDoc,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct WhenDoc {
    kinds: Option<Vec<String>>,
    mime: Vec<String>,
    exclude_mime: Vec<String>,
    name: Vec<String>,
    path: Vec<String>,
    match_case: bool,
    min_count: Option<usize>,
    max_count: Option<usize>,
    git: Option<bool>,
    remote: Option<bool>,
    removable: Option<bool>,
    test: Option<Vec<String>>,
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

pub(crate) fn scan(root: &Path) -> Scan {
    let mut s = Scan { watch: vec![root.to_path_buf()], ..Default::default() };
    for e in sorted_entries(root) {
        let dir = e.path();
        if !dir.is_dir() {
            continue;
        }
        let file = dir.join("extension.toml");
        s.watch.push(dir.clone());
        s.watch.push(file.clone());
        let id = e.file_name().to_string_lossy().into_owned();
        load(&id, &dir, &file, &mut s);
    }
    s
}

fn load(id: &str, dir: &Path, file: &Path, s: &mut Scan) {
    let src = Source::Extension(id.to_string());
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            s.problems.push(Problem::new(src, file, None, "The extension has no extension.toml."));
            return;
        }
        Err(e) => {
            s.problems.push(Problem::new(src, file, None, format!("extension.toml can’t be read: {e}.")));
            return;
        }
    };
    let mut table: toml::Table = match toml::from_str(&text) {
        Ok(t) => t,
        Err(e) => {
            s.problems.push(Problem::new(src, file, None, format!("extension.toml isn’t valid TOML: {}", e.to_string().trim())));
            return;
        }
    };
    let schema = table.get("schema").and_then(|v| v.as_integer()).unwrap_or(1);
    if schema > SCHEMA {
        s.problems.push(Problem::new(src, file, None, format!("The extension needs a newer version of the app (schema {schema}; this version reads schema {SCHEMA}).")));
        return;
    }
    let str_of = |t: &toml::Table, k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default().to_string();
    let info = ExtensionInfo { id: id.to_string(), name: Some(str_of(&table, "name")).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string()), description: str_of(&table, "description"), version: str_of(&table, "version"), dir: dir.to_path_buf() };
    for k in table.keys() {
        if !["schema", "name", "description", "version", "action"].contains(&k.as_str()) {
            log::warn!("quick actions: {}: unknown key “{k}” ignored", file.display());
        }
    }
    let actions = match table.remove("action") {
        Some(toml::Value::Array(a)) => a,
        Some(_) => {
            s.problems.push(Problem::new(src, file, None, "“action” must be an array of tables ([[action]])."));
            return;
        }
        None => Vec::new(),
    };
    if actions.is_empty() {
        s.problems.push(Problem::new(src.clone(), file, None, "The extension defines no actions."));
    }
    let mut ids = std::collections::HashSet::new();
    for (n, v) in actions.into_iter().enumerate() {
        let label = v.get("name").and_then(|n| n.as_str()).map(str::to_string).unwrap_or_else(|| format!("action #{}", n + 1));
        let doc: ActionDoc = match ActionDoc::deserialize(v) {
            Ok(d) => d,
            Err(e) => {
                s.problems.push(Problem::new(src.clone(), file, Some(&label), e.to_string().trim().to_string()));
                continue;
            }
        };
        if !valid_id(&doc.id) || !ids.insert(doc.id.clone()) {
            s.problems.push(Problem::new(src.clone(), file, Some(&label), format!("The id “{}” must be unique and use only letters, digits, “.”, “_” and “-”.", doc.id)));
            continue;
        }
        match action(id, dir, &doc, &mut s.watch) {
            Ok(mut a) => {
                a.origin = Some(file.to_path_buf());
                s.actions.push(a);
            }
            Err(r) => s.problems.push(Problem::new(src.clone(), file, Some(&label), r)),
        }
    }
    s.extensions.push(info);
}

fn action(ext: &str, dir: &Path, d: &ActionDoc, watch: &mut Vec<std::path::PathBuf>) -> Result<Action, String> {
    if d.name.trim().is_empty() {
        return Err("The action has no name.".into());
    }
    let template = match (&d.exec, &d.script) {
        (Some(_), Some(_)) => return Err("Use either “exec” or “script”, not both.".into()),
        (None, None) => return Err("The action needs “exec” or “script”.".into()),
        (Some(argv), None) => {
            if d.args.is_some() {
                return Err("“args” only goes with “script”.".into());
            }
            CommandTemplate::argv(argv, Cwd::Folder)?
        }
        (None, Some(script)) => {
            let rel = Path::new(script);
            if script.is_empty() || rel.is_absolute() || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
                return Err(format!("“script” must be a path inside the extension folder (got “{script}”)."));
            }
            let path = dir.join(rel);
            watch.push(path.clone());
            match std::fs::metadata(&path) {
                Err(_) => return Err(format!("The script “{script}” doesn’t exist.")),
                Ok(m) if !is_executable(&m) => return Err(format!("The script “{script}” isn’t executable (chmod +x).")),
                Ok(_) => {}
            }
            let mut argv = vec![path.to_string_lossy().into_owned()];
            if path.to_str().is_none() {
                return Err("The script’s path isn’t valid UTF-8.".into());
            }
            argv.extend(d.args.clone().unwrap_or_else(|| vec!["{files}".into()]));
            CommandTemplate::argv(&argv, Cwd::Folder)?
        }
    };
    let w = &d.when;
    let kinds = match &w.kinds {
        None => Kinds::ITEMS,
        Some(list) => {
            let mut k = Kinds { files: false, folders: false, background: false };
            for s in list {
                match s.as_str() {
                    "files" => k.files = true,
                    "folders" => k.folders = true,
                    "background" => k.background = true,
                    o => return Err(format!("Unknown kind “{o}” (use files, folders or background).")),
                }
            }
            k
        }
    };
    let test = match &w.test {
        Some(argv) => Some(CommandTemplate::argv(argv, Cwd::Folder).map_err(|e| format!("test: {e}"))?),
        None => None,
    };
    let conditions = Conditions {
        kinds,
        mime_types: w.mime.clone(),
        exclude_mime_types: w.exclude_mime.clone(),
        name_globs: w.name.clone(),
        path_globs: w.path.clone(),
        match_case: w.match_case,
        min_count: w.min_count.unwrap_or(0),
        max_count: w.max_count,
        in_git_repo: w.git,
        on_remote: w.remote,
        on_removable: w.removable,
        test,
        ..Default::default()
    }
    .compile()?;
    let submenu = match &d.submenu {
        None => Vec::new(),
        Some(Submenu::Path(p)) => p.split('/').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect(),
        Some(Submenu::Parts(v)) => v.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect(),
    };
    let mut template = template;
    template.caption = d.name.clone();
    Ok(Action {
        id: format!("ext:{ext}/{}", d.id),
        name: d.name.clone(),
        description: d.description.clone(),
        icon: Icon::from_spec(&d.icon, Some(dir)),
        source: Source::Extension(ext.to_string()),
        submenu,
        show_in_menu: d.show_in_menu,
        conditions,
        exec: Exec::Command(template),
        terminal: d.terminal,
        enabled: true,
        origin: None,
    })
}
