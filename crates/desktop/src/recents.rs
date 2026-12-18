//! Recently used files: `$XDG_DATA_HOME/recently-used.xbel`, as defined by the freedesktop
//! Desktop Bookmark Specification and shared with GTK, KDE and other applications.
//!
//! Every method reads and/or writes the file (blocking I/O, normally well under a millisecond
//! for typical sizes). Writes re-read the file immediately before modifying it, so entries added
//! by other applications in the meantime are kept, and replace it atomically. Unknown metadata
//! written by other applications is preserved verbatim.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use quick_xml::events::{BytesStart, Event};

use crate::error::{Error, ErrorKind, Result};
use crate::xdg::XdgDirs;

const FREEDESKTOP_OWNER: &str = "http://freedesktop.org";

/// An application that used a recent item (`<bookmark:application>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentApplication {
    pub name: String,
    /// Command line as stored (GTK writes e.g. `'gedit %u'`).
    pub exec: String,
    /// Last use, microseconds since the Unix epoch.
    pub modified: i64,
    pub count: u32,
}

/// One bookmark of the recently-used list.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecentItem {
    pub uri: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Microseconds since the Unix epoch.
    pub added: i64,
    pub modified: i64,
    pub visited: Option<i64>,
    pub mime_type: Option<String>,
    pub groups: Vec<String>,
    pub applications: Vec<RecentApplication>,
    pub private: bool,
    /// `<bookmark:icon href=… type=…>`.
    pub icon: Option<(String, Option<String>)>,
    /// `<metadata>` blocks of other owners and unknown elements, kept verbatim.
    pub extra_xml: Vec<String>,
}

impl RecentItem {
    /// Local path of the item, if it is a `file:` URI.
    pub fn path(&self) -> Option<PathBuf> {
        crate::uri::uri_to_path(&self.uri)
    }

    /// The most recent of `modified`, `visited` and every application's `modified`.
    pub fn last_used(&self) -> i64 {
        self.applications.iter().map(|a| a.modified).chain([self.modified, self.visited.unwrap_or(0)]).max().unwrap_or(0)
    }
}

/// Current time in microseconds since the Unix epoch.
pub fn now_micros() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Format microseconds since the epoch as ISO 8601 UTC with microseconds
/// (`2024-05-01T12:00:00.000000Z`), the form GLib writes.
pub fn format_timestamp(micros: i64) -> String {
    let secs = micros.div_euclid(1_000_000);
    let us = micros.rem_euclid(1_000_000);
    let (days, sod) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{us:06}Z", sod / 3600, sod % 3600 / 60, sod % 60)
}

/// Parse an ISO 8601 date-time (`YYYY-MM-DDTHH:MM:SS[.frac][Z|±HH[:MM]]`, no zone = UTC)
/// into microseconds since the epoch.
pub fn parse_timestamp(s: &str) -> Option<i64> {
    let s = s.trim();
    let num = |a: &str| a.parse::<i64>().ok();
    let (date, time) = s.split_once(['T', 't', ' '])?;
    let mut dp = date.splitn(3, '-');
    let (y, mo, d) = (num(dp.next()?)?, num(dp.next()?)?, num(dp.next()?)?);
    // Split off the zone designator.
    let (clock, offset_secs) = if let Some(c) = time.strip_suffix(['Z', 'z']) {
        (c, 0)
    } else if let Some(i) = time.rfind(['+', '-']).filter(|&i| i >= 8) {
        let (c, z) = time.split_at(i);
        let sign = if z.starts_with('-') { -1 } else { 1 };
        let z = z[1..].replace(':', "");
        let (hh, mm) = (num(z.get(..2)?)?, if z.len() >= 4 { num(&z[2..4])? } else { 0 });
        (c, sign * (hh * 3600 + mm * 60))
    } else {
        (time, 0)
    };
    let (hms, frac) = match clock.split_once(['.', ',']) {
        Some((a, f)) => (a, f),
        None => (clock, ""),
    };
    let mut tp = hms.splitn(3, ':');
    let (h, mi, sec) = (num(tp.next()?)?, num(tp.next()?)?, num(tp.next().unwrap_or("0"))?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 24 || mi > 59 || sec > 61 {
        return None;
    }
    let mut us = 0i64;
    for (i, c) in frac.chars().take(6).enumerate() {
        us += c.to_digit(10)? as i64 * 10i64.pow(5 - i as u32);
    }
    let secs = days_from_civil(y, mo, d) * 86400 + h * 3600 + mi * 60 + sec - offset_secs;
    Some(secs * 1_000_000 + us)
}

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c => o.push(c),
        }
    }
    o
}

