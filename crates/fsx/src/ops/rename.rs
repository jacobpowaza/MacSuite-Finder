//! Finder's "Rename N Items…": Replace Text, Add Text, Format, and Regular Expression.
//!
//! The sheet works in two steps:
//!
//! 1. [`RenameBatch`] holds the items and the names already used in their folders. Build it
//!    with [`RenameBatch::load`] (blocking: stats the items and lists their folders — call it on a
//!    worker or once when the sheet opens) or, without any I/O, from entries the UI already has
//!    ([`RenameBatch::new`] + [`RenameBatch::with_names_in`]).
//! 2. [`preview`] turns a [`RenameSpec`] into one [`PreviewRow`] per item: old and new name, the
//!    changed byte ranges of the new name (for the accent highlight) and a [`RenameProblem`] when
//!    the new name can't be used. It does no I/O and is cheap enough to run on every keystroke
//!    (see the README for numbers).
//!
//! Applying is one engine job, [`JobSpec::RenameItems`](super::JobSpec::RenameItems), which
//! recomputes the plan against the file system, refuses to run while any problem exists, and
//! renames with `RENAME_NOREPLACE` only. Swaps and cycles (`a → b`, `b → a`) go through hidden
//! temporary names. The whole batch is one undo step ("Undo Rename").

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::ops::Range;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::file_name;
use super::names::{NAME_MAX, split_name};
use crate::entry::Entry;
use crate::error::{ErrorCode, FsError};

/// Where Add Text / the Format number goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddPosition {
    BeforeName,
    AfterName,
}

/// Finder's Format options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NameFormat {
    /// `Name1`, `Name2`, … (no padding).
    NameAndIndex,
    /// `Name00001`, `Name00002`, … (five digits).
    NameAndCounter,
    /// `Name 2024-05-04 at 13.22.01` — the date and time of [`RenameSpec::now`]; when several
    /// items get the same name, ` 2`, ` 3`, … are appended in sequence order.
    NameAndDate,
    /// `Name001`, `Name002`, … zero-padded to `digits` digits (0 or 1: no padding). This is
    /// the Format mode with the sheet's **Digits** field; `NameAndIndex` is `digits: 0` and
    /// `NameAndCounter` is `digits: 5`.
    NameAndNumber { digits: u8 },
}

/// A batch rename rule. Add and Format apply to the name without its extension; Replace applies
/// to the whole name; Regular Expression to the name without its extension unless
/// `include_extension` is set. Extensions are kept otherwise.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameRule {
    /// Replace every occurrence of `find` with `replace` in the full name.
    Replace { find: String, replace: String, case_sensitive: bool },
    /// Add `text` before or after the name (before the extension).
    Add { text: String, position: AddPosition },
    /// Replace the name with `custom` plus an index, counter or date. `start` is the first
    /// number (Finder's **Start at**).
    Format { format: NameFormat, custom: String, position: AddPosition, start: u64 },
    /// Replace every match of the regular expression `find` (Rust `regex` syntax) with
    /// `replace`, which may refer to groups as `$1`, `${1}` or `${name}` (`$$` is a literal
    /// dollar). Note that `$1a` means the group named `1a`; write `${1}a`.
    Regex { find: String, replace: String, ignore_case: bool, include_extension: bool },
}

/// The order in which Format numbers (and date suffixes) are handed out — the sheet's
/// **Sort by** popup.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SequenceOrder {
    /// By name (case-insensitive, numbers compared by value: `IMG 2` before `IMG 10`).
    Name,
    /// By modification date, oldest first (ties by name).
    DateModified,
    /// The order the items were given in (the window's current order).
    #[default]
    Given,
}

/// Everything the sheet's controls describe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameSpec {
    pub rule: RenameRule,
    pub order: SequenceOrder,
    /// Unix seconds used by [`NameFormat::NameAndDate`]. Capture it once when the sheet opens
    /// so the preview and the result agree.
    pub now: i64,
}

impl RenameSpec {
    /// A spec in the given order with the current time.
    pub fn new(rule: RenameRule) -> RenameSpec {
        RenameSpec { rule, order: SequenceOrder::Given, now: crate::timefmt::now_secs() }
    }

    pub fn with_order(mut self, order: SequenceOrder) -> RenameSpec {
        self.order = order;
        self
    }

    /// The error of an invalid regular expression (Regular Expression mode only), as a short
    /// message for the sheet ("Invalid regular expression: …").
    pub fn pattern_error(&self) -> Option<String> {
        match &self.rule {
            RenameRule::Regex { find, ignore_case, .. } => compile_regex(find, *ignore_case).err(),
            _ => None,
        }
    }
}

/// One item to rename.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenameItem {
    pub path: PathBuf,
    /// Folders never have their name split into name and extension.
    pub is_dir: bool,
    /// Modification time in nanoseconds since the Unix epoch (for [`SequenceOrder::DateModified`]).
    pub modified: i64,
}

