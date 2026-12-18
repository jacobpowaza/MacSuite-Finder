//! Full-text / line search (ripgrep-class): parallel walk or content-index candidates, ripgrep's
//! searcher (binary detection, BOM-based UTF-16 decoding, context lines), document text
//! extraction, streaming per-file results.

use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use grep_matcher::Matcher;
use grep_regex::{RegexMatcher, RegexMatcherBuilder};
use grep_searcher::{
    BinaryDetection, Searcher, SearcherBuilder, Sink, SinkContext, SinkContextKind, SinkMatch,
};
use parking_lot::Mutex;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::content::{file_text, may_have_text};
use crate::exclude::IgnoreStack;
use crate::extract;
use crate::index::engine::Shared;
use crate::index::{Index, NONE, flags};
use crate::kind::Kind;
use crate::query::{CaseMode, Scope};

/// How the grep pattern is interpreted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GrepMode {
    /// Literal text.
    #[default]
    Literal,
    Regex,
    /// Whitespace-separated words that must appear in this order on one line, anything between.
    Fuzzy,
}

/// A full-text search request. `None` fields use the configuration.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrepQuery {
    pub pattern: String,
    pub mode: GrepMode,
    pub case: CaseMode,
    pub whole_word: bool,
    /// Context lines before and after each match.
    pub context: Option<usize>,
    /// Only files whose name matches one of these globs (e.g. `*.rs`).
    pub include: Vec<String>,
    /// Skip files whose name matches one of these globs.
    pub exclude: Vec<String>,
    pub hidden: Option<bool>,
    pub gitignore: Option<bool>,
    pub documents: Option<bool>,
    pub max_file_size: Option<u64>,
    pub max_matches_per_file: Option<usize>,
    pub max_total_matches: Option<usize>,
    /// Also search private locations (see the exclusion rules).
    pub include_private: bool,
    /// Use the content index when it can answer (default true).
    pub no_content_index: bool,
}

impl GrepQuery {
    pub fn literal(p: impl Into<String>) -> GrepQuery {
        GrepQuery {
            pattern: p.into(),
            ..Default::default()
        }
    }
    pub fn regex(p: impl Into<String>) -> GrepQuery {
        GrepQuery {
            pattern: p.into(),
            mode: GrepMode::Regex,
            ..Default::default()
        }
    }
}

/// A context line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextLine {
    pub line_number: u64,
    pub text: String,
}

/// One matching line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineMatch {
    /// 1-based.
    pub line_number: u64,
    /// 1-based character column of the first match in the untrimmed line.
    pub column: usize,
    /// The line, whitespace-trimmed and shortened around the first match when very long.
    pub line: String,
    /// Byte ranges of matches within `line`.
    pub ranges: Vec<Range<usize>>,
    pub before: Vec<ContextLine>,
    pub after: Vec<ContextLine>,
}

/// Matches in one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMatches {
    pub path: PathBuf,
    pub matches: Vec<LineMatch>,
    /// The text was extracted from a document (PDF, office, EPUB); line numbers refer to the
    /// extracted text.
    pub document: bool,
    /// More matches exist than were reported.
    pub truncated: bool,
}

/// Counters for a grep run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GrepStats {
    pub files_searched: u64,
    pub bytes_searched: u64,
    pub files_matched: u64,
    pub matches: u64,
    pub used_content_index: bool,
    pub elapsed: Duration,
}

/// Batch of grep results.
#[derive(Clone, Debug)]
pub struct GrepBatch {
    pub generation: u64,
    pub files: Vec<FileMatches>,
    pub done: bool,
    pub stats: GrepStats,
    /// Set when the pattern could not be compiled (`done` is true).
    pub error: Option<String>,
}

/// Receives grep batches (called from a worker thread).
pub type GrepSink = Box<dyn FnMut(GrepBatch) + Send>;

/// Builds the matcher for a query.
pub(crate) fn build_matcher(q: &GrepQuery) -> Result<RegexMatcher, String> {
    let cs = q.case.is_sensitive(&q.pattern);
    let mut b = RegexMatcherBuilder::new();
    b.case_insensitive(!cs)
        .word(q.whole_word)
        .line_terminator(Some(b'\n'));
    let r = match q.mode {
        GrepMode::Literal => b.fixed_strings(true).build(&q.pattern),
        GrepMode::Regex => b.build(&q.pattern),
        GrepMode::Fuzzy => {
            let words: Vec<String> = q.pattern.split_whitespace().map(regex::escape).collect();
            b.build(&words.join(".*?"))
        }
    };
    r.map_err(|e| e.to_string())
}

