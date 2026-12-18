//! Job dispatch and the smaller jobs (trash, delete, folders, rename, aliases, permissions,
//! new documents, tags).

use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::control::{Ctx, Halt, R, retryable};
use super::fileops::{self, absolute, io_err, rename_noreplace};
use super::names::{NEW_FOLDER_WITH_ITEMS, alias_name, keep_both_name, numbered_name, partial_name, untitled_folder_name, validate_name};
use super::rename::{self, RenameSpec, SequenceOrder, taken};
use super::transfer::{self, Out};
use super::{Change, ErrorChoice, JobKind, JobSpec, ModeChange, Phase, UndoRecord, archive, file_name, items_title};
use crate::error::{ErrorCode, FsError};
use crate::trash;

/// Run a job to completion (or until it halts). `out` collects what was done either way.
pub(crate) fn run(ctx: &mut Ctx, spec: &JobSpec, out: &mut Out) -> R<()> {
    match spec {
        JobSpec::Copy { sources, dest_dir } => transfer::run_copy(ctx, sources, dest_dir, out),
        JobSpec::Move { sources, dest_dir } => transfer::run_move(ctx, sources, dest_dir, out),
        JobSpec::MovePaths { pairs } => transfer::run_move_paths(ctx, pairs, out),
        JobSpec::Duplicate { sources } => transfer::run_duplicate(ctx, sources, out),
        JobSpec::Trash { items } => run_trash(ctx, items, out),
        JobSpec::DeleteImmediately { items } => run_delete(ctx, items),
        JobSpec::EmptyTrash => run_empty_trash(ctx),
        JobSpec::PutBack { items } => transfer::run_put_back(ctx, items, out),
        JobSpec::NewFolder { parent, name } => run_new_folder(ctx, parent, name.as_deref(), out),
        JobSpec::NewFolderWithSelection { items, name } => run_new_folder_with(ctx, items, name.as_deref(), out),
        JobSpec::Rename { path, new_name } => run_rename(ctx, path, new_name, out),
        JobSpec::BatchRename { items, rule } => {
            let spec = RenameSpec { rule: rule.clone(), order: SequenceOrder::Given, now: crate::timefmt::now_secs() };
            let plan = rename::plan(items, &spec)?;
            run_batch_rename(ctx, &plan, out)
        }
        JobSpec::RenameItems { items, spec } => {
            ctx.set_phase(Phase::Preparing);
            let plan = rename::plan(items, spec)?;
            run_batch_rename(ctx, &plan, out)
        }
        JobSpec::MakeSymlink { items, dest_dir } => run_symlinks(ctx, items, dest_dir.as_deref(), out),
        JobSpec::Compress { items } => archive::run_compress(ctx, items, out),
        JobSpec::Extract { archive: a, dest_dir } => archive::run_extract(ctx, a, dest_dir.as_deref(), None, out),
        JobSpec::ExtractAll { archive: a, dest_dir, password } => archive::run_extract(ctx, a, Some(dest_dir), password.as_deref(), out),
        JobSpec::ExtractEntries { archive: a, entries, dest_dir, password } => archive::run_extract_entries(ctx, a, entries, dest_dir, password.as_deref(), out),
        JobSpec::SetPermissions { items, recursive } => run_permissions(ctx, items, *recursive, out),
        JobSpec::CreateFile { dir, name, template } => run_create_file(ctx, dir, name.as_deref(), template.as_deref(), out),
        JobSpec::SetTags { items } => run_tags(ctx, items, out),
        JobSpec::Sequence(specs) => {
            for s in specs {
                let mut sub = Out::default();
                let r = run(ctx, s, &mut sub);
                out.results.append(&mut sub.results);
                if let Some(c) = change(s, &mut sub) {
                    out.seq.push(c);
                }
                r?;
            }
            Ok(())
        }
    }
}