impl RenameItem {
    /// From a listing entry (no I/O). Symbolic links to folders count as files, as in the
    /// rename job.
    pub fn from_entry(e: &Entry) -> RenameItem {
        RenameItem { path: e.path.to_path_buf(), is_dir: e.is_dir() && !e.is_symlink, modified: e.modified }
    }

    /// Stat `path` (without following a final symbolic link).
    pub fn stat(path: &Path) -> std::io::Result<RenameItem> {
        let m = std::fs::symlink_metadata(path)?;
        Ok(RenameItem { path: path.to_path_buf(), is_dir: m.is_dir(), modified: m.mtime().saturating_mul(1_000_000_000).saturating_add(m.mtime_nsec()) })
    }
}

/// The items of a batch rename and the names already present in their folders.
#[derive(Clone, Debug, Default)]
pub struct RenameBatch {
    items: Vec<RenameItem>,
    /// Folder → names present in it (including the batch items themselves).
    names: HashMap<PathBuf, HashSet<OsString>>,
}

fn parent_of(p: &Path) -> &Path {
    p.parent().unwrap_or(Path::new("/"))
}

impl RenameBatch {
    /// A batch without knowledge of other items in the folders (no collision checks against
    /// them until [`with_names_in`](Self::with_names_in) is called).
    pub fn new(items: Vec<RenameItem>) -> RenameBatch {
        RenameBatch { items, names: HashMap::new() }
    }

    /// Record the names present in folder `dir` (for example from the window's listing,
    /// including hidden items).
    pub fn with_names_in(mut self, dir: impl Into<PathBuf>, names: impl IntoIterator<Item = OsString>) -> RenameBatch {
        self.names.entry(dir.into()).or_default().extend(names);
        self
    }

    /// Stat the items and list their folders. Blocking: call off the UI thread (or once when the
    /// sheet opens for local folders).
    pub fn load(paths: &[PathBuf]) -> Result<RenameBatch, FsError> {
        let mut items = Vec::with_capacity(paths.len());
        let mut names: HashMap<PathBuf, HashSet<OsString>> = HashMap::new();
        for p in paths {
            items.push(RenameItem::stat(p).map_err(|e| FsError::from_io(&e, p))?);
            let dir = parent_of(p);
            if !names.contains_key(dir) {
                let set: HashSet<OsString> = std::fs::read_dir(dir).map_err(|e| FsError::from_io(&e, dir))?.flatten().map(|e| e.file_name()).collect();
                names.insert(dir.to_path_buf(), set);
            }
        }
        Ok(RenameBatch { items, names })
    }

    pub fn items(&self) -> &[RenameItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Same as [`preview`].
    pub fn preview(&self, spec: &RenameSpec) -> Vec<PreviewRow> {
        preview(self, spec)
    }
}

/// Why a new name can't be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RenameProblem {
    /// The name is empty or only white space.
    Empty,
    /// The name contains a character that can't be used in file names (`/` or NUL).
    InvalidCharacter(char),
    /// `.` or `..`.
    Reserved,
    /// Longer than [`NAME_MAX`] bytes.
    TooLong,
    /// Another item of the batch gets (or keeps) the same name in the same folder.
    DuplicateInBatch,
    /// An item that isn't being renamed already has this name.
    AlreadyExists,
    /// The regular expression doesn't compile (the message says why).
    InvalidPattern(String),
}

impl RenameProblem {
    /// The short inline message the sheet shows in red.
    pub fn message(&self) -> String {
        match self {
            RenameProblem::Empty => "Empty name".into(),
            RenameProblem::InvalidCharacter(c) => {
                let shown = if *c == '\0' { "NUL".to_string() } else { c.to_string() };
                format!("Invalid character “{shown}”")
            }
            RenameProblem::Reserved => "This name is reserved by the system".into(),
            RenameProblem::TooLong => "Name too long".into(),
            RenameProblem::DuplicateInBatch => "Name already used".into(),
            RenameProblem::AlreadyExists => "Name already used by another item".into(),
            RenameProblem::InvalidPattern(m) => m.clone(),
        }
    }

    /// The problem as an [`FsError`] in Finder's alert wording.
    pub fn to_error(&self, path: &Path, new_name: &OsStr) -> FsError {
        let n = new_name.to_string_lossy();
        let (code, message) = match self {
            RenameProblem::Empty => (ErrorCode::InvalidName, "Please enter a name.".to_string()),
            RenameProblem::InvalidCharacter(c) => {
                let shown = if *c == '\0' { "NUL".to_string() } else { c.to_string() };
                (ErrorCode::InvalidName, format!("The name “{n}” can’t be used. Try using a name with no punctuation marks such as “{shown}”."))
            }
            RenameProblem::Reserved => (ErrorCode::InvalidName, format!("The name “{n}” can’t be used. Try using a different name.")),
            RenameProblem::TooLong => (ErrorCode::NameTooLong, format!("The name “{n}” can’t be used. Try using a name with fewer characters.")),
            RenameProblem::DuplicateInBatch | RenameProblem::AlreadyExists => return taken(path, new_name),
            RenameProblem::InvalidPattern(m) => (ErrorCode::InvalidName, format!("The items can’t be renamed because the regular expression isn’t valid. {m}")),
        };
        FsError::with_code(code, path, message)
    }
}