/// Literal fragments every matching line must contain (for the content index); empty when
/// none can be derived.
pub(crate) fn required_literals(q: &GrepQuery) -> Vec<String> {
    match q.mode {
        GrepMode::Literal => vec![q.pattern.clone()],
        GrepMode::Fuzzy => q
            .pattern
            .split_whitespace()
            .map(|s| s.to_string())
            .collect(),
        GrepMode::Regex => {
            if q.pattern.chars().any(regex_syntax_meta) {
                Vec::new()
            } else {
                vec![q.pattern.clone()]
            }
        }
    }
}

fn regex_syntax_meta(c: char) -> bool {
    matches!(
        c,
        '\\' | '.'
            | '+'
            | '*'
            | '?'
            | '('
            | ')'
            | '|'
            | '['
            | ']'
            | '{'
            | '}'
            | '^'
            | '$'
            | '#'
            | '&'
            | '-'
            | '~'
    )
}

/// Resolved per-run options.
pub(crate) struct Opts {
    pub context: usize,
    pub max_per_file: usize,
    pub max_total: usize,
    pub max_line: usize,
    pub max_size: u64,
    pub documents: bool,
    pub hidden: bool,
    pub gitignore: bool,
    pub include_private: bool,
    pub include: Option<globset::GlobSet>,
    pub exclude: Option<globset::GlobSet>,
}

fn globset(v: &[String]) -> Option<globset::GlobSet> {
    if v.is_empty() {
        return None;
    }
    let mut b = globset::GlobSetBuilder::new();
    for g in v {
        if let Ok(g) = globset::Glob::new(g) {
            b.add(g);
        }
    }
    b.build().ok()
}

impl Opts {
    pub(crate) fn new(q: &GrepQuery, cfg: &crate::config::Config) -> Opts {
        Opts {
            context: q.context.unwrap_or(cfg.grep.context_lines),
            max_per_file: q
                .max_matches_per_file
                .unwrap_or(cfg.grep.max_matches_per_file)
                .max(1),
            max_total: q
                .max_total_matches
                .unwrap_or(cfg.grep.max_total_matches)
                .max(1),
            max_line: cfg.grep.max_line_len.max(40),
            max_size: q.max_file_size.unwrap_or(cfg.grep.max_file_size),
            documents: q.documents.unwrap_or(cfg.grep.documents),
            hidden: q.hidden.unwrap_or(cfg.grep.search_hidden),
            gitignore: q.gitignore.unwrap_or(cfg.grep.respect_gitignore),
            include_private: q.include_private,
            include: globset(&q.include),
            exclude: globset(&q.exclude),
        }
    }

    fn name_ok(&self, name: &[u8]) -> bool {
        let n = std::ffi::OsStr::from_bytes(name);
        self.include.as_ref().map(|g| g.is_match(n)).unwrap_or(true)
            && !self
                .exclude
                .as_ref()
                .map(|g| g.is_match(n))
                .unwrap_or(false)
    }
}

struct FileSink<'a> {
    matcher: &'a RegexMatcher,
    opts: &'a Opts,
    matches: Vec<LineMatch>,
    before: Vec<ContextLine>,
    truncated: bool,
}

fn strip_eol(b: &[u8]) -> &[u8] {
    let b = b.strip_suffix(b"\n").unwrap_or(b);
    b.strip_suffix(b"\r").unwrap_or(b)
}

impl FileSink<'_> {
    fn line_match(&self, raw: &[u8], line_number: u64) -> LineMatch {
        let text = String::from_utf8_lossy(strip_eol(raw)).into_owned();
        let mut ranges = Vec::new();
        let _ = self.matcher.find_iter(text.as_bytes(), |m| {
            if m.start() < m.end() {
                ranges.push(m.start()..m.end());
            }
            ranges.len() < 64
        });
        let column = ranges
            .first()
            .map(|r| text[..r.start].chars().count() + 1)
            .unwrap_or(1);
        let (line, ranges) = trim_line(&text, ranges, self.opts.max_line);
        LineMatch {
            line_number,
            column,
            line,
            ranges,
            before: Vec::new(),
            after: Vec::new(),
        }
    }
}