fn local_name(raw: &[u8]) -> String {
    let s = String::from_utf8_lossy(raw);
    match s.rsplit_once(':') {
        Some((_, l)) => l.to_string(),
        None => s.into_owned(),
    }
}

fn attr(e: &BytesStart<'_>, name: &str) -> Option<String> {
    e.attributes().flatten().find(|a| a.key.as_ref() == name.as_bytes()).and_then(|a| quick_xml::escape::unescape(&String::from_utf8_lossy(&a.value)).ok().map(|v| v.into_owned()))
}

fn resolve_entity(name: &str) -> Option<String> {
    Some(match name {
        "amp" => "&".into(),
        "lt" => "<".into(),
        "gt" => ">".into(),
        "quot" => "\"".into(),
        "apos" => "'".into(),
        n if n.starts_with("#x") => char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?.to_string(),
        n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?.to_string(),
        _ => return None,
    })
}

fn parse_error(e: impl std::fmt::Display) -> Error {
    Error::new(ErrorKind::Parse, "The list of recent items is damaged.").with_detail(e.to_string())
}

/// Parse XBEL text.
pub fn parse_xbel(text: &str) -> Result<Vec<RecentItem>> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut items = Vec::new();
    let mut cur: Option<RecentItem> = None;
    // Element names (local) from the root to the current element.
    let mut stack: Vec<String> = Vec::new();
    let mut textbuf = String::new();
    loop {
        let before = reader.buffer_position() as usize;
        let ev = reader.read_event().map_err(parse_error)?;
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(ev, Event::Empty(_));
                let name = local_name(e.name().as_ref());
                let parent = stack.last().map(|s| s.as_str()).unwrap_or("");
                textbuf.clear();
                if name == "bookmark" && parent == "xbel" {
                    let mut it = RecentItem { uri: attr(e, "href").unwrap_or_default(), ..Default::default() };
                    it.added = attr(e, "added").and_then(|s| parse_timestamp(&s)).unwrap_or(0);
                    it.modified = attr(e, "modified").and_then(|s| parse_timestamp(&s)).unwrap_or(it.added);
                    it.visited = attr(e, "visited").and_then(|s| parse_timestamp(&s));
                    if empty {
                        items.push(it);
                    } else {
                        cur = Some(it);
                    }
                } else if let Some(it) = cur.as_mut() {
                    let in_fd_metadata = stack.len() >= 4 && stack[stack.len() - 1] == "metadata";
                    match (parent, name.as_str()) {
                        ("info", "metadata") if attr(e, "owner").as_deref() != Some(FREEDESKTOP_OWNER) => {
                            // Keep foreign metadata verbatim.
                            let end = if empty {
                                reader.buffer_position() as usize
                            } else {
                                reader.read_to_end(e.name()).map_err(parse_error)?;
                                reader.buffer_position() as usize
                            };
                            it.extra_xml.push(text[before..end].trim().to_string());
                            continue;
                        }
                        ("metadata", "mime-type") if in_fd_metadata => it.mime_type = attr(e, "type"),
                        ("metadata", "private") if in_fd_metadata => it.private = true,
                        ("metadata", "icon") if in_fd_metadata => {
                            if let Some(h) = attr(e, "href") {
                                it.icon = Some((h, attr(e, "type")));
                            }
                        }
                        ("applications", "application") => {
                            let modified = attr(e, "modified")
                                .and_then(|s| parse_timestamp(&s))
                                .or_else(|| attr(e, "timestamp").and_then(|s| s.trim().parse::<i64>().ok()).map(|s| s * 1_000_000))
                                .unwrap_or(it.modified);
                            it.applications.push(RecentApplication {
                                name: attr(e, "name").unwrap_or_default(),
                                exec: attr(e, "exec").unwrap_or_default(),
                                modified,
                                count: attr(e, "count").and_then(|c| c.trim().parse().ok()).unwrap_or(1),
                            });
                        }
                        _ => {}
                    }
                }
                if !empty {
                    stack.push(name);
                }
            }
            Event::Text(t) => {
                if let Ok(s) = t.decode() {
                    textbuf.push_str(&s);
                }
            }
            Event::CData(t) => textbuf.push_str(&String::from_utf8_lossy(&t.into_inner())),
            Event::GeneralRef(r) => {
                let name = String::from_utf8_lossy(&r.into_inner()).into_owned();
                if let Some(v) = resolve_entity(&name) {
                    textbuf.push_str(&v);
                }
            }
            Event::End(e) => {
                let name = local_name(e.name().as_ref());
                stack.pop();
                let parent = stack.last().map(|s| s.as_str()).unwrap_or("");
                if let Some(it) = cur.as_mut() {
                    match (parent, name.as_str()) {
                        ("bookmark", "title") => it.title = Some(textbuf.trim().to_string()),
                        ("bookmark", "desc") => it.description = Some(textbuf.trim().to_string()),
                        ("groups", "group") => {
                            let g = textbuf.trim().to_string();
                            if !g.is_empty() {
                                it.groups.push(g);
                            }
                        }
                        ("xbel", "bookmark") => items.extend(cur.take()),
                        _ => {}
                    }
                }
                textbuf.clear();
            }
            Event::Eof => break,
            _ => {}
        }
    }
    items.retain(|i| !i.uri.is_empty());
    Ok(items)
}