/// The preview of one item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRow {
    /// The item's current path.
    pub path: PathBuf,
    pub old_name: OsString,
    pub new_name: OsString,
    /// `old_name` / `new_name` for display (lossy UTF-8; identical for UTF-8 names).
    pub old_display: String,
    pub new_display: String,
    /// Byte ranges of `new_display` that the rule inserted or changed (sorted, non-empty,
    /// non-overlapping), for the accent highlight.
    pub changed: Vec<Range<usize>>,
    /// Why the new name can't be used; the Rename button is disabled while any row has one.
    pub problem: Option<RenameProblem>,
}

impl PreviewRow {
    /// True when the name stays the same (the sheet dims these rows).
    pub fn is_unchanged(&self) -> bool {
        self.old_name == self.new_name
    }

    /// The item's path after renaming.
    pub fn new_path(&self) -> PathBuf {
        parent_of(&self.path).join(&self.new_name)
    }
}

/// True when every row is free of problems (the Rename button's enabled state).
pub fn can_apply(rows: &[PreviewRow]) -> bool {
    rows.iter().all(|r| r.problem.is_none())
}

fn compile_regex(find: &str, ignore_case: bool) -> Result<regex::bytes::Regex, String> {
    regex::bytes::RegexBuilder::new(find).case_insensitive(ignore_case).size_limit(1 << 22).build().map_err(|e| {
        let detail = match &e {
            regex::Error::Syntax(s) => s.lines().last().unwrap_or("").trim_start_matches("error: ").to_string(),
            regex::Error::CompiledTooBig(_) => "the expression is too large".to_string(),
            other => other.to_string(),
        };
        format!("Invalid regular expression: {detail}")
    })
}

/// Natural, case-insensitive comparison of names (digit runs compared by value).
pub(crate) fn natural_cmp(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let da = trim_zeros(&a[si..i]);
            let db = trim_zeros(&b[sj..j]);
            let o = da.len().cmp(&db.len()).then_with(|| da.cmp(db));
            if o != Ordering::Equal {
                return o;
            }
            continue;
        }
        let (ca, cb) = (a[i].to_ascii_lowercase(), b[j].to_ascii_lowercase());
        if ca != cb {
            return ca.cmp(&cb);
        }
        i += 1;
        j += 1;
    }
    (a.len() - i).cmp(&(b.len() - j)).then_with(|| a.cmp(b))
}

fn trim_zeros(d: &[u8]) -> &[u8] {
    let k = d.iter().position(|&c| c != b'0').unwrap_or(d.len());
    &d[k..]
}

/// The new name of one item and the ranges the rule changed.
struct Renamed {
    name: Vec<u8>,
    changed: Vec<Range<usize>>,
}

fn replace_all(re: &regex::bytes::Regex, hay: &[u8], rep: &[u8], expand: bool) -> (Vec<u8>, Vec<Range<usize>>) {
    let mut out = Vec::with_capacity(hay.len() + 16);
    let mut ranges = Vec::new();
    let mut last = 0;
    for caps in re.captures_iter(hay) {
        let Some(m) = caps.get(0) else { continue };
        out.extend_from_slice(&hay[last..m.start()]);
        let s = out.len();
        if expand {
            caps.expand(rep, &mut out);
        } else {
            out.extend_from_slice(rep);
        }
        // A match that produced the same text isn't a change.
        if out.len() > s && out[s..] != hay[m.start()..m.end()] {
            ranges.push(s..out.len());
        }
        last = m.end();
    }
    out.extend_from_slice(&hay[last..]);
    (out, ranges)
}

fn number_tag(format: NameFormat, n: u64, date: &str) -> String {
    match format {
        NameFormat::NameAndIndex => n.to_string(),
        NameFormat::NameAndCounter => format!("{n:05}"),
        NameFormat::NameAndNumber { digits } => format!("{n:0width$}", width = digits as usize),
        NameFormat::NameAndDate => date.to_string(),
    }
}

/// Byte ranges of `bytes` mapped to the lossy UTF-8 string of `bytes`.
fn map_ranges(bytes: &[u8], ranges: &[Range<usize>]) -> Vec<Range<usize>> {
    if std::str::from_utf8(bytes).is_ok() {
        return ranges.to_vec();
    }
    ranges
        .iter()
        .map(|r| {
            let s = String::from_utf8_lossy(&bytes[..r.start]).len();
            let e = s + String::from_utf8_lossy(&bytes[r.start..r.end]).len();
            s..e
        })
        .collect()
}

