//! Query execution over the index (parallel scan) and over live directory walks.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ops::Range;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rayon::prelude::*;

use super::matcher::{TextMatcher, merge_ranges};
use super::{EntryType, Expr, Location, Perm, Pred, Query, QueryOptions, SortOrder, TextField};
use crate::config::Config;
use crate::index::{Index, NONE, Node, flags};
use crate::kind::{self, Kind};
use crate::sys::{self, Creds};

/// One search result.
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub path: PathBuf,
    /// Display name (lossy UTF-8).
    pub name: String,
    /// Byte ranges of `name` to highlight.
    pub name_ranges: Vec<Range<usize>>,
    /// Byte ranges of the path (lossy UTF-8) to highlight, for path patterns.
    pub path_ranges: Vec<Range<usize>>,
    pub is_dir: bool,
    pub is_symlink: bool,
    /// Bytes (0 for folders).
    pub size: u64,
    /// Unix seconds.
    pub modified: i64,
    /// Birth time when known, else status-change time (Unix seconds).
    pub created: i64,
    pub kind: Kind,
    pub score: i64,
}

/// Where results came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultSource {
    Index,
    /// A live walk of folders outside the index.
    Live,
}

/// A batch of results delivered to a query sink.
#[derive(Clone, Debug)]
pub struct ResultBatch {
    /// The query's generation (from its handle).
    pub generation: u64,
    pub hits: Vec<Hit>,
    /// Discard previously delivered hits before appending these.
    pub replace: bool,
    /// These hits are not final (early partial results); a `replace` batch follows.
    pub provisional: bool,
    /// Matches found so far (may exceed the number of delivered hits).
    pub total: usize,
    /// No more batches follow.
    pub done: bool,
    pub elapsed: Duration,
    pub source: ResultSource,
    /// False while the initial crawl is still running (results may be incomplete).
    pub index_complete: bool,
    pub warnings: Vec<String>,
}

/// Receives result batches (called from a worker thread).
pub type ResultSink = Box<dyn FnMut(ResultBatch) + Send>;

enum CExpr {
    All,
    Nothing,
    And(Vec<CExpr>),
    Or(Vec<CExpr>),
    Not(Box<CExpr>),
    Text(usize),
    Kind(u32),
    Ext(Vec<Vec<u8>>),
    Size(u64, u64),
    Mtime(i64, i64),
    Btime(i64, i64),
    Tag(String),
    In(usize),
    Perm(Perm),
    Type(EntryType),
    Hidden(bool),
}

impl CExpr {
    fn cost(&self) -> u8 {
        match self {
            CExpr::All | CExpr::Nothing => 0,
            CExpr::Kind(_)
            | CExpr::Size(..)
            | CExpr::Mtime(..)
            | CExpr::Btime(..)
            | CExpr::Perm(_)
            | CExpr::Type(_)
            | CExpr::Hidden(_) => 1,
            CExpr::Ext(_) => 2,
            CExpr::Text(_) => 3,
            CExpr::In(_) => 4,
            CExpr::Tag(_) => 9,
            CExpr::Not(e) => e.cost(),
            CExpr::And(v) | CExpr::Or(v) => v.iter().map(|e| e.cost()).max().unwrap_or(0),
        }
    }
}

/// A query compiled for execution.
pub(crate) struct Compiled {
    expr: CExpr,
    pub matchers: Vec<TextMatcher>,
    /// Matchers used for highlighting (not under a negation).
    highlight: Vec<usize>,
    pub locations: Vec<Location>,
    pub include_hidden: bool,
    tags_key: String,
    pub options: QueryOptions,
    pub has_path_terms: bool,
}

struct Builder {
    matchers: Vec<TextMatcher>,
    highlight: Vec<usize>,
    locations: Vec<Location>,
    has_path_terms: bool,
}

