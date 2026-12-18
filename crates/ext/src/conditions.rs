//! When an action applies. Every source maps its own rules onto [`Conditions`]; matching is pure
//! (no I/O) and precompiled, so building a context menu costs microseconds.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

use crate::model::{Context, Item};
use crate::template::CommandTemplate;

/// Which kinds of target an action is offered for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Kinds {
    /// Selections of files (every selected item must be a file, unless `folders` is also set).
    pub files: bool,
    /// Selections of folders.
    pub folders: bool,
    /// The folder background (no selection); the folder itself is the target.
    pub background: bool,
}

impl Kinds {
    pub const ALL: Kinds = Kinds { files: true, folders: true, background: true };
    pub const ITEMS: Kinds = Kinds { files: true, folders: true, background: false };
}

impl Default for Kinds {
    fn default() -> Self {
        Kinds::ITEMS
    }
}

/// Thunar's file-type checkboxes (only files are classified; folders use `Kinds::folders`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileClasses {
    pub audio: bool,
    pub image: bool,
    pub text: bool,
    pub video: bool,
    /// Any other file.
    pub other: bool,
}

impl FileClasses {
    fn allows(&self, item: &Item) -> bool {
        let m = item.mime.as_str();
        if m.starts_with("audio/") {
            self.audio
        } else if m.starts_with("image/") {
            self.image
        } else if m.starts_with("video/") {
            self.video
        } else if m.starts_with("text/") || item.mime_parents.iter().any(|p| p == "text/plain") {
            self.text
        } else {
            self.other
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MimePat {
    Any,
    AllFiles,
    Wild(String),
    Exact(String),
}

impl MimePat {
    fn parse(s: &str) -> Option<MimePat> {
        let s = s.trim().to_ascii_lowercase();
        Some(match s.as_str() {
            "" => return None,
            "*" | "*/*" | "all/all" => MimePat::Any,
            "all/allfiles" => MimePat::AllFiles,
            _ if s.contains('*') => MimePat::Wild(s),
            _ => MimePat::Exact(s),
        })
    }

    fn matches_one(&self, mime: &str, is_dir: bool) -> bool {
        match self {
            MimePat::Any => true,
            MimePat::AllFiles => !is_dir,
            MimePat::Wild(p) => wild_match(p.as_bytes(), mime.as_bytes()),
            MimePat::Exact(m) => {
                m == mime
                    || (!is_dir && m == "application/octet-stream" && !mime.starts_with("inode/"))
                    || (m == "text/plain" && mime.starts_with("text/"))
            }
        }
    }

    fn matches(&self, item: &Item) -> bool {
        let mime = item.mime.to_ascii_lowercase();
        self.matches_one(&mime, item.is_dir) || item.mime_parents.iter().any(|p| self.matches_one(&p.to_ascii_lowercase(), item.is_dir))
    }
}

/// `*` wildcard match (MIME patterns only use `*`).
fn wild_match(p: &[u8], s: &[u8]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some((b'*', rest)) => (0..=s.len()).any(|i| wild_match(rest, &s[i..])),
        Some((c, rest)) => s.first() == Some(c) && wild_match(rest, &s[1..]),
    }
}

/// The conditions under which an action is offered. Constructed by the sources; read through
/// the accessors.
#[derive(Clone, Debug)]
pub struct Conditions {
    pub(crate) kinds: Kinds,
    pub(crate) mime_types: Vec<String>,
    pub(crate) exclude_mime_types: Vec<String>,
    pub(crate) file_classes: Option<FileClasses>,
    pub(crate) name_globs: Vec<String>,
    pub(crate) path_globs: Vec<String>,
    pub(crate) match_case: bool,
    pub(crate) min_count: usize,
    pub(crate) max_count: Option<usize>,
    pub(crate) counts: Option<Vec<usize>>,
    pub(crate) in_git_repo: Option<bool>,
    pub(crate) on_remote: Option<bool>,
    pub(crate) on_removable: Option<bool>,
    pub(crate) test: Option<CommandTemplate>,
    pub(crate) mimes: Vec<MimePat>,
    pub(crate) exclude: Vec<MimePat>,
    pub(crate) names: Option<GlobSet>,
    pub(crate) paths: Option<GlobSet>,
}

impl Default for Conditions {
    fn default() -> Self {
        Conditions {
            kinds: Kinds::ITEMS,
            mime_types: Vec::new(),
            exclude_mime_types: Vec::new(),
            file_classes: None,
            name_globs: Vec::new(),
            path_globs: Vec::new(),
            match_case: false,
            min_count: 0,
            max_count: None,
            counts: None,
            in_git_repo: None,
            on_remote: None,
            on_removable: None,
            test: None,
            mimes: Vec::new(),
            exclude: Vec::new(),
            names: None,
            paths: None,
        }
    }
}

impl Conditions {
    /// Precompile the patterns. Called by the sources after filling the fields; returns a
    /// user-facing reason when a glob is invalid.
    pub(crate) fn compile(mut self) -> Result<Conditions, String> {
        self.mimes = self.mime_types.iter().filter_map(|m| MimePat::parse(m)).collect();
        self.exclude = self.exclude_mime_types.iter().filter_map(|m| MimePat::parse(m)).collect();
        self.names = build_globs(&self.name_globs, self.match_case, false)?;
        let expanded: Vec<String> = self.path_globs.iter().map(|g| crate::model::expand_tilde(g).to_string_lossy().into_owned()).collect();
        self.paths = build_globs(&expanded, self.match_case, true)?;
        Ok(self)
    }

    pub fn kinds(&self) -> Kinds {
        self.kinds
    }
    /// MIME patterns (empty = any type).
    pub fn mime_types(&self) -> &[String] {
        &self.mime_types
    }
    pub fn exclude_mime_types(&self) -> &[String] {
        &self.exclude_mime_types
    }
    pub fn file_classes(&self) -> Option<FileClasses> {
        self.file_classes
    }
    /// Globs on the item name (empty = any name).
    pub fn name_globs(&self) -> &[String] {
        &self.name_globs
    }
    /// Globs on the full path (`**` crosses folders, `*` doesn't).
    pub fn path_globs(&self) -> &[String] {
        &self.path_globs
    }
    /// Allowed number of targets, inclusive.
    pub fn count_range(&self) -> (usize, Option<usize>) {
        (self.min_count, self.max_count)
    }
    /// `Some(true)`: only inside a Git repository; `Some(false)`: only outside.
    pub fn in_git_repo(&self) -> Option<bool> {
        self.in_git_repo
    }
    pub fn on_remote(&self) -> Option<bool> {
        self.on_remote
    }
    pub fn on_removable(&self) -> Option<bool> {
        self.on_removable
    }
    /// The `test` command, if any (exit status 0 = offered).
    pub fn test(&self) -> Option<&CommandTemplate> {
        self.test.as_ref()
    }

    /// Everything except the `test` command. Pure and allocation-free for a selection.
    pub fn matches_static(&self, ctx: &Context) -> bool {
        if ctx.items.is_empty() {
            if !self.kinds.background {
                return false;
            }
        } else if ctx.items.iter().any(|i| if i.is_dir { !self.kinds.folders } else { !self.kinds.files }) {
            return false;
        }
        if self.in_git_repo.is_some_and(|w| w != ctx.in_git_repo) || self.on_remote.is_some_and(|w| w != ctx.on_remote) || self.on_removable.is_some_and(|w| w != ctx.on_removable) {
            return false;
        }
        let n = ctx.items.len().max(1);
        if n < self.min_count || self.max_count.is_some_and(|m| n > m) || self.counts.as_ref().is_some_and(|c| !c.contains(&n)) {
            return false;
        }
        if ctx.items.is_empty() {
            self.target_matches(&crate::model::Item::folder(&ctx.folder))
        } else {
            ctx.items.iter().all(|i| self.target_matches(i))
        }
    }

    fn target_matches(&self, item: &Item) -> bool {
        if !self.mimes.is_empty() && !self.mimes.iter().any(|p| p.matches(item)) {
            return false;
        }
        if self.exclude.iter().any(|p| p.matches(item)) {
            return false;
        }
        if let Some(fc) = &self.file_classes
            && !item.is_dir && !fc.allows(item) {
                return false;
            }
        if let Some(g) = &self.names
            && !g.is_match(&item.name) {
                return false;
            }
        if let Some(g) = &self.paths
            && !g.is_match(&item.path) {
                return false;
            }
        true
    }
}

fn build_globs(globs: &[String], match_case: bool, path: bool) -> Result<Option<GlobSet>, String> {
    let globs: Vec<&String> = globs.iter().filter(|g| !g.trim().is_empty()).collect();
    if globs.is_empty() || (!path && globs.iter().any(|g| g.as_str() == "*")) {
        return Ok(None);
    }
    let mut b = GlobSetBuilder::new();
    for g in globs {
        let glob = GlobBuilder::new(g).case_insensitive(!match_case).literal_separator(path).backslash_escape(true).build().map_err(|e| format!("The pattern “{g}” isn’t valid: {e}."))?;
        b.add(glob);
    }
    b.build().map(Some).map_err(|e| format!("The patterns couldn’t be compiled: {e}."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Context;

    fn file(p: &str, mime: &str) -> Item {
        Item::new(p, false, mime)
    }

    #[test]
    fn mime_wildcards_and_inheritance() {
        let c = Conditions { mime_types: vec!["image/*".into()], ..Default::default() }.compile().unwrap();
        assert!(c.matches_static(&Context::selection("/d", vec![file("/d/a.png", "image/png")])));
        assert!(!c.matches_static(&Context::selection("/d", vec![file("/d/a.png", "image/png"), file("/d/b.txt", "text/plain")])));
        let t = Conditions { mime_types: vec!["text/plain".into()], ..Default::default() }.compile().unwrap();
        assert!(t.matches_static(&Context::selection("/d", vec![file("/d/a.rs", "text/rust")])));
        let mut x = file("/d/a.sh", "application/x-shellscript");
        assert!(!t.matches_static(&Context::selection("/d", vec![x.clone()])));
        x.mime_parents = vec!["text/plain".into()];
        assert!(t.matches_static(&Context::selection("/d", vec![x])));
        let o = Conditions { mime_types: vec!["application/octet-stream".into()], kinds: Kinds::ALL, ..Default::default() }.compile().unwrap();
        assert!(o.matches_static(&Context::selection("/d", vec![file("/d/a", "image/png")])));
        assert!(!o.matches_static(&Context::selection("/d", vec![Item::new("/d/f", true, "inode/directory")])));
        let all = Conditions { mime_types: vec!["all/allfiles".into()], kinds: Kinds::ALL, ..Default::default() }.compile().unwrap();
        assert!(!all.matches_static(&Context::background("/d")));
        let dir = Conditions { mime_types: vec!["inode/directory".into()], kinds: Kinds::ALL, ..Default::default() }.compile().unwrap();
        assert!(dir.matches_static(&Context::background("/d")));
    }

    #[test]
    fn kinds_counts_flags_globs() {
        let c = Conditions { kinds: Kinds { files: true, folders: false, background: false }, name_globs: vec!["*.JPG".into()], min_count: 1, max_count: Some(2), in_git_repo: Some(true), ..Default::default() }.compile().unwrap();
        let mut ctx = Context::selection("/d", vec![file("/d/a.jpg", "image/jpeg")]);
        assert!(!c.matches_static(&ctx), "needs git");
        ctx.in_git_repo = true;
        assert!(c.matches_static(&ctx), "case-insensitive glob");
        ctx.items.push(file("/d/b.jpg", "image/jpeg"));
        ctx.items.push(file("/d/c.jpg", "image/jpeg"));
        assert!(!c.matches_static(&ctx), "max 2");
        ctx.items.truncate(1);
        ctx.items.push(Item::new("/d/x.jpg", true, "inode/directory"));
        assert!(!c.matches_static(&ctx), "folders not allowed");
        let p = Conditions { path_globs: vec!["/home/*/Pictures/**".into()], ..Default::default() }.compile().unwrap();
        assert!(p.matches_static(&Context::selection("/home/u/Pictures/a", vec![file("/home/u/Pictures/a/b.png", "image/png")])));
        assert!(!p.matches_static(&Context::selection("/home/u/x/Pictures", vec![file("/home/u/x/Pictures/b.png", "image/png")])));
        let r = Conditions { on_remote: Some(false), ..Default::default() }.compile().unwrap();
        let mut ctx = Context::selection("/d", vec![file("/d/a", "text/plain")]);
        assert!(r.matches_static(&ctx));
        ctx.on_remote = true;
        assert!(!r.matches_static(&ctx));
        assert!(Conditions { name_globs: vec!["[".into()], ..Default::default() }.compile().is_err());
    }
}
