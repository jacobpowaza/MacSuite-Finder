//! Parser for the "desktop entry" key file format shared by `.desktop` files, `index.theme`,
//! `.thumbnailer` files and `mimeapps.list` (Desktop Entry Specification, "Basic format of the
//! file" and "Possible value types").

use std::collections::HashMap;

/// The user's message locale, expanded into the lookup order the specification requires:
/// `lang_COUNTRY@MODIFIER`, `lang_COUNTRY`, `lang@MODIFIER`, `lang`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Locale {
    /// Candidate locale suffixes, most specific first (no `C`/`POSIX`).
    pub candidates: Vec<String>,
}

impl Locale {
    /// From `LC_ALL`, `LC_MESSAGES` or `LANG` (the first that is set and non-empty).
    pub fn from_env() -> Locale {
        let v = ["LC_ALL", "LC_MESSAGES", "LANG"].iter().filter_map(|k| std::env::var(k).ok()).find(|v| !v.is_empty()).unwrap_or_default();
        Locale::parse(&v)
    }

    /// Expand a POSIX locale name such as `sr_RS.UTF-8@latin`.
    pub fn parse(name: &str) -> Locale {
        if name.is_empty() || name == "C" || name == "POSIX" || name.starts_with("C.") {
            return Locale::default();
        }
        let (rest, modifier) = match name.split_once('@') {
            Some((r, m)) => (r, Some(m)),
            None => (name, None),
        };
        let rest = rest.split('.').next().unwrap_or(rest);
        let (lang, country) = match rest.split_once('_') {
            Some((l, c)) => (l, Some(c)),
            None => (rest, None),
        };
        let mut c = Vec::new();
        if let (Some(co), Some(m)) = (country, modifier) {
            c.push(format!("{lang}_{co}@{m}"));
        }
        if let Some(co) = country {
            c.push(format!("{lang}_{co}"));
        }
        if let Some(m) = modifier {
            c.push(format!("{lang}@{m}"));
        }
        if !lang.is_empty() {
            c.push(lang.to_string());
        }
        Locale { candidates: c }
    }
}

/// One `[Group]` of a key file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    /// `key` or `key[locale]` -> raw (still escaped) value. Later duplicates win, as in GLib.
    entries: HashMap<String, String>,
    /// Keys in file order (first occurrence).
    order: Vec<String>,
}

impl Group {
    fn insert(&mut self, key: String, value: String) {
        if !self.entries.contains_key(&key) {
            self.order.push(key.clone());
        }
        self.entries.insert(key, value);
    }

    /// Keys (including `[locale]` suffixes) in file order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.order.iter().map(|s| s.as_str())
    }

    /// The raw, unescaped-not-yet value of `key`.
    pub fn raw(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(|s| s.as_str())
    }

    /// A `string` value with escapes (`\s \n \t \r \\`) resolved.
    pub fn string(&self, key: &str) -> Option<String> {
        self.raw(key).map(unescape)
    }

    /// A `localestring` value: the best match for `locale`, else the untranslated value.
    pub fn locale_string(&self, key: &str, locale: &Locale) -> Option<String> {
        for c in &locale.candidates {
            if let Some(v) = self.raw(&format!("{key}[{c}]")) {
                return Some(unescape(v));
            }
        }
        self.string(key)
    }

    /// A `boolean` value (`true`/`false`; GLib also accepts `1`/`0`).
    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.raw(key)?.trim() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    /// `bool(key)` defaulting to `false`.
    pub fn flag(&self, key: &str) -> bool {
        self.bool(key).unwrap_or(false)
    }

    /// An integer value.
    pub fn int(&self, key: &str) -> Option<i64> {
        self.raw(key)?.trim().parse().ok()
    }

    /// A list of strings separated by `;`, with `\;` escapes.
    pub fn list(&self, key: &str) -> Vec<String> {
        self.raw(key).map(|v| split_list(v, ';')).unwrap_or_default()
    }

    /// A comma separated list (`index.theme`'s `Directories`, `Inherits`).
    pub fn comma_list(&self, key: &str) -> Vec<String> {
        self.raw(key).map(|v| split_list(v, ',')).unwrap_or_default()
    }

    /// A localized list (`Keywords[de]=...`).
    pub fn locale_list(&self, key: &str, locale: &Locale) -> Vec<String> {
        for c in &locale.candidates {
            if let Some(v) = self.raw(&format!("{key}[{c}]")) {
                return split_list(v, ';');
            }
        }
        self.list(key)
    }
}

/// A parsed key file. Groups with the same name are merged.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyFile {
    groups: Vec<Group>,
}