impl Builder {
    fn build(&mut self, e: &Expr, negated: bool) -> CExpr {
        match e {
            Expr::All => CExpr::All,
            Expr::And(v) => {
                let mut parts: Vec<CExpr> = v.iter().map(|e| self.build(e, negated)).collect();
                parts.sort_by_key(|p| p.cost());
                CExpr::And(parts)
            }
            Expr::Or(v) => CExpr::Or(v.iter().map(|e| self.build(e, negated)).collect()),
            Expr::Not(inner) => CExpr::Not(Box::new(self.build(inner, !negated))),
            Expr::Pred(p) => match p {
                Pred::Text(field, pat) => match TextMatcher::new(*field, pat) {
                    Ok(m) => {
                        if *field == TextField::Path {
                            self.has_path_terms = true;
                        }
                        self.matchers.push(m);
                        let i = self.matchers.len() - 1;
                        if !negated {
                            self.highlight.push(i);
                        }
                        CExpr::Text(i)
                    }
                    Err(_) => CExpr::Nothing,
                },
                Pred::Kind(ks) => CExpr::Kind(ks.iter().fold(0u32, |m, k| m | (1 << *k as u8))),
                Pred::Ext(es) => CExpr::Ext(es.iter().map(|e| e.as_bytes().to_vec()).collect()),
                Pred::Size(lo, hi) => CExpr::Size(*lo, *hi),
                Pred::Modified(lo, hi) => CExpr::Mtime(*lo, *hi),
                Pred::Created(lo, hi) => CExpr::Btime(*lo, *hi),
                Pred::Tag(t) => CExpr::Tag(t.clone()),
                Pred::In(l) => {
                    self.locations.push(l.clone());
                    CExpr::In(self.locations.len() - 1)
                }
                Pred::Perm(p) => CExpr::Perm(*p),
                Pred::Type(t) => CExpr::Type(*t),
                Pred::Hidden(h) => CExpr::Hidden(*h),
            },
        }
    }
}

impl Compiled {
    pub(crate) fn new(q: &Query, cfg: &Config) -> Compiled {
        let mut b = Builder {
            matchers: Vec::new(),
            highlight: Vec::new(),
            locations: Vec::new(),
            has_path_terms: false,
        };
        let expr = b.build(&q.expr, false);
        Compiled {
            expr,
            matchers: b.matchers,
            highlight: b.highlight,
            locations: b.locations,
            include_hidden: q.include_hidden(cfg.query.include_hidden),
            tags_key: cfg.query.tags_xattr.clone(),
            options: q.options.clone(),
            has_path_terms: b.has_path_terms,
        }
    }

    /// Highlight ranges for a hit's name and path.
    pub(crate) fn ranges(&self, name: &str, path: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
        let mut nr = Vec::new();
        let mut pr = Vec::new();
        for &i in &self.highlight {
            let m = &self.matchers[i];
            match m.field {
                TextField::Name => nr.extend(m.ranges(name)),
                TextField::Path => pr.extend(m.ranges(path)),
            }
        }
        (merge_ranges(nr), merge_ranges(pr))
    }
}

/// What the evaluator needs to know about a candidate.
trait Cand {
    fn name(&self) -> &[u8];
    fn lower(&self) -> &[u8];
    fn is_dir(&self) -> bool;
    fn is_symlink(&self) -> bool;
    fn size(&self) -> u64;
    fn mtime(&self) -> i64;
    fn btime(&self) -> i64;
    fn kind(&self) -> Kind;
    /// (read, write, exec) for the current user.
    fn perm(&self) -> (bool, bool, bool);
    fn in_hidden(&self) -> bool;
    fn path(&self) -> PathBuf;
    fn in_location(&self, i: usize) -> bool;
}

fn lower_vec(b: &[u8]) -> Vec<u8> {
    if b.is_ascii() {
        b.to_ascii_lowercase()
    } else {
        match std::str::from_utf8(b) {
            Ok(s) => s.to_lowercase().into_bytes(),
            Err(_) => b.to_ascii_lowercase(),
        }
    }
}

fn ext_matches(lower: &[u8], exts: &[Vec<u8>]) -> bool {
    exts.iter().any(|e| {
        lower.len() > e.len() + 1
            && lower.ends_with(e)
            && lower[lower.len() - e.len() - 1] == b'.'
            && lower.len() - e.len() - 1 > 0
    })
}