/// Trims surrounding whitespace and, for long lines, cuts a window around the first match.
pub(crate) fn trim_line(
    text: &str,
    ranges: Vec<Range<usize>>,
    max: usize,
) -> (String, Vec<Range<usize>>) {
    let lead = text.len() - text.trim_start().len();
    let end = text.trim_end().len().max(lead);
    let (mut s, mut e) = (lead, end);
    if e - s > max {
        let anchor = ranges.first().map(|r| r.start).unwrap_or(s).max(s);
        let mut ws = anchor.saturating_sub(max / 3).max(s);
        while !text.is_char_boundary(ws) {
            ws -= 1;
        }
        let mut we = (ws + max).min(e);
        while !text.is_char_boundary(we) {
            we -= 1;
        }
        s = ws;
        e = we;
    }
    let out = text[s..e].to_string();
    let rs = ranges
        .into_iter()
        .filter_map(|r| {
            let a = r.start.max(s);
            let b = r.end.min(e);
            (a < b).then(|| a - s..b - s)
        })
        .collect();
    (out, rs)
}

impl Sink for FileSink<'_> {
    type Error = io::Error;

    fn matched(&mut self, _s: &Searcher, m: &SinkMatch<'_>) -> Result<bool, io::Error> {
        if self.matches.len() >= self.opts.max_per_file {
            self.truncated = true;
            return Ok(false);
        }
        let mut lm = self.line_match(m.bytes(), m.line_number().unwrap_or(0));
        lm.before = std::mem::take(&mut self.before);
        self.matches.push(lm);
        Ok(true)
    }

    fn context(&mut self, _s: &Searcher, c: &SinkContext<'_>) -> Result<bool, io::Error> {
        let line = ContextLine {
            line_number: c.line_number().unwrap_or(0),
            text: {
                // Context keeps its indentation; only the end and the length are trimmed.
                let t = String::from_utf8_lossy(strip_eol(c.bytes()));
                let t = t.trim_end();
                let mut cut = t.len().min(self.opts.max_line);
                while !t.is_char_boundary(cut) {
                    cut -= 1;
                }
                t[..cut].to_string()
            },
        };
        match c.kind() {
            SinkContextKind::Before => self.before.push(line),
            SinkContextKind::After => {
                if let Some(last) = self.matches.last_mut() {
                    last.after.push(line);
                }
            }
            SinkContextKind::Other => {}
        }
        Ok(true)
    }

    fn context_break(&mut self, _s: &Searcher) -> Result<bool, io::Error> {
        self.before.clear();
        Ok(true)
    }
}

fn searcher(opts: &Opts) -> Searcher {
    SearcherBuilder::new()
        .line_number(true)
        .before_context(opts.context)
        .after_context(opts.context)
        .binary_detection(BinaryDetection::quit(0))
        .bom_sniffing(true)
        .build()
}

/// Shared counters of a run.
pub(crate) struct Counters {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub matched_files: AtomicU64,
    pub matches: AtomicUsize,
    pub stop: AtomicBool,
}

impl Counters {
    fn new() -> Counters {
        Counters {
            files: AtomicU64::new(0),
            bytes: AtomicU64::new(0),
            matched_files: AtomicU64::new(0),
            matches: AtomicUsize::new(0),
            stop: AtomicBool::new(false),
        }
    }
}

/// Searches one file. Returns its matches (if any).
#[allow(clippy::too_many_arguments)]
fn search_one(
    s: &mut Searcher,
    matcher: &RegexMatcher,
    opts: &Opts,
    cache: &extract::TextCache,
    path: &Path,
    name: &[u8],
    mtime: i64,
    size: u64,
    counters: &Counters,
) -> Option<FileMatches> {
    let mut sink = FileSink {
        matcher,
        opts,
        matches: Vec::new(),
        before: Vec::new(),
        truncated: false,
    };
    let document = extract::doc_format(name).is_some();
    if document {
        if !opts.documents {
            return None;
        }
        let text = file_text(path, name, mtime, size, opts.max_size, cache, true)?;
        counters
            .bytes
            .fetch_add(text.len() as u64, Ordering::Relaxed);
        let _ = s.search_slice(matcher, text.as_bytes(), &mut sink);
    } else {
        counters.bytes.fetch_add(size, Ordering::Relaxed);
        if s.search_path(matcher, path, &mut sink).is_err() {
            return None;
        }
    }
    counters.files.fetch_add(1, Ordering::Relaxed);
    if sink.matches.is_empty() {
        return None;
    }
    let n = sink.matches.len();
    let before = counters.matches.fetch_add(n, Ordering::Relaxed);
    let mut truncated = sink.truncated;
    if before + n >= opts.max_total {
        let keep = opts.max_total.saturating_sub(before);
        if keep < n {
            sink.matches.truncate(keep);
            truncated = true;
        }
        counters.stop.store(true, Ordering::Relaxed);
        if sink.matches.is_empty() {
            return None;
        }
    }
    counters.matched_files.fetch_add(1, Ordering::Relaxed);
    Some(FileMatches {
        path: path.to_path_buf(),
        matches: sink.matches,
        document,
        truncated,
    })
}