fn normalize(mut v: Vec<Range<usize>>) -> Vec<Range<usize>> {
    v.retain(|r| r.start < r.end);
    v.sort_by_key(|r| r.start);
    let mut out: Vec<Range<usize>> = Vec::with_capacity(v.len());
    for r in v {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

fn check_name(name: &[u8]) -> Option<RenameProblem> {
    if name.iter().all(|c| c.is_ascii_whitespace()) {
        return Some(RenameProblem::Empty);
    }
    if let Some(&c) = name.iter().find(|&&c| c == b'/' || c == 0) {
        return Some(RenameProblem::InvalidCharacter(c as char));
    }
    if name == b"." || name == b".." {
        return Some(RenameProblem::Reserved);
    }
    if name.len() > NAME_MAX {
        return Some(RenameProblem::TooLong);
    }
    None
}

/// Compute the new names of `batch` under `spec` without touching the file system. Returns one
/// row per item, in the batch's order.
#[allow(clippy::single_range_in_vec_init)] // one highlighted range per name
pub fn preview(batch: &RenameBatch, spec: &RenameSpec) -> Vec<PreviewRow> {
    let items = &batch.items;
    // Sequence numbers by the chosen order.
    let mut order: Vec<usize> = (0..items.len()).collect();
    match spec.order {
        SequenceOrder::Given => {}
        SequenceOrder::Name => order.sort_by(|&a, &b| natural_cmp(file_name(&items[a].path).as_bytes(), file_name(&items[b].path).as_bytes())),
        SequenceOrder::DateModified => order.sort_by(|&a, &b| {
            items[a].modified.cmp(&items[b].modified).then_with(|| natural_cmp(file_name(&items[a].path).as_bytes(), file_name(&items[b].path).as_bytes()))
        }),
    }
    let mut rank = vec![0u64; items.len()];
    for (r, &i) in order.iter().enumerate() {
        rank[i] = r as u64;
    }

    let mut pattern_problem: Option<RenameProblem> = None;
    let regex = match &spec.rule {
        RenameRule::Regex { find, ignore_case, .. } if !find.is_empty() => match compile_regex(find, *ignore_case) {
            Ok(r) => Some(r),
            Err(m) => {
                pattern_problem = Some(RenameProblem::InvalidPattern(m));
                None
            }
        },
        RenameRule::Replace { find, case_sensitive, .. } if !find.is_empty() => {
            regex::bytes::RegexBuilder::new(&regex::escape(find)).case_insensitive(!case_sensitive).build().ok()
        }
        _ => None,
    };
    let date = crate::timefmt::format_rename_date(spec.now);

    let mut renamed: Vec<Renamed> = Vec::with_capacity(items.len());
    for (i, it) in items.iter().enumerate() {
        let name = file_name(&it.path);
        let nb = name.as_bytes();
        let (stem, ext) = split_name(nb, it.is_dir);
        let r = match &spec.rule {
            RenameRule::Replace { replace, .. } => match &regex {
                Some(re) => {
                    let (name, changed) = replace_all(re, nb, replace.as_bytes(), false);
                    Renamed { name, changed }
                }
                None => Renamed { name: nb.to_vec(), changed: vec![] },
            },
            RenameRule::Regex { replace, include_extension, .. } => match &regex {
                Some(re) => {
                    let target = if *include_extension { nb } else { stem };
                    let (mut name, changed) = replace_all(re, target, replace.as_bytes(), true);
                    if !*include_extension {
                        name.extend_from_slice(ext);
                    }
                    Renamed { name, changed }
                }
                None => Renamed { name: nb.to_vec(), changed: vec![] },
            },
            RenameRule::Add { text, position } => {
                let t = text.as_bytes();
                match position {
                    AddPosition::BeforeName => Renamed { name: [t, stem, ext].concat(), changed: vec![0..t.len()] },
                    AddPosition::AfterName => Renamed { name: [stem, t, ext].concat(), changed: vec![stem.len()..stem.len() + t.len()] },
                }
            }
            RenameRule::Format { format, custom, position, start } => {
                let tag = number_tag(*format, start.saturating_add(rank[i]), &date);
                let sep: &[u8] = if *format == NameFormat::NameAndDate && !custom.is_empty() { b" " } else { b"" };
                let base: Vec<u8> = match position {
                    AddPosition::AfterName => [custom.as_bytes(), sep, tag.as_bytes()].concat(),
                    AddPosition::BeforeName => [tag.as_bytes(), sep, custom.as_bytes()].concat(),
                };
                let len = base.len();
                Renamed { name: [&base[..], ext].concat(), changed: vec![0..len] }
            }
        };
        renamed.push(r);
    }

    // Date names that coincide get " 2", " 3", … in sequence order (per folder).
    if let RenameRule::Format { format: NameFormat::NameAndDate, .. } = &spec.rule {
        let mut counts: HashMap<(&Path, Vec<u8>), u64> = HashMap::new();
        for &i in &order {
            let r = &mut renamed[i];
            let k = counts.entry((parent_of(&items[i].path), r.name.clone())).or_insert(0);
            *k += 1;
            if *k > 1 {
                let (stem, ext) = split_name(&r.name, items[i].is_dir);
                let (stem, ext) = (stem.to_vec(), ext.to_vec());
                let suffix = format!(" {k}");
                let mut name = stem.clone();
                name.extend_from_slice(suffix.as_bytes());
                name.extend_from_slice(&ext);
                r.changed = vec![0..stem.len() + suffix.len()];
                r.name = name;
            }
        }
    }

    // Problems: per-name checks, then duplicates and collisions.
    let mut problems: Vec<Option<RenameProblem>> = renamed.iter().zip(items).map(|(r, it)| {
        pattern_problem.clone().or_else(|| {
            // When only the stem is being renamed, an untouched extension can't stand in
            // for an empty name. Diagnose that before checking duplicate target names.
            if matches!(&spec.rule, RenameRule::Regex { include_extension: false, .. }) {
                let original = file_name(&it.path);
                let (_, ext) = split_name(original.as_bytes(), it.is_dir);
                if r.name != original.as_bytes() && r.name.strip_suffix(ext).is_some_and(|stem| stem.iter().all(|c| c.is_ascii_whitespace())) {
                    return Some(RenameProblem::Empty);
                }
            }
            check_name(&r.name)
        })
    }).collect();
    let mut by_target: HashMap<(&Path, &[u8]), Vec<usize>> = HashMap::new();
    for (i, r) in renamed.iter().enumerate() {
        by_target.entry((parent_of(&items[i].path), &r.name[..])).or_default().push(i);
    }
    let batch_names: HashSet<(&Path, &[u8])> = items.iter().map(|it| (parent_of(&it.path), it.path.file_name().map(OsStr::as_bytes).unwrap_or_default())).collect();
    for ((dir, name), idx) in &by_target {
        if idx.len() > 1 {
            for &i in idx {
                if problems[i].is_none() {
                    problems[i] = Some(RenameProblem::DuplicateInBatch);
                }
            }
            continue;
        }
        let i = idx[0];
        if problems[i].is_some() || file_name(&items[i].path).as_bytes() == *name {
            continue;
        }
        // Taken by an item that isn't part of the batch?
        let exists = batch.names.get(*dir).is_some_and(|s| s.contains(OsStr::from_bytes(name)));
        if exists && !batch_names.contains(&(*dir, *name)) {
            problems[i] = Some(RenameProblem::AlreadyExists);
        }
    }

    items
        .iter()
        .zip(renamed)
        .zip(problems)
        .map(|((it, r), problem)| {
            let old_name = file_name(&it.path);
            let unchanged = r.name == old_name.as_bytes();
            let changed = if unchanged { vec![] } else { map_ranges(&r.name, &normalize(r.changed)) };
            PreviewRow {
                path: it.path.clone(),
                old_display: old_name.to_string_lossy().into_owned(),
                old_name,
                new_display: String::from_utf8_lossy(&r.name).into_owned(),
                new_name: OsString::from_vec(r.name),
                changed,
                problem,
            }
        })
        .collect()
}

/// The plan of a batch rename: `(old path, new path)` for every item whose name changes, in the
/// batch's order, or the first problem as an error. Reads the file system (stats the items,
/// lists their folders).
pub(crate) fn plan(items: &[PathBuf], spec: &RenameSpec) -> Result<Vec<(PathBuf, OsString)>, FsError> {
    let batch = RenameBatch::load(items)?;
    let rows = preview(&batch, spec);
    if let Some(r) = rows.iter().find(|r| r.problem.is_some()) {
        let p = r.problem.as_ref().map(|p| p.to_error(&r.path, &r.new_name));
        if let Some(e) = p {
            return Err(e);
        }
    }
    Ok(rows.into_iter().map(|r| (r.path, r.new_name)).collect())
}

/// Compute the new names for a batch rename without touching anything. `now` (Unix seconds) is
/// used by [`NameFormat::NameAndDate`]. Returns `(old path, new name)` for every item (items
/// whose name doesn't change keep their name), or the first problem: an invalid name, two items
/// getting the same name, or a name taken by another item in the folder.
///
/// Older API: [`RenameBatch`] + [`preview`] give per-item problems and highlight ranges.
pub fn batch_rename_preview(items: &[PathBuf], rule: &RenameRule, now: i64) -> Result<Vec<(PathBuf, OsString)>, FsError> {
    plan(items, &RenameSpec { rule: rule.clone(), order: SequenceOrder::Given, now })
}

pub(crate) fn taken(p: &Path, new: &OsStr) -> FsError {
    FsError {
        kind: ErrorKind::AlreadyExists,
        code: ErrorCode::AlreadyExists,
        raw_os: None,
        path: p.to_path_buf(),
        message: format!("The name “{}” is already taken. Please choose a different name.", new.to_string_lossy()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: Vec<(PathBuf, OsString)>) -> Vec<String> {
        v.into_iter().map(|(_, n)| n.into_string().unwrap_or_default()).collect()
    }

    #[test]
    fn rules() {
        let t = tempfile::tempdir().expect("tempdir");
        let d = t.path();
        let items: Vec<PathBuf> = ["IMG_001.jpeg", "IMG_002.jpeg", "notes.txt"].iter().map(|n| d.join(n)).collect();
        for p in &items {
            std::fs::write(p, b"").expect("write");
        }
        let r = batch_rename_preview(&items, &RenameRule::Replace { find: ".jpeg".into(), replace: ".jpg".into(), case_sensitive: true }, 0).expect("replace");
        assert_eq!(names(r), ["IMG_001.jpg", "IMG_002.jpg", "notes.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Replace { find: "img_".into(), replace: "Photo ".into(), case_sensitive: false }, 0).expect("ci");
        assert_eq!(names(r), ["Photo 001.jpeg", "Photo 002.jpeg", "notes.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Add { text: " final".into(), position: AddPosition::AfterName }, 0).expect("add");
        assert_eq!(names(r), ["IMG_001 final.jpeg", "IMG_002 final.jpeg", "notes final.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Add { text: "x-".into(), position: AddPosition::BeforeName }, 0).expect("add");
        assert_eq!(names(r), ["x-IMG_001.jpeg", "x-IMG_002.jpeg", "x-notes.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Format { format: NameFormat::NameAndIndex, custom: "Trip".into(), position: AddPosition::AfterName, start: 1 }, 0)
            .expect("fmt");
        assert_eq!(names(r), ["Trip1.jpeg", "Trip2.jpeg", "Trip3.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Format { format: NameFormat::NameAndCounter, custom: "Trip".into(), position: AddPosition::BeforeName, start: 7 }, 0)
            .expect("fmt");
        assert_eq!(names(r), ["00007Trip.jpeg", "00008Trip.jpeg", "00009Trip.txt"]);
        let r = batch_rename_preview(&items, &RenameRule::Format { format: NameFormat::NameAndDate, custom: "Scan".into(), position: AddPosition::AfterName, start: 1 }, 1_700_000_000)
            .expect("date");
        let n = names(r);
        assert!(n[0].starts_with("Scan 20") && n[0].ends_with(".jpeg") && n[0].contains(" at "));
        assert!(n[1].ends_with(" 2.jpeg"));
        // Collisions.
        let e = batch_rename_preview(&items, &RenameRule::Replace { find: "IMG_00".into(), replace: "".into(), case_sensitive: true }, 0).expect("ok");
        assert_eq!(names(e), ["1.jpeg", "2.jpeg", "notes.txt"]);
        let e = batch_rename_preview(&items, &RenameRule::Format { format: NameFormat::NameAndIndex, custom: "".into(), position: AddPosition::AfterName, start: 1 }, 0);
        assert!(e.is_ok());
        std::fs::write(d.join("notes2.txt"), b"").expect("write");
        let e = batch_rename_preview(&items[2..], &RenameRule::Add { text: "2".into(), position: AddPosition::AfterName }, 0);
        assert_eq!(e.expect_err("taken").code, ErrorCode::AlreadyExists);
        let e = batch_rename_preview(&items, &RenameRule::Replace { find: "IMG".into(), replace: "a/b".into(), case_sensitive: true }, 0);
        assert!(e.is_err());
    }

    fn batch(names: &[&str]) -> RenameBatch {
        let dir = PathBuf::from("/virtual/dir");
        let items: Vec<RenameItem> = names.iter().enumerate().map(|(i, n)| RenameItem { path: dir.join(n), is_dir: false, modified: (names.len() - i) as i64 }).collect();
        RenameBatch::new(items).with_names_in(&dir, names.iter().map(OsString::from))
    }

    fn new_names(rows: &[PreviewRow]) -> Vec<&str> {
        rows.iter().map(|r| r.new_display.as_str()).collect()
    }

    #[test]
    fn regex_mode() {
        let b = batch(&["IMG_2024_05.jpeg", "IMG_2023_11.JPEG", "notes.txt"]);
        let spec = |find: &str, rep: &str, ic: bool, ext: bool| RenameSpec {
            rule: RenameRule::Regex { find: find.into(), replace: rep.into(), ignore_case: ic, include_extension: ext },
            order: SequenceOrder::Given,
            now: 0,
        };
        let rows = preview(&b, &spec(r"IMG_(\d{4})_(\d{2})", "$2-${1}", false, false));
        assert_eq!(new_names(&rows), ["05-2024.jpeg", "11-2023.JPEG", "notes.txt"]);
        assert_eq!(rows[0].changed, vec![0..7]);
        assert!(rows[2].is_unchanged() && rows[2].changed.is_empty());
        assert!(can_apply(&rows));
        // Named groups.
        let rows = preview(&b, &spec(r"(?P<y>\d{4})_(?P<m>\d{2})", "${m}.${y}", false, false));
        assert_eq!(rows[0].new_display, "IMG_05.2024.jpeg");
        assert_eq!(rows[0].changed, vec![4..11]);
        // Base name only by default: the extension is not matched.
        let rows = preview(&b, &spec(r"jpeg", "jpg", true, false));
        assert!(rows.iter().all(PreviewRow::is_unchanged));
        let rows = preview(&b, &spec(r"jpeg$", "jpg", true, true));
        assert_eq!(new_names(&rows), ["IMG_2024_05.jpg", "IMG_2023_11.jpg", "notes.txt"]);
        // Ignore Case.
        let rows = preview(&b, &spec(r"img", "pic", false, false));
        assert_eq!(rows[0].new_display, "IMG_2024_05.jpeg");
        let rows = preview(&b, &spec(r"img", "pic", true, false));
        assert_eq!(rows[0].new_display, "pic_2024_05.jpeg");
        // Invalid pattern: every row reports it, and the spec explains it.
        let s = spec(r"(unclosed", "", false, false);
        let rows = preview(&b, &s);
        assert!(!can_apply(&rows));
        assert!(matches!(&rows[0].problem, Some(RenameProblem::InvalidPattern(m)) if m.starts_with("Invalid regular expression")));
        assert!(s.pattern_error().is_some());
        // Empty result and invalid characters.
        let rows = preview(&b, &spec(r".*", "", false, true));
        assert_eq!(rows[0].problem, Some(RenameProblem::Empty));
        assert_eq!(rows[0].problem.as_ref().map(RenameProblem::message).as_deref(), Some("Empty name"));
        // In the default stem-only mode, preserving an extension doesn't make an empty
        // result valid, even when multiple rows would share the same extension.
        let same_ext = batch(&["IMG_1.txt", "IMG_2.txt", "notes.md"]);
        let rows = preview(&same_ext, &spec(r".*", "", false, false));
        assert_eq!(new_names(&rows), [".txt", ".txt", ".md"]);
        assert!(rows.iter().all(|row| row.problem == Some(RenameProblem::Empty)));
        assert!(!can_apply(&rows));
        let rows = preview(&same_ext, &spec(r".*", " ", false, false));
        assert!(rows.iter().all(|row| row.problem == Some(RenameProblem::Empty)));
        let rows = preview(&b, &spec(r"_", "/", false, false));
        assert_eq!(rows[0].problem, Some(RenameProblem::InvalidCharacter('/')));
        assert_eq!(rows[0].problem.as_ref().map(RenameProblem::message).as_deref(), Some("Invalid character “/”"));
        assert_eq!(rows[2].problem, None);
        // Too long.
        let rows = preview(&b, &spec(r"notes", &"n".repeat(300), false, false));
        assert_eq!(rows[2].problem, Some(RenameProblem::TooLong));
    }

    #[test]
    fn duplicates_and_existing() {
        let b = batch(&["a.txt", "b.txt", "c.txt"]).with_names_in("/virtual/dir", [OsString::from("z.txt")]);
        let regex = |find: &str, rep: &str| RenameSpec {
            rule: RenameRule::Regex { find: find.into(), replace: rep.into(), ignore_case: false, include_extension: false },
            order: SequenceOrder::Given,
            now: 0,
        };
        // a and b both become x.
        let rows = preview(&b, &regex("^[ab]$", "x"));
        assert_eq!(rows[0].problem, Some(RenameProblem::DuplicateInBatch));
        assert_eq!(rows[1].problem, Some(RenameProblem::DuplicateInBatch));
        assert_eq!(rows[2].problem, None);
        assert_eq!(rows[0].problem.as_ref().map(RenameProblem::message).as_deref(), Some("Name already used"));
        // a becomes c, which stays unchanged: a duplicate too.
        let rows = preview(&b, &regex("^a$", "c"));
        assert_eq!(rows[0].problem, Some(RenameProblem::DuplicateInBatch));
        assert_eq!(rows[2].problem, Some(RenameProblem::DuplicateInBatch));
        // c becomes z, which exists outside the batch.
        let rows = preview(&b, &regex("^c$", "z"));
        assert_eq!(rows[2].problem, Some(RenameProblem::AlreadyExists));
        // a → b and b → a is a swap, not a problem.
        let rows = preview(&b, &regex("^a$|^b$", "${0}_"));
        assert!(can_apply(&rows));
        let swap = RenameSpec { rule: RenameRule::Replace { find: "a".into(), replace: "b".into(), case_sensitive: true }, order: SequenceOrder::Given, now: 0 };
        let rows = preview(&batch(&["a.txt", "b.txt"]), &swap);
        assert_eq!(rows[1].problem, Some(RenameProblem::DuplicateInBatch), "b.txt keeps its name, a.txt takes it");
        let cyc = batch(&["1", "2"]);
        let s = RenameSpec {
            rule: RenameRule::Format { format: NameFormat::NameAndIndex, custom: String::new(), position: AddPosition::AfterName, start: 1 },
            order: SequenceOrder::DateModified, // "2" is older, so it becomes 1 and "1" becomes 2.
            now: 0,
        };
        let rows = preview(&cyc, &s);
        assert_eq!(new_names(&rows), ["2", "1"]);
        assert!(can_apply(&rows));
    }

    #[test]
    fn format_digits_and_order() {
        let b = batch(&["IMG 10.jpg", "img 2.jpg", "IMG 1.jpg"]);
        let fmt = |digits: u8, order: SequenceOrder, start: u64| RenameSpec {
            rule: RenameRule::Format { format: NameFormat::NameAndNumber { digits }, custom: "Trip ".into(), position: AddPosition::AfterName, start },
            order,
            now: 0,
        };
        let rows = preview(&b, &fmt(3, SequenceOrder::Given, 1));
        assert_eq!(new_names(&rows), ["Trip 001.jpg", "Trip 002.jpg", "Trip 003.jpg"]);
        assert_eq!(rows[0].changed, vec![0..8]);
        let rows = preview(&b, &fmt(0, SequenceOrder::Name, 0));
        assert_eq!(new_names(&rows), ["Trip 2.jpg", "Trip 1.jpg", "Trip 0.jpg"]);
        // Modification dates in `batch` decrease with the index: the last item is the oldest.
        let rows = preview(&b, &fmt(2, SequenceOrder::DateModified, 98));
        assert_eq!(new_names(&rows), ["Trip 100.jpg", "Trip 99.jpg", "Trip 98.jpg"]);
        // Add Text highlight.
        let rows = preview(&b, &RenameSpec { rule: RenameRule::Add { text: "-x".into(), position: AddPosition::AfterName }, order: SequenceOrder::Given, now: 0 });
        assert_eq!(rows[0].new_display, "IMG 10-x.jpg");
        assert_eq!(rows[0].changed, vec![6..8]);
        // Replace highlight (each replacement).
        let rows = preview(&batch(&["a-b-c"]), &RenameSpec { rule: RenameRule::Replace { find: "-".into(), replace: "__".into(), case_sensitive: true }, order: SequenceOrder::Given, now: 0 });
        assert_eq!(rows[0].new_display, "a__b__c");
        assert_eq!(rows[0].changed, vec![1..3, 4..6]);
    }

    #[test]
    fn non_utf8_names_survive() {
        let dir = PathBuf::from("/virtual");
        let raw = OsString::from_vec(b"caf\xe9 photo.jpg".to_vec());
        let b = RenameBatch::new(vec![RenameItem { path: dir.join(&raw), is_dir: false, modified: 0 }]);
        let rows = preview(&b, &RenameSpec { rule: RenameRule::Replace { find: "photo".into(), replace: "pic".into(), case_sensitive: true }, order: SequenceOrder::Given, now: 0 });
        assert_eq!(rows[0].new_name.as_bytes(), b"caf\xe9 pic.jpg");
        // The highlight points at "pic" in the lossy display string ("caf\u{fffd} pic.jpg").
        assert_eq!(&rows[0].new_display[rows[0].changed[0].clone()], "pic");
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["b10", "B2", "a", "b1", "b02"];
        v.sort_by(|a, b| natural_cmp(a.as_bytes(), b.as_bytes()));
        assert_eq!(v, ["a", "b1", "B2", "b02", "b10"]);
    }

    #[test]
    fn preview_speed() {
        // 10,000 items with a regex: must stay well within one frame budget per keystroke.
        let names: Vec<String> = (0..10_000).map(|i| format!("IMG_{i:05} holiday.jpeg")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let b = batch(&refs);
        let spec = RenameSpec { rule: RenameRule::Regex { find: r"IMG_(\d+)".into(), replace: "Photo $1".into(), ignore_case: true, include_extension: false }, order: SequenceOrder::Name, now: 0 };
        let t = std::time::Instant::now();
        let rows = preview(&b, &spec);
        let el = t.elapsed();
        assert_eq!(rows.len(), 10_000);
        assert!(can_apply(&rows));
        eprintln!("preview of 10,000 items: {el:?}");
    }
}