fn eval<C: Cand>(e: &CExpr, c: &C, comp: &Compiled) -> Option<i32> {
    let ok = |b: bool| if b { Some(0) } else { None };
    match e {
        CExpr::All => Some(0),
        CExpr::Nothing => None,
        CExpr::And(v) => {
            let mut sum = 0i32;
            for p in v {
                sum = sum.saturating_add(eval(p, c, comp)?);
            }
            Some(sum)
        }
        CExpr::Or(v) => v.iter().filter_map(|p| eval(p, c, comp)).max(),
        CExpr::Not(inner) => ok(eval(inner, c, comp).is_none()),
        CExpr::Text(i) => {
            let m = &comp.matchers[*i];
            match m.field {
                TextField::Name => m.score(c.name(), c.lower()),
                TextField::Path => {
                    let p = c.path();
                    let b = p.as_os_str().as_bytes();
                    if m.case_sensitive() {
                        m.score(b, b)
                    } else {
                        m.score(b, &lower_vec(b))
                    }
                }
            }
        }
        CExpr::Kind(mask) => ok(mask & (1 << c.kind() as u8) != 0),
        CExpr::Ext(exts) => ok(!c.is_dir() && ext_matches(c.lower(), exts)),
        CExpr::Size(lo, hi) => ok(!c.is_dir() && (*lo..=*hi).contains(&c.size())),
        CExpr::Mtime(lo, hi) => ok((*lo..*hi).contains(&c.mtime())),
        CExpr::Btime(lo, hi) => ok((*lo..*hi).contains(&c.btime())),
        CExpr::Tag(t) => ok(sys::read_tags(&c.path(), &comp.tags_key)
            .iter()
            .any(|x| x.to_lowercase() == *t)),
        CExpr::In(i) => ok(c.in_location(*i)),
        CExpr::Perm(p) => {
            let (r, w, x) = c.perm();
            ok((!p.read || r) && (!p.write || w) && (!p.exec || (x && !c.is_dir())))
        }
        CExpr::Type(t) => ok(match t {
            EntryType::File => !c.is_dir() && !c.is_symlink(),
            EntryType::Folder => c.is_dir(),
            EntryType::Symlink => c.is_symlink(),
        }),
        CExpr::Hidden(h) => ok(c.in_hidden() == *h),
    }
}

/// Ranking boosts on top of the match score.
fn boosts(
    mtime: i64,
    depth: usize,
    in_hidden: bool,
    user_dir: bool,
    frecency: f32,
    now: i64,
) -> i64 {
    let age = now - mtime;
    let recency = if age < 86400 {
        60
    } else if age < 7 * 86400 {
        40
    } else if age < 30 * 86400 {
        25
    } else if age < 365 * 86400 {
        10
    } else {
        0
    };
    let depth_pen = (depth as i64 * 3).min(60);
    recency - depth_pen - if in_hidden { 80 } else { 0 }
        + if user_dir { 25 } else { 0 }
        + frecency as i64
}

/// Lazily-filled "is below one of these directories" memo over node ids.
struct AncestorMemo {
    memo: Vec<AtomicU8>,
}

impl AncestorMemo {
    fn new(n: usize) -> AncestorMemo {
        let mut memo = Vec::with_capacity(n);
        memo.resize_with(n, || AtomicU8::new(0));
        AncestorMemo { memo }
    }

    /// Whether some strict ancestor of `id` satisfies `pred`.
    fn below(&self, ix: &Index, id: u32, pred: &dyn Fn(u32) -> bool) -> bool {
        let mut chain: [u32; 32] = [0; 32];
        let mut len = 0;
        let mut cur = ix.node(id).parent;
        let result = loop {
            if cur == NONE {
                break false;
            }
            match self.memo[cur as usize].load(Ordering::Relaxed) {
                1 => break true,
                2 => break false,
                _ => {}
            }
            if pred(cur) {
                self.memo[cur as usize].store(1, Ordering::Relaxed);
                break true;
            }
            if len < chain.len() {
                chain[len] = cur;
                len += 1;
            }
            cur = ix.node(cur).parent;
        };
        let v = if result { 1 } else { 2 };
        for &c in &chain[..len] {
            self.memo[c as usize].store(v, Ordering::Relaxed);
        }
        result
    }
}