/// A candidate file from the index.
struct IxFile {
    path: PathBuf,
    name: Vec<u8>,
    mtime: i64,
    size: u64,
}

/// `.gitignore` evaluation over index nodes, memoised per directory.
struct GitMemo<'a> {
    ix: &'a Index,
    stacks: HashMap<u32, Option<Arc<IgnoreStack>>>,
    ignored: HashMap<u32, bool>,
}

impl GitMemo<'_> {
    fn stack(&mut self, dir: u32) -> Option<Arc<IgnoreStack>> {
        if let Some(s) = self.stacks.get(&dir) {
            return s.clone();
        }
        let parent = self.ix.node(dir).parent;
        let ps = if parent == NONE {
            None
        } else {
            self.stack(parent)
        };
        let names: Vec<Vec<u8>> = self
            .ix
            .children(dir)
            .iter()
            .map(|&c| self.ix.name(c).to_vec())
            .collect();
        let s = IgnoreStack::extend(ps, &self.ix.path(dir), names.iter().map(|v| v.as_slice()));
        self.stacks.insert(dir, s.clone());
        s
    }

    /// Whether `id` (or an ancestor directory) is ignored.
    fn is_ignored(&mut self, id: u32) -> bool {
        if let Some(&v) = self.ignored.get(&id) {
            return v;
        }
        let n = *self.ix.node(id);
        let v = if n.parent == NONE {
            false
        } else if self.is_ignored(n.parent) {
            true
        } else {
            match self.stack(n.parent) {
                Some(s) => s.is_ignored(&self.ix.path(id), n.is_dir()),
                None => false,
            }
        };
        if n.is_dir() {
            self.ignored.insert(id, v);
        }
        v
    }
}

/// Collects files to search from the index, using content-index candidates. `None` when the
/// index cannot answer (falls back to walking).
fn index_plan(shared: &Shared, q: &GrepQuery, opts: &Opts, scope: &Scope) -> Option<Vec<IxFile>> {
    if q.no_content_index || !shared.content.is_ready() || !shared.complete.load(Ordering::Relaxed)
    {
        return None;
    }
    let lits = required_literals(q);
    if lits.is_empty() {
        return None;
    }
    let cix = shared.content.index.read();
    let cands = cix.candidates(&lits)?;
    let ix = shared.index.read();
    let scope_ids: Option<Vec<u32>> = match scope {
        Scope::Everywhere => None,
        Scope::Folders(fs) => Some(
            fs.iter()
                .map(|f| ix.lookup(f).filter(|&id| ix.node(id).is_dir()))
                .collect::<Option<Vec<_>>>()?,
        ),
    };
    if let Some(ids) = &scope_ids {
        // A private or hidden scope is searched explicitly by walking.
        if ids
            .iter()
            .any(|&d| ix.node(d).has(flags::PRIVATE) || ix.node(d).has(flags::IN_HIDDEN))
        {
            return None;
        }
    }
    let mut skip = flags::DIR | flags::SPECIAL | flags::SYMLINK | flags::DELETED | flags::ROOT;
    if !opts.hidden {
        skip |= flags::IN_HIDDEN;
    }
    if !opts.include_private {
        skip |= flags::PRIVATE;
    }
    let mut git = GitMemo {
        ix: &ix,
        stacks: HashMap::new(),
        ignored: HashMap::new(),
    };
    let mut scope_memo: HashMap<u32, bool> = HashMap::new();
    let mut out = Vec::new();
    for (i, n) in ix.nodes().iter().enumerate() {
        if n.flags & skip != 0 || n.size > opts.max_size {
            continue;
        }
        let id = i as u32;
        let fresh = cix.is_fresh(id, n);
        if fresh && !cands.contains(&id) {
            continue;
        }
        let name = ix.name_of(n);
        if !may_have_text(Kind::from_u8(n.kind), name, opts.documents) || !opts.name_ok(name) {
            continue;
        }
        if let Some(ids) = &scope_ids {
            if !in_scope(&ix, n.parent, ids, &mut scope_memo) {
                continue;
            }
        }
        if opts.gitignore && git.is_ignored(id) {
            continue;
        }
        out.push(IxFile {
            path: ix.path(id),
            name: name.to_vec(),
            mtime: n.mtime,
            size: n.size,
        });
    }
    Some(out)
}