/// Serialize items as XBEL, in the layout GLib writes.
pub fn write_xbel(items: &[RecentItem]) -> String {
    let mut s = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<xbel version=\"1.0\"\n      xmlns:bookmark=\"http://www.freedesktop.org/standards/desktop-bookmarks\"\n      xmlns:mime=\"http://www.freedesktop.org/standards/shared-mime-info\"\n>\n",
    );
    for it in items {
        s.push_str(&format!("  <bookmark href=\"{}\" added=\"{}\" modified=\"{}\"", xml_escape(&it.uri), format_timestamp(it.added), format_timestamp(it.modified)));
        if let Some(v) = it.visited {
            s.push_str(&format!(" visited=\"{}\"", format_timestamp(v)));
        }
        s.push_str(">\n");
        if let Some(t) = &it.title {
            s.push_str(&format!("    <title>{}</title>\n", xml_escape(t)));
        }
        if let Some(d) = &it.description {
            s.push_str(&format!("    <desc>{}</desc>\n", xml_escape(d)));
        }
        s.push_str("    <info>\n      <metadata owner=\"http://freedesktop.org\">\n");
        if let Some(m) = &it.mime_type {
            s.push_str(&format!("        <mime:mime-type type=\"{}\"/>\n", xml_escape(m)));
        }
        if let Some((h, t)) = &it.icon {
            match t {
                Some(t) => s.push_str(&format!("        <bookmark:icon href=\"{}\" type=\"{}\"/>\n", xml_escape(h), xml_escape(t))),
                None => s.push_str(&format!("        <bookmark:icon href=\"{}\"/>\n", xml_escape(h))),
            }
        }
        if !it.groups.is_empty() {
            s.push_str("        <bookmark:groups>\n");
            for g in &it.groups {
                s.push_str(&format!("          <bookmark:group>{}</bookmark:group>\n", xml_escape(g)));
            }
            s.push_str("        </bookmark:groups>\n");
        }
        if !it.applications.is_empty() {
            s.push_str("        <bookmark:applications>\n");
            for a in &it.applications {
                s.push_str(&format!(
                    "          <bookmark:application name=\"{}\" exec=\"{}\" modified=\"{}\" count=\"{}\"/>\n",
                    xml_escape(&a.name),
                    xml_escape(&a.exec),
                    format_timestamp(a.modified),
                    a.count
                ));
            }
            s.push_str("        </bookmark:applications>\n");
        }
        if it.private {
            s.push_str("        <bookmark:private/>\n");
        }
        s.push_str("      </metadata>\n");
        for x in &it.extra_xml {
            s.push_str("      ");
            s.push_str(x);
            s.push('\n');
        }
        s.push_str("    </info>\n  </bookmark>\n");
    }
    s.push_str("</xbel>\n");
    s
}