enum IxLoc {
    Node(u32),
    Missing,
    Named(Vec<u8>),
}

struct IxCand<'a> {
    ix: &'a Index,
    id: u32,
    n: &'a Node,
    locs: &'a [IxLoc],
    memos: &'a [AncestorMemo],
}

impl Cand for IxCand<'_> {
    fn name(&self) -> &[u8] {
        self.ix.name_of(self.n)
    }
    fn lower(&self) -> &[u8] {
        self.ix.lower_of(self.n)
    }
    fn is_dir(&self) -> bool {
        self.n.is_dir()
    }
    fn is_symlink(&self) -> bool {
        self.n.has(flags::SYMLINK)
    }
    fn size(&self) -> u64 {
        self.n.file_size()
    }
    fn mtime(&self) -> i64 {
        self.n.mtime_secs()
    }
    fn btime(&self) -> i64 {
        self.n.btime
    }
    fn kind(&self) -> Kind {
        Kind::from_u8(self.n.kind)
    }
    fn perm(&self) -> (bool, bool, bool) {
        (
            self.n.has(flags::READ),
            self.n.has(flags::WRITE),
            self.n.has(flags::EXEC),
        )
    }
    fn in_hidden(&self) -> bool {
        self.n.has(flags::IN_HIDDEN)
    }
    fn path(&self) -> PathBuf {
        self.ix.path(self.id)
    }
    fn in_location(&self, i: usize) -> bool {
        match &self.locs[i] {
            IxLoc::Missing => false,
            IxLoc::Node(t) => {
                let t = *t;
                self.memos[i].below(self.ix, self.id, &|d| d == t)
            }
            IxLoc::Named(name) => self.memos[i].below(self.ix, self.id, &|d| {
                self.ix.lower(d) == name.as_slice()
                    || self.ix.display_name(d).eq_ignore_ascii_case(name)
            }),
        }
    }
}

/// Per-query execution context.
pub(crate) struct RunCtx<'a> {
    pub generation: u64,
    pub cancel: &'a AtomicBool,
    pub sink: &'a Mutex<ResultSink>,
    pub started: Instant,
    pub limit: usize,
    pub batch: usize,
    pub now: i64,
    pub frecency: &'a HashMap<u32, f32>,
    pub user_dirs: &'a [PathBuf],
    pub index_complete: bool,
    pub warnings: &'a [String],
}

impl RunCtx<'_> {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn emit(
        &self,
        hits: Vec<Hit>,
        replace: bool,
        provisional: bool,
        total: usize,
        done: bool,
        source: ResultSource,
    ) {
        if self.cancelled() {
            return;
        }
        let b = ResultBatch {
            generation: self.generation,
            hits,
            replace,
            provisional,
            total,
            done,
            elapsed: self.started.elapsed(),
            source,
            index_complete: self.index_complete,
            warnings: if replace {
                self.warnings.to_vec()
            } else {
                Vec::new()
            },
        };
        (self.sink.lock())(b);
    }

    /// Delivers ranked hits in batches (first replaces, last is `done`).
    fn emit_ranked(&self, hits: Vec<Hit>, total: usize, source: ResultSource) {
        if hits.is_empty() {
            self.emit(Vec::new(), true, false, total, true, source);
            return;
        }
        let n = hits.len();
        let mut it = hits.into_iter().peekable();
        let mut first = true;
        let mut sent = 0;
        while it.peek().is_some() {
            let chunk: Vec<Hit> = it.by_ref().take(self.batch.max(1)).collect();
            sent += chunk.len();
            self.emit(chunk, first, false, total, sent == n, source);
            first = false;
        }
    }
}