fn in_scope(ix: &Index, dir: u32, roots: &[u32], memo: &mut HashMap<u32, bool>) -> bool {
    if dir == NONE {
        return false;
    }
    if let Some(&v) = memo.get(&dir) {
        return v;
    }
    let v = roots.contains(&dir) || in_scope(ix, ix.node(dir).parent, roots, memo);
    memo.insert(dir, v);
    v
}

/// Streams results from worker threads to the sink, batching by time.
struct Emitter<'a> {
    generation: u64,
    sink: &'a Mutex<GrepSink>,
    cancel: &'a AtomicBool,
}

impl Emitter<'_> {
    fn pump(
        &self,
        rx: crossbeam_channel::Receiver<FileMatches>,
        counters: &Counters,
        started: Instant,
        used_index: bool,
    ) {
        let mut pending = Vec::new();
        let mut last = Instant::now();
        let stats = |c: &Counters| GrepStats {
            files_searched: c.files.load(Ordering::Relaxed),
            bytes_searched: c.bytes.load(Ordering::Relaxed),
            files_matched: c.matched_files.load(Ordering::Relaxed),
            matches: c.matches.load(Ordering::Relaxed) as u64,
            used_content_index: used_index,
            elapsed: started.elapsed(),
        };
        loop {
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(f) => pending.push(f),
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            if !pending.is_empty()
                && last.elapsed() >= Duration::from_millis(40)
                && !self.cancel.load(Ordering::Relaxed)
            {
                (self.sink.lock())(GrepBatch {
                    generation: self.generation,
                    files: std::mem::take(&mut pending),
                    done: false,
                    stats: stats(counters),
                    error: None,
                });
                last = Instant::now();
            }
        }
        if !self.cancel.load(Ordering::Relaxed) {
            (self.sink.lock())(GrepBatch {
                generation: self.generation,
                files: pending,
                done: true,
                stats: stats(counters),
                error: None,
            });
        }
    }
}

