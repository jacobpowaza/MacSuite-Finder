//! Thunar custom actions: `$XDG_CONFIG_HOME/Thunar/uca.xml`.

use std::path::Path;

use super::Scan;
use crate::conditions::{Conditions, FileClasses, Kinds};
use crate::model::{Action, Exec, Icon, Problem, Source};
use crate::template::{CommandTemplate, Cwd, Syntax};

const XML_NS: &str = "http://www.w3.org/XML/1998/namespace";

pub(crate) fn scan(file: &Path, locales: &[String]) -> Scan {
    let mut s = Scan { watch: vec![file.parent().unwrap_or(file).to_path_buf(), file.to_path_buf()], ..Default::default() };
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return s,
        Err(e) => {
            s.problems.push(Problem::new(Source::Thunar, file, None, format!("uca.xml can’t be read: {e}.")));
            return s;
        }
    };
    let doc = match roxmltree::Document::parse(&text) {
        Ok(d) => d,
        Err(e) => {
            s.problems.push(Problem::new(Source::Thunar, file, None, format!("uca.xml isn’t valid XML: {e}.")));
            return s;
        }
    };
    let root = doc.root_element();
    if root.tag_name().name() != "actions" {
        s.problems.push(Problem::new(Source::Thunar, file, None, "uca.xml has no <actions> element."));
        return s;
    }
    let mut seen = std::collections::HashSet::new();
    for (n, node) in root.children().filter(|c| c.is_element() && c.tag_name().name() == "action").enumerate() {
        let text_of = |tag: &str| node.children().find(|c| c.is_element() && c.tag_name().name() == tag && c.attribute((XML_NS, "lang")).is_none()).map(|c| c.text().unwrap_or("").trim().to_string());
        let has = |tag: &str| node.children().any(|c| c.is_element() && c.tag_name().name() == tag);
        let localized = |tag: &str| {
            locales
                .iter()
                .find_map(|l| node.children().find(|c| c.is_element() && c.tag_name().name() == tag && c.attribute((XML_NS, "lang")) == Some(l.as_str())).map(|c| c.text().unwrap_or("").trim().to_string()))
                .filter(|s| !s.is_empty())
                .or_else(|| text_of(tag))
                .unwrap_or_default()
        };
        let name = localized("name");
        let label = if name.is_empty() { format!("action #{}", n + 1) } else { name.clone() };
        match action(&node, &name, &localized("description"), &text_of, &has) {
            Ok(mut a) => {
                let uid = text_of("unique-id").filter(|u| !u.is_empty()).unwrap_or_else(|| format!("#{}", n + 1));
                a.id = if seen.insert(uid.clone()) { format!("thunar:{uid}") } else { format!("thunar:{uid}#{}", n + 1) };
                a.origin = Some(file.to_path_buf());
                s.actions.push(a);
            }
            Err(r) => s.problems.push(Problem::new(Source::Thunar, file, Some(&label), r)),
        }
    }
    s
}

/// Thunar's `<range>`: "N", "N-M", "N-*", "*".
fn parse_range(r: &str) -> Result<(usize, Option<usize>), String> {
    let bad = || format!("The range “{r}” isn’t valid.");
    let num = |s: &str| -> Result<Option<usize>, String> {
        let s = s.trim();
        if s == "*" || s.is_empty() { Ok(None) } else { s.parse().map(Some).map_err(|_| bad()) }
    };
    match r.split_once('-') {
        Some((a, b)) => Ok((num(a)?.unwrap_or(0), num(b)?)),
        None => {
            let n = num(r)?;
            Ok((n.unwrap_or(0), n))
        }
    }
}

fn action(_node: &roxmltree::Node, name: &str, description: &str, text_of: &dyn Fn(&str) -> Option<String>, has: &dyn Fn(&str) -> bool) -> Result<Action, String> {
    if name.is_empty() {
        return Err("The action has no name.".into());
    }
    let command = text_of("command").unwrap_or_default();
    let mut t = CommandTemplate::command_line(&command, Syntax::Thunar, Cwd::ParentOfFirst)?;
    t.caption = name.to_string();
    let classes = FileClasses { audio: has("audio-files"), image: has("image-files"), text: has("text-files"), video: has("video-files"), other: has("other-files") };
    let any_file = classes.audio || classes.image || classes.text || classes.video || classes.other;
    let dirs = has("directories");
    if !any_file && !dirs {
        return Err("The action doesn’t appear for any file type (no file-type boxes are checked).".into());
    }
    let patterns: Vec<String> = text_of("patterns").unwrap_or_else(|| "*".into()).split(';').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();
    // Thunar offers actions without a list code (%F %D %N %U) for one item only.
    let multiple = ["%F", "%D", "%N", "%U"].iter().any(|c| command.contains(c));
    let (mut min, mut max) = match text_of("range").filter(|r| !r.is_empty()) {
        Some(r) => parse_range(&r)?,
        None => (0, None),
    };
    if !multiple {
        max = Some(max.map_or(1, |m| m.min(1)));
        min = min.min(1);
    }
    let conditions = Conditions { kinds: Kinds { files: any_file, folders: dirs, background: dirs }, file_classes: Some(classes), name_globs: patterns, match_case: false, min_count: min, max_count: max, ..Default::default() }.compile()?;
    let submenu = text_of("submenu").unwrap_or_default().split('/').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect();
    Ok(Action {
        id: String::new(),
        name: name.to_string(),
        description: description.to_string(),
        icon: Icon::from_theme_or_path(&text_of("icon").unwrap_or_default()),
        source: Source::Thunar,
        submenu,
        show_in_menu: false,
        conditions,
        exec: Exec::Command(t),
        terminal: false,
        enabled: true,
        origin: None,
    })
}