/// Orders (score, name, mtime, …) according to the sort option.
fn compare(o: &QueryOptions, a: &RankKey, b: &RankKey) -> std::cmp::Ordering {
    use std::cmp::Ordering as O;
    let ord = match o.sort {
        SortOrder::Relevance => b.score.cmp(&a.score).then(a.name_len.cmp(&b.name_len)),
        SortOrder::Name => a.name.cmp(&b.name),
        SortOrder::Modified => b.mtime.cmp(&a.mtime),
        SortOrder::Created => b.btime.cmp(&a.btime),
        SortOrder::Size => b.size.cmp(&a.size),
        SortOrder::Kind => a.kind.cmp(&b.kind).then_with(|| a.name.cmp(&b.name)),
    };
    let ord = if ord == O::Equal {
        a.name.cmp(&b.name).then(a.tiebreak.cmp(&b.tiebreak))
    } else {
        ord
    };
    if o.reverse { ord.reverse() } else { ord }
}

struct RankKey<'a> {
    score: i64,
    name_len: usize,
    name: Cow<'a, [u8]>,
    mtime: i64,
    btime: i64,
    size: u64,
    kind: u8,
    tiebreak: u64,
}

fn user_dir_ids(ix: &Index, dirs: &[PathBuf]) -> Vec<u32> {
    dirs.iter().filter_map(|d| ix.lookup(d)).collect()
}