/// Access to a recently-used list file.
#[derive(Debug, Clone)]
pub struct RecentFiles {
    path: PathBuf,
}

/// The application recorded when adding an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentApp<'a> {
    /// Application name, e.g. `macsuite-finder`.
    pub name: &'a str,
    /// Command line with a `%u`/`%f` placeholder, e.g. `'macsuite-finder %u'`.
    pub exec: &'a str,
}

impl RecentFiles {
    /// `$XDG_DATA_HOME/recently-used.xbel`.
    pub fn new(xdg: &XdgDirs) -> RecentFiles {
        RecentFiles { path: xdg.data_home.join("recently-used.xbel") }
    }

    /// A list stored at an explicit location.
    pub fn at(path: &Path) -> RecentFiles {
        RecentFiles { path: path.to_path_buf() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// All items in file order; a missing file is an empty list. Blocking I/O.
    pub fn load(&self) -> Result<Vec<RecentItem>> {
        match std::fs::read(&self.path) {
            Ok(b) => parse_xbel(&String::from_utf8_lossy(&b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(Error::io(&e, &self.path)),
        }
    }

    fn save(&self, items: &[RecentItem]) -> Result<()> {
        crate::xdg::atomic_write(&self.path, write_xbel(items).as_bytes(), 0o600).map_err(|e| Error::io(&e, &self.path))
    }

    /// Re-read, apply `f`, write back atomically if `f` returns true.
    fn modify(&self, f: impl FnOnce(&mut Vec<RecentItem>) -> bool) -> Result<()> {
        let mut items = self.load()?;
        if f(&mut items) { self.save(&items) } else { Ok(()) }
    }

    /// The most recently used local files that still exist, newest first, without private
    /// entries. Blocking I/O (parses the list and stats each candidate).
    pub fn recent_files(&self, limit: usize) -> Result<Vec<RecentItem>> {
        let mut items: Vec<RecentItem> = self.load()?.into_iter().filter(|i| !i.private).collect();
        items.sort_by_key(|i| std::cmp::Reverse(i.last_used()));
        Ok(items.into_iter().filter(|i| i.path().is_some_and(|p| p.symlink_metadata().is_ok())).take(limit).collect())
    }

    /// Record that `app` used a local file. Blocking I/O.
    pub fn add_file(&self, path: &Path, mime_type: &str, app: &RecentApp<'_>) -> Result<()> {
        self.add_uri(&crate::uri::path_to_uri(path), mime_type, app)
    }

    /// Record that `app` used `uri`: an existing entry is updated (its application count
    /// incremented), otherwise a new one is appended. Blocking I/O.
    pub fn add_uri(&self, uri: &str, mime_type: &str, app: &RecentApp<'_>) -> Result<()> {
        let now = now_micros();
        self.modify(|items| {
            let idx = match items.iter().position(|i| i.uri == uri) {
                Some(i) => i,
                None => {
                    items.push(RecentItem { uri: uri.to_string(), added: now, ..Default::default() });
                    items.len() - 1
                }
            };
            let it = &mut items[idx];
            it.modified = now;
            it.visited = Some(now);
            if !mime_type.is_empty() {
                it.mime_type = Some(mime_type.to_string());
            }
            match it.applications.iter_mut().find(|a| a.name == app.name) {
                Some(a) => {
                    a.count = a.count.saturating_add(1);
                    a.modified = now;
                    a.exec = app.exec.to_string();
                }
                None => it.applications.push(RecentApplication { name: app.name.into(), exec: app.exec.into(), modified: now, count: 1 }),
            }
            true
        })
    }

    /// Remove an entry. Returns whether it existed. Blocking I/O.
    pub fn remove(&self, uri: &str) -> Result<bool> {
        let mut found = false;
        self.modify(|items| {
            let n = items.len();
            items.retain(|i| i.uri != uri);
            found = items.len() != n;
            found
        })?;
        Ok(found)
    }

    /// Remove every entry ("Clear Menu"). Blocking I/O.
    pub fn clear(&self) -> Result<()> {
        self.modify(|items| {
            let changed = !items.is_empty();
            items.clear();
            changed
        })
    }

    /// Drop entries unused for more than `max_age_days` and keep at most `max_items` (newest).
    pub fn prune(&self, max_age_days: u32, max_items: usize) -> Result<()> {
        let cutoff = now_micros() - max_age_days as i64 * 86_400_000_000;
        self.modify(|items| {
            let n = items.len();
            items.retain(|i| i.last_used() >= cutoff);
            if items.len() > max_items {
                let mut order: Vec<(i64, usize)> = items.iter().enumerate().map(|(i, it)| (it.last_used(), i)).collect();
                order.sort_by_key(|&(t, _)| std::cmp::Reverse(t));
                let keep: std::collections::HashSet<usize> = order.into_iter().take(max_items).map(|(_, i)| i).collect();
                let mut i = 0;
                items.retain(|_| {
                    let k = keep.contains(&i);
                    i += 1;
                    k
                });
            }
            items.len() != n
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GTK_SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<xbel version="1.0"
      xmlns:bookmark="http://www.freedesktop.org/standards/desktop-bookmarks"
      xmlns:mime="http://www.freedesktop.org/standards/shared-mime-info"
>
  <bookmark href="file:///tmp/a%20b.txt" added="2024-01-02T03:04:05.123456Z" modified="2024-01-02T03:04:06Z" visited="2024-01-02T03:04:07.5Z">
    <title>A &amp; B</title>
    <info>
      <metadata owner="http://freedesktop.org">
        <mime:mime-type type="text/plain"/>
        <bookmark:groups>
          <bookmark:group>gedit</bookmark:group>
        </bookmark:groups>
        <bookmark:applications>
          <bookmark:application name="gedit" exec="&apos;gedit %u&apos;" modified="2024-01-02T03:04:06.000001Z" count="3"/>
          <bookmark:application name="old" exec="old %f" timestamp="1700000000" count="1"/>
        </bookmark:applications>
      </metadata>
      <metadata owner="http://www.kde.org">
        <kde:activities xmlns:kde="http://www.kde.org"><kde:activity>abc</kde:activity></kde:activities>
      </metadata>
    </info>
  </bookmark>
  <bookmark href="file:///tmp/private.txt" added="2024-01-02T00:00:00Z" modified="2024-01-02T00:00:00Z">
    <info><metadata owner="http://freedesktop.org"><bookmark:private/></metadata></info>
  </bookmark>
</xbel>
"#;

    #[test]
    fn timestamps() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_timestamp("2024-01-02T03:04:05.123456Z"), Some(1704164645123456));
        assert_eq!(parse_timestamp("2024-01-02T05:04:05+02:00"), Some(1704164645000000));
        assert_eq!(parse_timestamp("2024-01-01T22:04:05-0500"), Some(1704164645000000));
        assert_eq!(format_timestamp(1704164645123456), "2024-01-02T03:04:05.123456Z");
        assert_eq!(format_timestamp(951_782_400_000_000), "2000-02-29T00:00:00.000000Z");
        assert_eq!(parse_timestamp("garbage"), None);
        for t in [0i64, 1, 951_782_400_000_001, 4_102_444_800_999_999] {
            assert_eq!(parse_timestamp(&format_timestamp(t)), Some(t));
        }
    }

    #[test]
    fn parses_gtk_file() {
        let items = parse_xbel(GTK_SAMPLE).unwrap();
        assert_eq!(items.len(), 2);
        let a = &items[0];
        assert_eq!(a.uri, "file:///tmp/a%20b.txt");
        assert_eq!(a.path().unwrap(), PathBuf::from("/tmp/a b.txt"));
        assert_eq!(a.title.as_deref(), Some("A & B"));
        assert_eq!(a.mime_type.as_deref(), Some("text/plain"));
        assert_eq!(a.groups, vec!["gedit"]);
        assert_eq!(a.applications[0].exec, "'gedit %u'");
        assert_eq!(a.applications[0].count, 3);
        assert_eq!(a.applications[1].modified, 1_700_000_000_000_000);
        assert_eq!(a.visited, Some(1704164647500000));
        assert_eq!(a.extra_xml.len(), 1);
        assert!(a.extra_xml[0].starts_with("<metadata owner=\"http://www.kde.org\">"));
        assert!(items[1].private);
    }

    #[test]
    fn round_trip() {
        let items = parse_xbel(GTK_SAMPLE).unwrap();
        let text = write_xbel(&items);
        let again = parse_xbel(&text).unwrap();
        assert_eq!(items, again);
        assert!(text.contains("exec=\"&apos;gedit %u&apos;\""));
    }

    #[test]
    fn manager_merges_and_filters() {
        let t = tempfile::tempdir().unwrap();
        let x = XdgDirs::rooted_at(t.path());
        let rf = RecentFiles::new(&x);
        assert!(rf.recent_files(10).unwrap().is_empty());
        let f1 = t.path().join("one.txt");
        let f2 = t.path().join("two & three.txt");
        std::fs::write(&f1, "1").unwrap();
        std::fs::write(&f2, "2").unwrap();
        let app = RecentApp { name: "macsuite-finder", exec: "'macsuite-finder %u'" };
        rf.add_file(&f1, "text/plain", &app).unwrap();
        // Another program writes the file in between: its entry must survive our next write.
        let mut items = rf.load().unwrap();
        items.push(RecentItem { uri: "file:///nonexistent/other.txt".into(), added: 1, modified: 1, ..Default::default() });
        std::fs::write(rf.path(), write_xbel(&items)).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        rf.add_file(&f2, "text/plain", &app).unwrap();
        rf.add_file(&f1, "text/plain", &app).unwrap();
        let all = rf.load().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].applications[0].count, 2);
        let recent = rf.recent_files(10).unwrap();
        assert_eq!(recent.iter().map(|i| i.path().unwrap()).collect::<Vec<_>>(), vec![f1.clone(), f2.clone()]);
        assert_eq!(rf.recent_files(1).unwrap().len(), 1);
        assert!(rf.remove(&crate::uri::path_to_uri(&f1)).unwrap());
        assert!(!rf.remove("file:///nope").unwrap());
        rf.prune(30, 1).unwrap();
        assert_eq!(rf.load().unwrap().len(), 1);
        rf.clear().unwrap();
        assert!(rf.load().unwrap().is_empty());
        assert!(parse_xbel("<xbel><bookmark href='x'>").is_err() || parse_xbel("<xbel><bookmark href='x'>").unwrap().is_empty());
    }
}