/// The undo title of a job.
pub(crate) fn title(spec: &JobSpec) -> String {
    match spec {
        JobSpec::Copy { sources, .. } => items_title("Copy", sources),
        JobSpec::Move { sources, .. } => items_title("Move", sources),
        JobSpec::MovePaths { pairs } => items_title("Move", &pairs.iter().map(|p| p.0.clone()).collect::<Vec<_>>()),
        JobSpec::Duplicate { sources } => items_title("Duplicate", sources),
        JobSpec::Trash { items } => items_title("Move", items),
        JobSpec::DeleteImmediately { .. } => "Delete".into(),
        JobSpec::EmptyTrash => "Empty Trash".into(),
        JobSpec::PutBack { .. } => "Put Back".into(),
        JobSpec::NewFolder { .. } => "New Folder".into(),
        JobSpec::NewFolderWithSelection { .. } => "New Folder with Selection".into(),
        JobSpec::Rename { .. } | JobSpec::BatchRename { .. } | JobSpec::RenameItems { .. } => "Rename".into(),
        JobSpec::MakeSymlink { .. } => "Make Alias".into(),
        JobSpec::Compress { .. } => "Compress".into(),
        JobSpec::Extract { .. } => "Expand".into(),
        JobSpec::ExtractAll { .. } => "Extract".into(),
        JobSpec::ExtractEntries { entries, .. } => items_title("Extract", entries),
        JobSpec::SetPermissions { .. } => "Change Permissions".into(),
        JobSpec::CreateFile { .. } => "New Document".into(),
        JobSpec::SetTags { .. } => "Set Tags".into(),
        JobSpec::Sequence(v) => v.first().map(title).unwrap_or_else(|| "Changes".into()),
    }
}

/// The reversible change a job made, from what it recorded.
pub(crate) fn change(spec: &JobSpec, out: &mut Out) -> Option<Change> {
    let c = match spec.kind() {
        JobKind::Copy | JobKind::Duplicate | JobKind::MakeAlias | JobKind::Compress | JobKind::Extract | JobKind::CreateFile => {
            Change::Created { paths: std::mem::take(&mut out.created) }
        }
        JobKind::NewFolder => {
            let created = Change::Created { paths: std::mem::take(&mut out.created) };
            if out.moved.is_empty() { created } else { Change::Compound(vec![created, Change::Moved { pairs: std::mem::take(&mut out.moved) }]) }
        }
        JobKind::Move | JobKind::Rename => Change::Moved { pairs: std::mem::take(&mut out.moved) },
        JobKind::Trash => Change::Trashed { items: std::mem::take(&mut out.trashed) },
        JobKind::PutBack => Change::Restored { paths: std::mem::take(&mut out.restored) },
        JobKind::SetTags => Change::Tags { items: std::mem::take(&mut out.tags) },
        JobKind::SetPermissions => Change::Permissions { items: std::mem::take(&mut out.perms) },
        JobKind::Sequence => Change::Compound(std::mem::take(&mut out.seq)),
        JobKind::DeleteImmediately | JobKind::EmptyTrash => return None,
    };
    (!change_is_empty(&c)).then_some(c)
}

pub(crate) fn change_is_empty(c: &Change) -> bool {
    match c {
        Change::Created { paths } | Change::Restored { paths } => paths.is_empty(),
        Change::Moved { pairs } => pairs.is_empty(),
        Change::Trashed { items } => items.is_empty(),
        Change::Tags { items } => items.is_empty(),
        Change::Permissions { items } => items.is_empty(),
        Change::Compound(v) => v.iter().all(change_is_empty),
    }
}

pub(crate) fn undo_record(spec: &JobSpec, out: &mut Out) -> Option<UndoRecord> {
    change(spec, out).map(|change| UndoRecord { title: title(spec), change })
}

fn set_count(ctx: &mut Ctx, n: usize) {
    ctx.total_items = n as u64;
    ctx.set_phase(Phase::Running);
}

// ---------------------------------------------------------------------------------------------