/// Runs a query over the index. `scope`: node ids to restrict to (None = everything).
pub(crate) fn run_indexed(ix: &Index, comp: &Compiled, scope: Option<&[u32]>, ctx: &RunCtx) {
    let nodes = ix.nodes();
    let n = nodes.len();
    let locs: Vec<IxLoc> = comp
        .locations
        .iter()
        .map(|l| match l {
            Location::Path(p) => ix.lookup(p).map(IxLoc::Node).unwrap_or(IxLoc::Missing),
            Location::FolderNamed(s) => IxLoc::Named(s.as_bytes().to_vec()),
        })
        .collect();
    let memos: Vec<AncestorMemo> = locs.iter().map(|_| AncestorMemo::new(n)).collect();
    let scope_memo = scope.map(|_| AncestorMemo::new(n));
    let udirs = user_dir_ids(ix, ctx.user_dirs);
    let user_memo = AncestorMemo::new(n);
    // Searching inside a hidden folder implies wanting its (hidden) contents.
    let mut include_hidden = comp.include_hidden;
    if let Some(s) = scope {
        if s.iter().any(|&d| ix.node(d).has(flags::IN_HIDDEN)) {
            include_hidden = true;
        }
    }
    for l in &locs {
        if let IxLoc::Node(d) = l {
            if ix.node(*d).has(flags::IN_HIDDEN) {
                include_hidden = true;
            }
        }
    }
    let mut skip = flags::DELETED | flags::ROOT;
    if !include_hidden {
        skip |= flags::IN_HIDDEN;
    }
    let in_scope = |id: u32| -> bool {
        match (scope, &scope_memo) {
            (Some(s), Some(m)) => m.below(ix, id, &|d| s.contains(&d)),
            _ => true,
        }
    };
    let scan = |range: Range<usize>| -> Vec<(u32, i32)> {
        const CHUNK: usize = 16 * 1024;
        let starts: Vec<usize> = (range.start..range.end).step_by(CHUNK).collect();
        starts
            .into_par_iter()
            .flat_map_iter(|s| {
                let mut out = Vec::new();
                if ctx.cancelled() {
                    return out.into_iter();
                }
                let e = (s + CHUNK).min(range.end);
                for (i, node) in nodes[s..e].iter().enumerate() {
                    if node.flags & skip != 0 {
                        continue;
                    }
                    let id = (s + i) as u32;
                    let c = IxCand {
                        ix,
                        id,
                        n: node,
                        locs: &locs,
                        memos: &memos,
                    };
                    if let Some(score) = eval(&comp.expr, &c, comp) {
                        if in_scope(id) {
                            out.push((id, score));
                        }
                    }
                }
                out.into_iter()
            })
            .collect()
    };
    let rank = |hits: &[(u32, i32)], limit: usize| -> Vec<(u32, i64)> {
        let mut keyed: Vec<(u32, i64)> = hits
            .par_iter()
            .map(|&(id, s)| {
                let nd = ix.node(id);
                let fre = if nd.has(flags::FRECENT) {
                    ctx.frecency.get(&id).copied().unwrap_or(0.0)
                } else {
                    0.0
                };
                let ud = !udirs.is_empty() && user_memo.below(ix, id, &|d| udirs.contains(&d));
                (
                    id,
                    s as i64
                        + boosts(
                            nd.mtime_secs(),
                            nd.depth as usize,
                            nd.has(flags::IN_HIDDEN),
                            ud,
                            fre,
                            ctx.now,
                        ),
                )
            })
            .collect();
        let key = |&(id, score): &(u32, i64)| {
            let nd = ix.node(id);
            RankKey {
                score,
                name_len: nd.name_len as usize,
                name: Cow::Borrowed(ix.lower_of(nd)),
                mtime: nd.mtime,
                btime: nd.btime,
                size: nd.file_size(),
                kind: nd.kind,
                tiebreak: id as u64,
            }
        };
        let cmp = |a: &(u32, i64), b: &(u32, i64)| compare(&comp.options, &key(a), &key(b));
        if keyed.len() > limit && limit > 0 {
            keyed.select_nth_unstable_by(limit - 1, cmp);
            keyed.truncate(limit);
        }
        keyed.par_sort_unstable_by(cmp);
        keyed
    };
    let to_hits = |ranked: &[(u32, i64)]| -> Vec<Hit> {
        ranked
            .par_iter()
            .map(|&(id, score)| {
                let nd = ix.node(id);
                let path = ix.path(id);
                let name = String::from_utf8_lossy(ix.display_name(id)).into_owned();
                let path_s = if comp.has_path_terms {
                    path.to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                let (name_ranges, path_ranges) = comp.ranges(&name, &path_s);
                Hit {
                    path,
                    name,
                    name_ranges,
                    path_ranges,
                    is_dir: nd.is_dir(),
                    is_symlink: nd.has(flags::SYMLINK),
                    size: nd.file_size(),
                    modified: nd.mtime_secs(),
                    created: nd.btime,
                    kind: Kind::from_u8(nd.kind),
                    score,
                }
            })
            .collect()
    };
    let limit = ctx.limit;
    // Large indexes: scan a first slice (mostly shallow entries, crawled first) and deliver
    // provisional results before scanning the rest.
    let split = if n > 200_000 { n / 8 } else { 0 };
    let mut hits = Vec::new();
    if split > 0 {
        hits = scan(0..split);
        if ctx.cancelled() {
            return;
        }
        if !hits.is_empty() {
            let top = rank(&hits, ctx.batch.min(limit.max(1)));
            ctx.emit(
                to_hits(&top),
                true,
                true,
                hits.len(),
                false,
                ResultSource::Index,
            );
        }
    }
    let rest = scan(split..n);
    if ctx.cancelled() {
        return;
    }
    hits.extend(rest);
    let total = hits.len();
    let ranked = rank(&hits, limit);
    if ctx.cancelled() {
        return;
    }
    ctx.emit_ranked(to_hits(&ranked), total, ResultSource::Index);
}

struct LiveCand<'a> {
    path: &'a Path,
    name: &'a [u8],
    lower: Vec<u8>,
    ft: Option<std::fs::FileType>,
    meta: OnceCell<Option<std::fs::Metadata>>,
    in_hidden: bool,
    creds: &'a Creds,
    locs: &'a [Location],
    root: &'a Path,
}

impl LiveCand<'_> {
    fn meta(&self) -> Option<&std::fs::Metadata> {
        self.meta
            .get_or_init(|| std::fs::symlink_metadata(self.path).ok())
            .as_ref()
    }
}