impl KeyFile {
    /// Parse leniently: malformed lines are skipped rather than failing the whole file, which is
    /// what desktop environments do in practice.
    pub fn parse(text: &str) -> KeyFile {
        let mut kf = KeyFile::default();
        let mut cur: Option<usize> = None;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        for line in text.lines() {
            let line = line.trim_start();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(rest) = line.strip_prefix('[') {
                let Some(end) = rest.rfind(']') else {
                    cur = None;
                    continue;
                };
                let name = &rest[..end];
                cur = Some(match kf.groups.iter().position(|g| g.name == name) {
                    Some(i) => i,
                    None => {
                        kf.groups.push(Group { name: name.to_string(), ..Group::default() });
                        kf.groups.len() - 1
                    }
                });
                continue;
            }
            let (Some(gi), Some((k, v))) = (cur, line.split_once('=')) else { continue };
            let key = k.trim_end();
            if key.is_empty() {
                continue;
            }
            kf.groups[gi].insert(key.to_string(), v.trim_start().to_string());
        }
        kf
    }

    /// Read and parse a file (blocking I/O).
    pub fn load(path: &std::path::Path) -> std::io::Result<KeyFile> {
        let bytes = std::fs::read(path)?;
        Ok(KeyFile::parse(&String::from_utf8_lossy(&bytes)))
    }

    pub fn group(&self, name: &str) -> Option<&Group> {
        self.groups.iter().find(|g| g.name == name)
    }

    pub fn groups(&self) -> impl Iterator<Item = &Group> {
        self.groups.iter()
    }
}

/// Resolve `\s \n \t \r \\` escapes. Unknown escapes are kept literally (including the
/// backslash) so that list splitting can still see `\;`.
pub fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// Escape a value for writing (inverse of [`unescape`] for `string` values).
pub fn escape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    for (i, c) in v.chars().enumerate() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            ' ' if i == 0 => out.push_str("\\s"),
            c => out.push(c),
        }
    }
    out
}

/// Split a list value on `sep`, honouring `\<sep>` escapes and resolving the other escapes in
/// each element. Empty elements are dropped.
pub fn split_list(v: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut it = v.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some(n) if n == sep => cur.push(n),
                Some(n) => {
                    cur.push('\\');
                    cur.push(n);
                }
                None => cur.push('\\'),
            }
        } else if c == sep {
            let item = unescape(cur.trim());
            if !item.is_empty() {
                out.push(item);
            }
            cur.clear();
        } else {
            cur.push(c);
        }
    }
    let item = unescape(cur.trim());
    if !item.is_empty() {
        out.push(item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_candidates() {
        assert_eq!(Locale::parse("sr_RS.UTF-8@latin").candidates, vec!["sr_RS@latin", "sr_RS", "sr@latin", "sr"]);
        assert_eq!(Locale::parse("de_DE.UTF-8").candidates, vec!["de_DE", "de"]);
        assert_eq!(Locale::parse("pl").candidates, vec!["pl"]);
        assert!(Locale::parse("C.UTF-8").candidates.is_empty());
        assert!(Locale::parse("POSIX").candidates.is_empty());
    }

    #[test]
    fn parse_groups_and_values() {
        let kf = KeyFile::parse(
            "\u{feff}# comment\n[Desktop Entry]\nName=Files\nName[de]=Dateien\nName[sr@latin]=Datoteke\n\
             Exec = nautilus --new-window %U\nTerminal=false\nMimeType=inode/directory;application/x-gnome-saved-search;\n\
             Keywords=folder\\;s;manager;\nComment=Line\\none\\sx\n\n[Desktop Action new]\nName=New\n[Desktop Entry]\nIcon=x\n",
        );
        let g = kf.group("Desktop Entry").unwrap();
        assert_eq!(g.string("Exec").unwrap(), "nautilus --new-window %U");
        assert_eq!(g.locale_string("Name", &Locale::parse("de_AT.UTF-8")).unwrap(), "Dateien");
        assert_eq!(g.locale_string("Name", &Locale::parse("sr_RS@latin")).unwrap(), "Datoteke");
        assert_eq!(g.locale_string("Name", &Locale::parse("fr_FR")).unwrap(), "Files");
        assert_eq!(g.bool("Terminal"), Some(false));
        assert_eq!(g.list("MimeType"), vec!["inode/directory", "application/x-gnome-saved-search"]);
        assert_eq!(g.list("Keywords"), vec!["folder;s", "manager"]);
        assert_eq!(g.string("Comment").unwrap(), "Line\none x");
        // Merged duplicate group.
        assert_eq!(g.string("Icon").unwrap(), "x");
        assert_eq!(kf.group("Desktop Action new").unwrap().string("Name").unwrap(), "New");
    }

    #[test]
    fn escape_roundtrip() {
        for s in ["plain", " leading", "a\\b", "multi\nline\ttab"] {
            assert_eq!(unescape(&escape(s)), s);
        }
        assert_eq!(split_list("a,b\\,c,,d", ','), vec!["a", "b,c", "d"]);
    }
}
