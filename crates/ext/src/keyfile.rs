//! A minimal Desktop Entry key-file reader (groups, `key[locale]=value`, string escapes and
//! `;`-separated lists), enough for service menus.

use std::collections::HashMap;

#[derive(Debug, Default)]
pub(crate) struct Group {
    pub name: String,
    entries: HashMap<String, String>,
}

impl Group {
    /// The raw value (escapes not yet processed).
    pub fn raw(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    /// A string value with `\s \n \t \r \\` unescaped (unknown escapes are kept verbatim).
    pub fn string(&self, key: &str) -> Option<String> {
        self.raw(key).map(unescape)
    }

    /// A localized string, trying `locales` in order.
    pub fn localized(&self, key: &str, locales: &[String]) -> Option<String> {
        locales.iter().find_map(|l| self.string(&format!("{key}[{l}]"))).or_else(|| self.string(key))
    }

    /// A `;`-separated list (`\;` escapes a separator), empty items dropped.
    pub fn list(&self, key: &str) -> Vec<String> {
        let Some(raw) = self.raw(key) else { return Vec::new() };
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut it = raw.chars();
        while let Some(c) = it.next() {
            match c {
                '\\' => match it.next() {
                    Some(';') => cur.push(';'),
                    Some(n) => {
                        cur.push('\\');
                        cur.push(n);
                    }
                    None => cur.push('\\'),
                },
                ';' => out.push(unescape(&std::mem::take(&mut cur))),
                c => cur.push(c),
            }
        }
        out.push(unescape(&cur));
        out.into_iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
    }

    pub fn bool(&self, key: &str) -> bool {
        self.raw(key).is_some_and(|v| v.trim() == "true")
    }
}

pub(crate) fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars();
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

/// Parse a key file. Lines outside a group and malformed lines are ignored; later duplicate keys
/// win.
pub(crate) fn parse(text: &str) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if let Some(end) = line.find(']') {
                groups.push(Group { name: line[1..end].to_string(), entries: HashMap::new() });
            }
            continue;
        }
        if let (Some(g), Some((k, v))) = (groups.last_mut(), line.split_once('=')) {
            g.entries.insert(k.trim().to_string(), v.trim_start().trim_end_matches(['\r']).to_string());
        }
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_groups_lists_and_locales() {
        let g = parse("# c\n[Desktop Entry]\nName=A\\sB\nName[de]=Ä\nMimeType=image/png;text/plain\\;x;;\nExec=sh -c \"echo \\\\\"hi\\\\\"\"\n[Desktop Action x]\nName=X\n");
        assert_eq!(g.len(), 2);
        assert_eq!(g[0].string("Name").unwrap(), "A B");
        assert_eq!(g[0].localized("Name", &["de_DE".into(), "de".into()]).unwrap(), "Ä");
        assert_eq!(g[0].list("MimeType"), vec!["image/png", "text/plain;x"]);
        assert_eq!(g[0].string("Exec").unwrap(), "sh -c \"echo \\\"hi\\\"\"");
        assert_eq!(g[1].name, "Desktop Action x");
    }
}