impl Cand for LiveCand<'_> {
    fn name(&self) -> &[u8] {
        self.name
    }
    fn lower(&self) -> &[u8] {
        &self.lower
    }
    fn is_dir(&self) -> bool {
        self.ft.map(|f| f.is_dir()).unwrap_or(false)
    }
    fn is_symlink(&self) -> bool {
        self.ft.map(|f| f.is_symlink()).unwrap_or(false)
    }
    fn size(&self) -> u64 {
        self.meta().map(|m| m.len()).unwrap_or(0)
    }
    fn mtime(&self) -> i64 {
        self.meta().map(|m| m.mtime()).unwrap_or(0)
    }
    fn btime(&self) -> i64 {
        self.meta()
            .map(|m| {
                m.created()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(m.ctime())
            })
            .unwrap_or(0)
    }
    fn kind(&self) -> Kind {
        if self.is_dir() {
            return Kind::Folder;
        }
        let (_, _, x) = self.perm();
        kind::classify(self.name, x)
    }
    fn perm(&self) -> (bool, bool, bool) {
        match self.meta() {
            Some(m) => self.creds.access(m.mode(), m.uid(), m.gid()),
            None => (false, false, false),
        }
    }
    fn in_hidden(&self) -> bool {
        self.in_hidden
    }
    fn path(&self) -> PathBuf {
        self.path.to_path_buf()
    }
    fn in_location(&self, i: usize) -> bool {
        match &self.locs[i] {
            Location::Path(p) => self.path != p && self.path.starts_with(p),
            Location::FolderNamed(n) => {
                let parent = self.path.parent().unwrap_or(Path::new("/"));
                let _ = self.root;
                parent
                    .components()
                    .any(|c| c.as_os_str().to_string_lossy().to_lowercase() == *n)
            }
        }
    }
}