/// Runs a grep request to completion (on the calling thread, using worker threads).
pub(crate) fn run(
    shared: &Shared,
    q: &GrepQuery,
    scope: &Scope,
    generation: u64,
    cancel: &AtomicBool,
    sink: &Mutex<GrepSink>,
) {
    let started = Instant::now();
    let matcher = match build_matcher(q) {
        Ok(m) => m,
        Err(e) => {
            (sink.lock())(GrepBatch {
                generation,
                files: Vec::new(),
                done: true,
                stats: GrepStats::default(),
                error: Some(e),
            });
            return;
        }
    };
    if q.pattern.is_empty() {
        (sink.lock())(GrepBatch {
            generation,
            files: Vec::new(),
            done: true,
            stats: GrepStats::default(),
            error: None,
        });
        return;
    }
    let opts = Opts::new(q, &shared.cfg);
    let counters = Counters::new();
    let cache = &shared.content.text_cache;
    let emitter = Emitter {
        generation,
        sink,
        cancel,
    };
    let (tx, rx) = crossbeam_channel::unbounded::<FileMatches>();
    let stopped = || cancel.load(Ordering::Relaxed) || counters.stop.load(Ordering::Relaxed);

    if let Some(files) = index_plan(shared, q, &opts, scope) {
        std::thread::scope(|s| {
            s.spawn(|| {
                files.par_iter().for_each_init(
                    || searcher(&opts),
                    |srch, f| {
                        if stopped() {
                            return;
                        }
                        if let Some(m) = search_one(
                            srch, &matcher, &opts, cache, &f.path, &f.name, f.mtime, f.size,
                            &counters,
                        ) {
                            let _ = tx.send(m);
                        }
                    },
                );
                drop(tx);
            });
            emitter.pump(rx, &counters, started, true);
        });
        return;
    }

    let folders: Vec<PathBuf> = match scope {
        Scope::Everywhere => shared.cfg.index.resolved_roots(),
        Scope::Folders(f) => f.clone(),
    };
    let folders: Vec<PathBuf> = folders.into_iter().filter(|f| f.is_dir()).collect();
    if folders.is_empty() {
        drop(tx);
        emitter.pump(rx, &counters, started, false);
        return;
    }
    let explicit_private = folders.iter().any(|f| shared.rules.is_private(f));
    let explicit_hidden = folders.iter().any(|f| {
        f.components()
            .any(|c| c.as_os_str().as_bytes().first() == Some(&b'.'))
    });
    let mut wb = ignore::WalkBuilder::new(&folders[0]);
    for f in &folders[1..] {
        wb.add(f);
    }
    let threads = if shared.cfg.grep.threads > 0 {
        shared.cfg.grep.threads
    } else {
        std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(12)
    };
    let rules = shared.rules.scoped(&folders);
    let skip_private = !(opts.include_private || explicit_private);
    wb.hidden(!(opts.hidden || explicit_hidden))
        .git_ignore(opts.gitignore)
        .git_global(opts.gitignore)
        .git_exclude(opts.gitignore)
        .ignore(opts.gitignore)
        .parents(opts.gitignore)
        .require_git(false)
        .follow_links(false)
        .same_file_system(!shared.cfg.index.cross_filesystems)
        .max_filesize(Some(opts.max_size))
        .threads(threads)
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let name = e.file_name().as_bytes();
            !rules.is_excluded(e.path(), name, is_dir)
                && !(is_dir && rules.is_build_cache_dir(e.path(), name))
                && !(skip_private && rules.is_private(e.path()))
        });
    let walker = wb.build_parallel();
    std::thread::scope(|s| {
        s.spawn(|| {
            walker.run(|| {
                let tx = tx.clone();
                let mut srch = searcher(&opts);
                let (matcher, opts, counters) = (&matcher, &opts, &counters);
                Box::new(move |res| {
                    use ignore::WalkState;
                    if stopped() {
                        return WalkState::Quit;
                    }
                    let Ok(e) = res else {
                        return WalkState::Continue;
                    };
                    if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                        return WalkState::Continue;
                    }
                    let name = e.file_name().as_bytes();
                    if !opts.name_ok(name) {
                        return WalkState::Continue;
                    }
                    let kind = crate::kind::classify(name, false);
                    if !may_have_text(kind, name, opts.documents) {
                        return WalkState::Continue;
                    }
                    let Ok(meta) = e.metadata() else {
                        return WalkState::Continue;
                    };
                    use std::os::unix::fs::MetadataExt;
                    if let Some(m) = search_one(
                        &mut srch,
                        matcher,
                        opts,
                        cache,
                        e.path(),
                        name,
                        meta.mtime() * 1_000_000_000 + meta.mtime_nsec(),
                        meta.len(),
                        counters,
                    ) {
                        let _ = tx.send(m);
                    }
                    WalkState::Continue
                })
            });
            drop(tx);
        });
        emitter.pump(rx, &counters, started, false);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_long_lines() {
        let text = format!("    {}needle{}   ", "a".repeat(500), "b".repeat(500));
        let start = 504;
        let (l, r) = trim_line(&text, vec![start..start + 6], 100);
        assert!(l.len() <= 100);
        assert_eq!(&l[r[0].clone()], "needle");
        let (l2, r2) = trim_line("   x = needle;  ", vec![7..13], 100);
        assert_eq!(l2, "x = needle;");
        assert_eq!(&l2[r2[0].clone()], "needle");
    }

    #[test]
    fn literals_for_index() {
        assert_eq!(
            required_literals(&GrepQuery::literal("foo bar")),
            vec!["foo bar"]
        );
        assert_eq!(
            required_literals(&GrepQuery {
                pattern: "a  b".into(),
                mode: GrepMode::Fuzzy,
                ..Default::default()
            }),
            vec!["a", "b"]
        );
        assert!(required_literals(&GrepQuery::regex("fo+")).is_empty());
        assert_eq!(required_literals(&GrepQuery::regex("plain")), vec!["plain"]);
    }
}