fn run_trash(ctx: &mut Ctx, items: &[PathBuf], out: &mut Out) -> R<()> {
    set_count(ctx, items.len());
    for p in items {
        ctx.checkpoint()?;
        ctx.set_current(p);
        loop {
            match ctx.trash.trash_path(p) {
                Ok(t) => {
                    out.trashed.push(t);
                    ctx.item_done();
                    break;
                }
                Err(e) => {
                    let can_delete = e.code == ErrorCode::TrashUnavailable;
                    match ctx.ask_error(&e, !can_delete && retryable(&e), can_delete)? {
                        ErrorChoice::Retry => continue,
                        ErrorChoice::DeleteImmediately => {
                            ctx.total_items += fileops::tree_bytes(p).map(|(_, i)| i.saturating_sub(1)).unwrap_or(0);
                            fileops::remove_tree(ctx, p)?;
                            break;
                        }
                        _ => {
                            ctx.skipped.push(e);
                            ctx.item_done();
                            break;
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn run_delete(ctx: &mut Ctx, items: &[PathBuf]) -> R<()> {
    ctx.set_phase(Phase::Preparing);
    let (bytes, n) = fileops::scan(ctx, items)?;
    ctx.total_bytes = bytes;
    ctx.total_items = n;
    ctx.set_phase(Phase::Running);
    for p in items {
        // Items deleted from inside a Trash also lose their .trashinfo record.
        let trashed = ctx.trash.item_for(p);
        let removed = ctx.attempt(|ctx| fileops::remove_tree(ctx, p))?;
        if removed == Some(true)
            && let Some(it) = &trashed
        {
            trash::forget(it);
        }
    }
    Ok(())
}

fn run_empty_trash(ctx: &mut Ctx) -> R<()> {
    ctx.set_phase(Phase::Preparing);
    let dirs = ctx.trash.trash_dirs();
    let mut entries = Vec::new();
    for d in &dirs {
        if let Ok(rd) = std::fs::read_dir(d.files()) {
            for e in rd.flatten() {
                entries.push((d.clone(), e.file_name()));
            }
        }
    }
    let paths: Vec<PathBuf> = entries.iter().map(|(d, n)| d.files().join(n)).collect();
    let (bytes, n) = fileops::scan(ctx, &paths)?;
    ctx.total_bytes = bytes;
    ctx.total_items = n;
    ctx.set_phase(Phase::Running);
    for (d, name) in &entries {
        let item = trash::item_in(d, name);
        let path = d.files().join(name);
        let removed = ctx.attempt(|ctx| fileops::remove_tree(ctx, &path))?;
        if removed == Some(true) {
            match &item {
                Some(it) => trash::forget(it),
                None => {
                    let _ = std::fs::remove_file(d.info_path(name));
                }
            }
        }
    }
    // Orphaned info files and stale cache entries.
    for d in &dirs {
        if let Ok(rd) = std::fs::read_dir(d.info()) {
            for e in rd.flatten() {
                let n = e.file_name();
                if let Some(stem) = n.as_bytes().strip_suffix(b".trashinfo") {
                    let stem = std::ffi::OsStr::from_bytes(stem);
                    if !fileops::exists(&d.files().join(stem)) {
                        let _ = std::fs::remove_file(e.path());
                    }
                }
            }
        }
        if std::fs::read_dir(d.files()).map(|mut r| r.next().is_none()).unwrap_or(true) {
            let _ = std::fs::remove_file(d.path.join("directorysizes"));
        }
    }
    Ok(())
}

fn run_new_folder(ctx: &mut Ctx, parent: &Path, name: Option<&str>, out: &mut Out) -> R<()> {
    set_count(ctx, 1);
    let name: OsString = match name {
        Some(n) => {
            validate_name(n)?;
            OsString::from(n)
        }
        None => untitled_folder_name(parent),
    };
    let p = parent.join(&name);
    ctx.set_current(&p);
    let made = ctx.attempt(|_| match fileops::mkdir(&p) {
        Err(e) if e.code == ErrorCode::AlreadyExists => Err(Halt::Error(taken(&p, &name))),
        r => r.map_err(Halt::Error),
    })?;
    if made.is_some() {
        out.created.push(p.clone());
        out.results.push(p);
        ctx.item_done();
    }
    Ok(())
}

fn run_new_folder_with(ctx: &mut Ctx, items: &[PathBuf], name: Option<&str>, out: &mut Out) -> R<()> {
    let Some(first) = items.first() else { return Ok(()) };
    let parent = first.parent().unwrap_or(Path::new("/")).to_path_buf();
    let name: OsString = match name {
        Some(n) => {
            validate_name(n)?;
            OsString::from(n)
        }
        None => numbered_name(&parent, NEW_FOLDER_WITH_ITEMS),
    };
    let folder = parent.join(&name);
    match fileops::mkdir(&folder) {
        Err(e) if e.code == ErrorCode::AlreadyExists => return Err(Halt::Error(taken(&folder, &name))),
        r => r?,
    }
    out.created.push(folder.clone());
    let r = transfer::run_move(ctx, items, &folder, out);
    out.results = vec![folder];
    r
}

fn same_inode(a: &std::fs::Metadata, b: &std::fs::Metadata) -> bool {
    a.dev() == b.dev() && a.ino() == b.ino()
}

fn run_rename(ctx: &mut Ctx, path: &Path, new_name: &str, out: &mut Out) -> R<()> {
    set_count(ctx, 1);
    validate_name(new_name)?;
    let dst = path.parent().unwrap_or(Path::new("/")).join(new_name);
    if dst == path {
        out.results.push(dst);
        return Ok(());
    }
    ctx.set_current(path);
    let done = ctx.attempt(|_| {
        let sm = fileops::lstat(path)?;
        match std::fs::symlink_metadata(&dst) {
            // Only the letter case differs on a case-insensitive volume.
            Ok(dm) if same_inode(&sm, &dm) => std::fs::rename(path, &dst).map_err(|e| io_err(e, path)),
            Ok(_) => Err(Halt::Error(taken(path, dst.file_name().unwrap_or_default()))),
            Err(_) => match rename_noreplace(path, &dst) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => Err(Halt::Error(taken(path, dst.file_name().unwrap_or_default()))),
                r => r.map_err(|e| io_err(e, path)),
            },
        }
    })?;
    if done.is_some() {
        out.moved.push((path.to_path_buf(), dst.clone()));
        out.results.push(dst);
        ctx.item_done();
    }
    Ok(())
}

/// One item of a batch rename on its way to its new name.
struct Pending {
    orig: PathBuf,
    /// Where the item is now (its original path, or a temporary name while breaking a cycle).
    cur: PathBuf,
    dst: PathBuf,
}

/// Rename `src` to `dst` without replacing anything. A destination that is the same file
/// (only the letter case differs, on a case-insensitive volume) is renamed over.
fn rename_one(src: &Path, dst: &Path, orig: &Path) -> R<()> {
    match rename_noreplace(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => match (std::fs::symlink_metadata(src), std::fs::symlink_metadata(dst)) {
            (Ok(a), Ok(b)) if same_inode(&a, &b) => std::fs::rename(src, dst).map_err(|e| io_err(e, orig)),
            _ => Err(Halt::Error(taken(orig, &file_name(dst)))),
        },
        Err(e) => Err(io_err(e, orig)),
    }
}

/// Bring an item that sits under a temporary name back to a visible name: its original name,
/// else its intended name, else a Keep Both variant of the original. Returns where it ended up.
fn restore_pending(p: &Pending) -> PathBuf {
    if p.cur == p.orig {
        return p.orig.clone();
    }
    if rename_noreplace(&p.cur, &p.orig).is_ok() {
        return p.orig.clone();
    }
    if rename_noreplace(&p.cur, &p.dst).is_ok() {
        return p.dst.clone();
    }
    let dir = p.orig.parent().unwrap_or(Path::new("/"));
    let is_dir = std::fs::symlink_metadata(&p.cur).map(|m| m.is_dir()).unwrap_or(false);
    for _ in 0..8 {
        let alt = dir.join(keep_both_name(dir, &file_name(&p.orig), is_dir));
        if rename_noreplace(&p.cur, &alt).is_ok() {
            return alt;
        }
    }
    log::error!("batch rename: {} left at {}", p.orig.display(), p.cur.display());
    p.cur.clone()
}

/// Rename every `(path, new name)` pair: items whose destination is free go first (which frees
/// their old names for others); when only blocked items remain (swaps and longer cycles), one
/// of them moves to a hidden temporary name to break the cycle. Nothing is ever overwritten.
/// On Stop or cancel, items under temporary names get a visible name back.
fn run_batch_rename(ctx: &mut Ctx, plan: &[(PathBuf, OsString)], out: &mut Out) -> R<()> {
    set_count(ctx, plan.len());
    let mut results: Vec<Option<PathBuf>> = vec![None; plan.len()];
    let mut pending: Vec<(usize, Pending)> = Vec::new();
    for (i, (src, name)) in plan.iter().enumerate() {
        let dst = src.parent().unwrap_or(Path::new("/")).join(name);
        if dst == *src {
            results[i] = Some(dst);
            ctx.item_done();
        } else {
            pending.push((i, Pending { orig: src.clone(), cur: src.clone(), dst }));
        }
    }
    let r = (|| -> R<()> {
        while !pending.is_empty() {
            let mut progressed = false;
            let mut k = 0;
            while k < pending.len() {
                ctx.checkpoint()?;
                let blocked = {
                    let dst = &pending[k].1.dst;
                    pending.iter().any(|(_, o)| o.cur == *dst)
                };
                if blocked {
                    k += 1;
                    continue;
                }
                let (i, p) = &pending[k];
                let i = *i;
                ctx.set_current(&p.orig);
                let (cur, dst, orig) = (p.cur.clone(), p.dst.clone(), p.orig.clone());
                let done = ctx.attempt(|_| rename_one(&cur, &dst, &orig))?;
                let (_, p) = pending.remove(k);
                progressed = true;
                if done.is_some() {
                    out.moved.push((p.orig.clone(), p.dst.clone()));
                    results[i] = Some(p.dst);
                } else {
                    // Skipped: make sure it isn't left under a temporary name.
                    let at = restore_pending(&p);
                    if at != p.orig {
                        out.moved.push((p.orig.clone(), at.clone()));
                    }
                    results[i] = Some(at);
                }
                ctx.item_done();
            }
            if !progressed && !pending.is_empty() {
                // Every remaining item waits for another: break a cycle.
                let Some(k) = pending.iter().position(|(_, p)| p.cur == p.orig) else { break };
                let p = &pending[k].1;
                let dir = p.orig.parent().unwrap_or(Path::new("/"));
                let tmp = partial_name(dir, &file_name(&p.orig));
                let orig = p.orig.clone();
                let moved = ctx.attempt(|_| rename_noreplace(&orig, &tmp).map_err(|e| io_err(e, &orig)))?;
                if moved.is_some() {
                    pending[k].1.cur = tmp;
                } else {
                    let (i, _) = pending.remove(k);
                    results[i] = Some(orig);
                    ctx.item_done();
                }
            }
        }
        Ok(())
    })();
    // Stopped or cancelled: nothing stays under a temporary name.
    for (i, p) in &pending {
        if p.cur != p.orig {
            let at = restore_pending(p);
            if at != p.orig {
                out.moved.push((p.orig.clone(), at.clone()));
            }
            results[*i] = Some(at);
        }
    }
    out.results.extend(results.into_iter().flatten());
    if let Some(d) = plan.first().and_then(|(p, _)| p.parent()) {
        fileops::sync_dir(d);
    }
    r
}

fn run_symlinks(ctx: &mut Ctx, items: &[PathBuf], dest_dir: Option<&Path>, out: &mut Out) -> R<()> {
    set_count(ctx, items.len());
    for it in items {
        ctx.checkpoint()?;
        ctx.set_current(it);
        let dir = dest_dir.map(Path::to_path_buf).unwrap_or_else(|| it.parent().unwrap_or(Path::new("/")).to_path_buf());
        let made = ctx.attempt(|_| {
            fileops::lstat(it)?;
            let link = dir.join(alias_name(&dir, &file_name(it)));
            std::os::unix::fs::symlink(absolute(it), &link).map_err(|e| io_err(e, &link))?;
            Ok(link)
        })?;
        if let Some(l) = made {
            out.created.push(l.clone());
            out.results.push(l);
        }
        ctx.item_done();
    }
    Ok(())
}

fn new_mode(old: u32, change: ModeChange, is_dir: bool, recursive: bool) -> u32 {
    let old = old & 0o7777;
    match change {
        ModeChange::Set(m) => m & 0o7777,
        ModeChange::Bits { set, clear } => {
            let set = if recursive && !is_dir && old & 0o111 == 0 { set & !0o111 } else { set };
            ((old | set) & !clear) & 0o7777
        }
    }
}

fn run_permissions(ctx: &mut Ctx, items: &[(PathBuf, ModeChange)], recursive: bool, out: &mut Out) -> R<()> {
    let mut work: Vec<(PathBuf, ModeChange)> = Vec::new();
    ctx.set_phase(Phase::Preparing);
    for (p, c) in items {
        work.push((p.clone(), *c));
        if recursive && std::fs::symlink_metadata(p).map(|m| m.is_dir()).unwrap_or(false) {
            let mut stack = vec![p.clone()];
            while let Some(d) = stack.pop() {
                ctx.checkpoint()?;
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let ep = e.path();
                    if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                        stack.push(ep.clone());
                    }
                    work.push((ep, *c));
                }
            }
        }
    }
    set_count(ctx, work.len());
    for (p, c) in &work {
        ctx.checkpoint()?;
        ctx.set_current(p);
        let r = ctx.attempt(|_| {
            let m = fileops::lstat(p)?;
            if m.file_type().is_symlink() {
                return Ok(None);
            }
            let old = m.mode() & 0o7777;
            let new = new_mode(old, *c, m.is_dir(), recursive);
            if new != old {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(new)).map_err(|e| io_err(e, p))?;
            }
            Ok(Some((old, new)))
        })?;
        if let Some(Some((old, new))) = r {
            if old != new {
                out.perms.push((p.clone(), old, new));
            }
            out.results.push(p.clone());
        }
        ctx.item_done();
    }
    Ok(())
}

fn run_create_file(ctx: &mut Ctx, dir: &Path, name: Option<&str>, template: Option<&Path>, out: &mut Out) -> R<()> {
    set_count(ctx, 1);
    let name: OsString = match name {
        Some(n) => {
            validate_name(n)?;
            let n = OsString::from(n);
            if fileops::exists(&dir.join(&n)) {
                return Err(Halt::Error(taken(&dir.join(&n), &n)));
            }
            n
        }
        None => {
            let base = template.map(file_name).unwrap_or_else(|| OsString::from("untitled"));
            keep_both_name(dir, &base, false)
        }
    };
    let dst = dir.join(&name);
    ctx.set_current(&dst);
    let made = ctx.attempt(|ctx| {
        match template {
            Some(t) => {
                if let Ok(m) = std::fs::metadata(t) {
                    ctx.total_bytes = m.len();
                }
                // Follow a symlinked template to its content.
                let real = std::fs::canonicalize(t).map_err(|e| io_err(e, t))?;
                fileops::copy_new(ctx, &real, &dst)?;
                // A new document is new: give it the current time.
                let _ = std::fs::File::options().write(true).open(&dst).and_then(|f| f.set_modified(std::time::SystemTime::now()));
            }
            None => fileops::write_new_file(&dst, b"", 0o666)?,
        }
        Ok(())
    })?;
    if made.is_some() {
        out.created.push(dst.clone());
        out.results.push(dst);
        ctx.item_done();
    }
    Ok(())
}

fn run_tags(ctx: &mut Ctx, items: &[(PathBuf, Vec<String>)], out: &mut Out) -> R<()> {
    set_count(ctx, items.len());
    for (p, tags) in items {
        ctx.checkpoint()?;
        ctx.set_current(p);
        let r = ctx.attempt(|_| {
            let old = crate::tags::read_tags(p)?;
            crate::tags::write_tags(p, tags)?;
            let new = crate::tags::read_tags(p).unwrap_or_else(|_| tags.clone());
            Ok((old, new))
        })?;
        if let Some((old, new)) = r {
            if old != new {
                out.tags.push((p.clone(), old, new));
            }
            out.results.push(p.clone());
        }
        ctx.item_done();
    }
    Ok(())
}

/// Turn a stray top-level item error into a report error.
pub(crate) fn fatal_error(h: &Halt) -> Option<FsError> {
    match h {
        Halt::Error(e) => Some(e.clone()),
        _ => None,
    }
}