/// Live search: walks `folders` in parallel, streaming results, then delivers a final ranking.
pub(crate) fn run_live(
    cfg: &Config,
    rules: &crate::exclude::Rules,
    creds: &Creds,
    comp: &Compiled,
    folders: &[PathBuf],
    ctx: &RunCtx,
) {
    if folders.is_empty() {
        ctx.emit(Vec::new(), true, false, 0, true, ResultSource::Live);
        return;
    }
    let mut include_hidden = comp.include_hidden;
    if folders.iter().any(|f| {
        f.components()
            .any(|c| c.as_os_str().as_bytes().first() == Some(&b'.'))
    }) {
        include_hidden = true;
    }
    let gitignore = cfg.index.respect_gitignore;
    let rules = &rules.scoped(folders);
    let mut wb = ignore::WalkBuilder::new(&folders[0]);
    for f in &folders[1..] {
        wb.add(f);
    }
    let rules_f = rules.clone();
    wb.hidden(!include_hidden)
        .git_ignore(gitignore)
        .git_global(gitignore)
        .git_exclude(gitignore)
        .ignore(gitignore)
        .parents(gitignore)
        .require_git(false)
        .follow_links(false)
        .same_file_system(!cfg.index.cross_filesystems)
        .threads(
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(12),
        )
        .filter_entry(move |e| {
            if e.depth() == 0 {
                return true;
            }
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            let name = e.file_name().as_bytes();
            !rules_f.is_excluded(e.path(), name, is_dir)
                && !(is_dir && rules_f.is_build_cache_dir(e.path(), name))
        });
    let walker = wb.build_parallel();
    let (tx, rx) = crossbeam_channel::unbounded::<(i64, Hit)>();
    let locs = &comp.locations;
    let collected: Vec<(i64, Hit)> = std::thread::scope(|s| {
        s.spawn(|| {
            walker.run(|| {
                let tx = tx.clone();
                Box::new(move |res| {
                    use ignore::WalkState;
                    if ctx.cancelled() {
                        return WalkState::Quit;
                    }
                    let Ok(entry) = res else {
                        return WalkState::Continue;
                    };
                    if entry.depth() == 0 {
                        return WalkState::Continue;
                    }
                    let path = entry.path();
                    let name = entry.file_name().as_bytes();
                    let root = folders
                        .iter()
                        .find(|f| path.starts_with(f))
                        .map(|p| p.as_path())
                        .unwrap_or(Path::new("/"));
                    let in_hidden = path
                        .strip_prefix(root)
                        .map(|r| {
                            r.components()
                                .any(|c| c.as_os_str().as_bytes().first() == Some(&b'.'))
                        })
                        .unwrap_or(false);
                    let c = LiveCand {
                        path,
                        name,
                        lower: lower_vec(name),
                        ft: entry.file_type(),
                        meta: OnceCell::new(),
                        in_hidden,
                        creds,
                        locs,
                        root,
                    };
                    if let Some(score) = eval(&comp.expr, &c, comp) {
                        let display = String::from_utf8_lossy(name).into_owned();
                        let path_s = if comp.has_path_terms {
                            path.to_string_lossy().into_owned()
                        } else {
                            String::new()
                        };
                        let (name_ranges, path_ranges) = comp.ranges(&display, &path_s);
                        let mtime = c.mtime();
                        let hit = Hit {
                            path: path.to_path_buf(),
                            name: display,
                            name_ranges,
                            path_ranges,
                            is_dir: c.is_dir(),
                            is_symlink: c.is_symlink(),
                            size: if c.is_dir() { 0 } else { c.size() },
                            modified: mtime,
                            created: c.btime(),
                            kind: c.kind(),
                            score: 0,
                        };
                        let total = score as i64
                            + boosts(mtime, entry.depth(), in_hidden, false, 0.0, ctx.now);
                        let _ = tx.send((total, hit));
                    }
                    WalkState::Continue
                })
            });
            drop(tx);
        });
        // Stream provisional appends while walking.
        let mut all: Vec<(i64, Hit)> = Vec::new();
        let mut pending: Vec<Hit> = Vec::new();
        let mut last = Instant::now();
        let mut first = true;
        loop {
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok((score, mut hit)) => {
                    hit.score = score;
                    if all.len() < 200_000 {
                        if pending.len() < ctx.limit.max(1) {
                            pending.push(hit.clone());
                        }
                        all.push((score, hit));
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
            }
            if !pending.is_empty()
                && (last.elapsed() > Duration::from_millis(50) || pending.len() >= ctx.batch)
                && all.len() <= ctx.limit
            {
                ctx.emit(
                    std::mem::take(&mut pending),
                    first,
                    true,
                    all.len(),
                    false,
                    ResultSource::Live,
                );
                first = false;
                last = Instant::now();
            }
        }
        all
    });
    if ctx.cancelled() {
        return;
    }
    let total = collected.len();
    let mut keyed: Vec<(i64, Hit)> = collected;
    let key = |h: &(i64, Hit)| RankKey {
        score: h.0,
        name_len: h.1.name.len(),
        name: Cow::Owned(lower_vec(h.1.name.as_bytes())),
        mtime: h.1.modified,
        btime: h.1.created,
        size: h.1.size,
        kind: h.1.kind as u8,
        tiebreak: 0,
    };
    keyed.sort_by(|a, b| {
        compare(&comp.options, &key(a), &key(b)).then_with(|| a.1.path.cmp(&b.1.path))
    });
    keyed.truncate(ctx.limit.max(1));
    ctx.emit_ranked(
        keyed.into_iter().map(|(_, h)| h).collect(),
        total,
        ResultSource::Live,
    );
}

/// Standard user folders that get a ranking boost.
pub(crate) fn default_user_dirs() -> Vec<PathBuf> {
    let home = crate::paths::home();
    let mut v: Vec<PathBuf> = [
        "Desktop",
        "Documents",
        "Downloads",
        "Pictures",
        "Music",
        "Videos",
        "Projects",
        "Developer",
        "Development",
        "src",
        "code",
    ]
    .iter()
    .map(|d| home.join(d))
    .collect();
    // XDG user-dirs (localised names).
    let conf = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if let Ok(s) = std::fs::read_to_string(conf.join("user-dirs.dirs")) {
        for line in s.lines() {
            let Some((_, val)) = line.split_once('=') else {
                continue;
            };
            let val = val.trim().trim_matches('"');
            let p = if let Some(rest) = val.strip_prefix("$HOME/") {
                home.join(rest)
            } else {
                PathBuf::from(val)
            };
            if p.is_absolute() && p != home && !v.contains(&p) {
                v.push(p);
            }
        }
    }
    v
}
