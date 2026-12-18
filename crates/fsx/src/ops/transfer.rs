//! Copy, Move, Duplicate, exact moves and Put Back, with Finder conflict handling.

use std::ffi::OsStr;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::control::{Ctx, Halt, R};
use super::fileops::{self, copy_new, copy_to_temp, io_err, remove_tree_quiet, rename_noreplace, swap_into_place};
use super::names::{duplicate_name, keep_both_name, partial_name};
use super::{Conflict, Phase, Resolution, file_name};
use crate::entry::Entry;
use crate::error::{ErrorCode, FsError, display_name};
use crate::trash::{self, TrashItem};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Copy,
    Move,
}

/// What a job did (accumulated even when it stops early).
#[derive(Default, Debug)]
pub(crate) struct Out {
    pub results: Vec<PathBuf>,
    pub created: Vec<PathBuf>,
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub trashed: Vec<crate::trash::TrashedItem>,
    pub restored: Vec<PathBuf>,
    pub tags: Vec<(PathBuf, Vec<String>, Vec<String>)>,
    pub perms: Vec<(PathBuf, u32, u32)>,
    /// Changes of the parts of a [`JobSpec::Sequence`](super::JobSpec::Sequence).
    pub seq: Vec<super::Change>,
}

/// Result of placing one item.
pub(crate) enum Placed {
    /// The item is now at this path.
    At(PathBuf),
    /// Merged into this existing folder.
    Merged(PathBuf),
    Skipped,
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

fn into_itself(src: &Path, mode: Mode) -> FsError {
    let verb = if mode == Mode::Move { "moved" } else { "copied" };
    FsError::with_code(ErrorCode::IntoItself, src, format!("The operation can’t be completed because the folder “{}” can’t be {verb} into itself.", display_name(src)))
}

fn entry(p: &Path, m: &std::fs::Metadata) -> Entry {
    Entry::from_meta(p.to_path_buf(), file_name(p).to_string_lossy().into_owned(), m)
}

/// Count a skipped item as done so the progress still reaches the end.
fn skip_progress(ctx: &mut Ctx, src: &Path, counted: bool) {
    if counted && let Ok((b, i)) = fileops::tree_bytes(src) {
        ctx.done_items += i;
        ctx.add_bytes(b);
    } else if !counted {
        ctx.item_done();
    }
}

/// Totals for a transfer. Same-volume moves are renames: one item, no bytes.
fn prepare(ctx: &mut Ctx, mode: Mode, items: &[(PathBuf, PathBuf)]) -> R<Vec<bool>> {
    ctx.set_phase(Phase::Preparing);
    let mut counted = Vec::with_capacity(items.len());
    let (mut bytes, mut n) = (0u64, 0u64);
    for (src, dst_dir) in items {
        let cross = match mode {
            Mode::Copy => true,
            Mode::Move => match (std::fs::symlink_metadata(src), crate::mounts::device_of(dst_dir)) {
                (Ok(m), Some(d)) => m.dev() != d,
                _ => false,
            },
        };
        if cross {
            let (b, i) = fileops::scan(ctx, std::slice::from_ref(src))?;
            bytes += b;
            n += i;
        } else {
            n += 1;
        }
        counted.push(cross);
    }
    ctx.total_bytes = bytes;
    ctx.total_items = n;
    ctx.set_phase(Phase::Running);
    Ok(counted)
}

/// Copy items into `dest_dir` (Finder duplicates when it is the items' own folder).
pub(crate) fn run_copy(ctx: &mut Ctx, sources: &[PathBuf], dest_dir: &Path, out: &mut Out) -> R<()> {
    let items: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dest_dir.to_path_buf())).collect();
    prepare(ctx, Mode::Copy, &items)?;
    for src in sources {
        let same = src.parent().is_some_and(|p| same_dir(p, dest_dir));
        let placed = ctx.attempt(|ctx| {
            if same {
                duplicate_one(ctx, src, out)
            } else {
                place(ctx, Mode::Copy, src, dest_dir, &file_name(src), true, out)
            }
        })?;
        push_result(out, placed);
    }
    Ok(())
}

/// Duplicate items in their own folders.
pub(crate) fn run_duplicate(ctx: &mut Ctx, sources: &[PathBuf], out: &mut Out) -> R<()> {
    let items: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), s.parent().unwrap_or(Path::new("/")).to_path_buf())).collect();
    prepare(ctx, Mode::Copy, &items)?;
    for src in sources {
        let placed = ctx.attempt(|ctx| duplicate_one(ctx, src, out))?;
        push_result(out, placed);
    }
    Ok(())
}

fn push_result(out: &mut Out, placed: Option<Placed>) {
    match placed {
        Some(Placed::At(p)) | Some(Placed::Merged(p)) => out.results.push(p),
        _ => {}
    }
}

fn duplicate_one(ctx: &mut Ctx, src: &Path, out: &mut Out) -> R<Placed> {
    let m = fileops::lstat(src)?;
    let dir = src.parent().unwrap_or(Path::new("/"));
    let name = duplicate_name(dir, &file_name(src), m.is_dir());
    let dst = dir.join(name);
    copy_new(ctx, src, &dst)?;
    out.created.push(dst.clone());
    Ok(Placed::At(dst))
}

/// Move items into `dest_dir`.
pub(crate) fn run_move(ctx: &mut Ctx, sources: &[PathBuf], dest_dir: &Path, out: &mut Out) -> R<()> {
    let items: Vec<(PathBuf, PathBuf)> = sources.iter().map(|s| (s.clone(), dest_dir.to_path_buf())).collect();
    let counted = prepare(ctx, Mode::Move, &items)?;
    for (src, c) in sources.iter().zip(counted) {
        if src.parent().is_some_and(|p| same_dir(p, dest_dir)) {
            // Moving an item to the folder it is in does nothing (as in Finder).
            ctx.item_done();
            continue;
        }
        let placed = ctx.attempt(|ctx| place(ctx, Mode::Move, src, dest_dir, &file_name(src), c, out))?;
        push_result(out, placed);
    }
    Ok(())
}

/// Move each item to an exact path, creating missing parent folders. Items whose destination
/// is the source of another pair (swapped names) first move to a temporary name.
pub(crate) fn run_move_paths(ctx: &mut Ctx, pairs: &[(PathBuf, PathBuf)], out: &mut Out) -> R<()> {
    let froms: std::collections::HashSet<&Path> = pairs.iter().map(|(f, _)| f.as_path()).collect();
    let mut work: Vec<(PathBuf, PathBuf, PathBuf)> = Vec::with_capacity(pairs.len());
    for (from, to) in pairs {
        let mut cur = from.clone();
        if from != to && froms.contains(to.as_path()) {
            let tmp = partial_name(from.parent().unwrap_or(Path::new("/")), &file_name(from));
            if std::fs::rename(from, &tmp).is_ok() {
                cur = tmp;
            }
        }
        work.push((from.clone(), cur, to.clone()));
    }
    let items: Vec<(PathBuf, PathBuf)> = work.iter().map(|(_, c, t)| (c.clone(), t.parent().unwrap_or(Path::new("/")).to_path_buf())).collect();
    let result = prepare(ctx, Mode::Move, &items).and_then(|counted| {
        for ((orig, cur, to), c) in work.iter().zip(counted) {
            if cur == to {
                ctx.item_done();
                continue;
            }
            let parent = to.parent().unwrap_or(Path::new("/")).to_path_buf();
            let name = file_name(to);
            let mut scratch = Out::default();
            let placed = ctx.attempt(|ctx| {
                std::fs::create_dir_all(&parent).map_err(|e| io_err(e, &parent))?;
                place(ctx, Mode::Move, cur, &parent, &name, c, &mut scratch)
            });
            // Record moves against the original source paths.
            for (f, t) in scratch.moved {
                let f = f.strip_prefix(cur).map(|r| if r.as_os_str().is_empty() { orig.clone() } else { orig.join(r) }).unwrap_or(f);
                out.moved.push((f, t));
            }
            push_result(out, placed?);
        }
        Ok(())
    });
    // Anything still under a temporary name goes back to its original name.
    for (orig, cur, _) in &work {
        if cur != orig && fileops::exists(cur) {
            let _ = rename_noreplace(cur, orig);
        }
    }
    result
}

/// Put trashed items back where they came from.
pub(crate) fn run_put_back(ctx: &mut Ctx, items: &[PathBuf], out: &mut Out) -> R<()> {
    let mut resolved: Vec<TrashItem> = Vec::new();
    for p in items {
        match ctx.trash.item_for(p) {
            Some(it) => resolved.push(it),
            None => {
                let e = FsError::with_code(ErrorCode::NotFound, p, format!("The item “{}” can’t be put back because it isn’t in the Trash.", display_name(p)));
                ctx.attempt(|_| -> R<()> { Err(Halt::Error(e.clone())) })?;
            }
        }
    }
    let pairs: Vec<(PathBuf, PathBuf)> =
        resolved.iter().map(|it| (it.files_path.clone(), it.original_path.as_deref().and_then(Path::parent).unwrap_or(Path::new("/")).to_path_buf())).collect();
    let counted = prepare(ctx, Mode::Move, &pairs)?;
    for (it, c) in resolved.iter().zip(counted) {
        let placed = ctx.attempt(|ctx| {
            let Some(orig) = it.original_path.clone() else {
                return Err(Halt::Error(FsError::with_code(
                    ErrorCode::NotFound,
                    &it.files_path,
                    format!("The item “{}” can’t be put back because its original location is unknown.", it.name.to_string_lossy()),
                )));
            };
            let parent = orig.parent().unwrap_or(Path::new("/")).to_path_buf();
            std::fs::create_dir_all(&parent).map_err(|e| io_err(e, &parent))?;
            let mut scratch = Out::default();
            let r = place(ctx, Mode::Move, &it.files_path, &parent, &file_name(&orig), c, &mut scratch)?;
            if !fileops::exists(&it.files_path) {
                trash::forget(it);
            }
            Ok(r)
        })?;
        match placed {
            Some(Placed::At(p)) => {
                out.restored.push(p.clone());
                out.results.push(p);
            }
            Some(Placed::Merged(p)) => out.results.push(p),
            _ => {}
        }
    }
    Ok(())
}

/// Copy or move `src` into `dst_dir` under `name`, resolving conflicts with the user.
pub(crate) fn place(ctx: &mut Ctx, mode: Mode, src: &Path, dst_dir: &Path, name: &OsStr, counted: bool, out: &mut Out) -> R<Placed> {
    ctx.checkpoint()?;
    ctx.set_current(src);
    let sm = fileops::lstat(src)?;
    if sm.is_dir() && fileops::is_within(dst_dir, src) {
        return Err(Halt::Error(into_itself(src, mode)));
    }
    let dst = dst_dir.join(name);
    let dm = match std::fs::symlink_metadata(&dst) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return put(ctx, mode, src, &dst, false, counted, out).map(Placed::At),
        Err(e) => return Err(io_err(e, &dst)),
    };
    if dm.dev() == sm.dev() && dm.ino() == sm.ino() {
        // The destination is the source itself.
        skip_progress(ctx, src, false);
        return Ok(Placed::Skipped);
    }
    let both_dirs = sm.is_dir() && dm.is_dir();
    let res = ctx.ask_conflict(Conflict { src: src.to_path_buf(), dst: dst.clone(), src_meta: entry(src, &sm), dst_meta: entry(&dst, &dm), is_dir: both_dirs, kind: ctx.kind })?;
    match res {
        Resolution::KeepBoth => {
            let n = keep_both_name(dst_dir, name, sm.is_dir());
            put(ctx, mode, src, &dst_dir.join(n), false, counted, out).map(Placed::At)
        }
        Resolution::Replace => {
            if fileops::is_within(src, &dst) {
                return Err(Halt::Error(FsError::with_code(
                    ErrorCode::IntoItself,
                    &dst,
                    format!("“{}” can’t be replaced because it contains the item “{}”.", display_name(&dst), display_name(src)),
                )));
            }
            put(ctx, mode, src, &dst, true, counted, out).map(Placed::At)
        }
        Resolution::Merge if both_dirs => {
            merge(ctx, mode, src, &dst, counted, out)?;
            Ok(Placed::Merged(dst))
        }
        Resolution::Skip => {
            skip_progress(ctx, src, counted);
            Ok(Placed::Skipped)
        }
        Resolution::Stop | Resolution::Merge => Err(Halt::Stopped),
    }
}

/// Merge folder `src` into the existing folder `dst`.
fn merge(ctx: &mut Ctx, mode: Mode, src: &Path, dst: &Path, counted: bool, out: &mut Out) -> R<()> {
    let mut children: Vec<PathBuf> = std::fs::read_dir(src).map_err(|e| io_err(e, src))?.flatten().map(|e| e.path()).collect();
    children.sort();
    for c in children {
        let name = file_name(&c);
        // Same-volume moves count the folder as one item, so its children are not counted.
        ctx.attempt(|ctx| place(ctx, mode, &c, dst, &name, counted, out).map(|_| ()))?;
    }
    if mode == Mode::Move {
        match std::fs::remove_dir(src) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => {}
            Err(e) => return Err(io_err(e, src)),
        }
    }
    if counted || mode == Mode::Move {
        ctx.item_done();
    }
    Ok(())
}

/// Verify a cross-device copy: same total size and item count as the source.
fn verify(src: &Path, dst: &Path) -> R<()> {
    let a = fileops::tree_bytes(src).map_err(|e| io_err(e, src))?;
    let b = fileops::tree_bytes(dst).map_err(|e| io_err(e, dst))?;
    if a != b {
        return Err(Halt::Error(FsError::with_code(
            ErrorCode::VerifyFailed,
            src,
            format!("The operation can’t be completed because “{}” couldn’t be verified after copying.", display_name(src)),
        )));
    }
    Ok(())
}

/// Delete the source of a completed cross-device move.
fn delete_source(src: &Path) -> R<()> {
    remove_tree_quiet(src).map_err(|e| {
        Halt::Error(FsError { message: format!("“{}” was copied, but the original couldn’t be deleted. {}", display_name(src), e.message), ..e })
    })
}

/// Put `src` at `dst`. With `replace`, `dst` exists and is swapped out safely.
fn put(ctx: &mut Ctx, mode: Mode, src: &Path, dst: &Path, replace: bool, counted: bool, out: &mut Out) -> R<PathBuf> {
    match mode {
        Mode::Copy => {
            if replace {
                let tmp = copy_to_temp(ctx, src, dst)?;
                if let Err(e) = swap_into_place(&tmp, dst) {
                    let _ = remove_tree_quiet(&tmp);
                    return Err(Halt::Error(e));
                }
            } else {
                copy_new(ctx, src, dst)?;
            }
            fileops::sync_dir(dst.parent().unwrap_or(Path::new("/")));
            out.created.push(dst.to_path_buf());
        }
        Mode::Move => {
            let parent = dst.parent().unwrap_or(Path::new("/"));
            let renamed = if replace {
                let tmp = partial_name(parent, &file_name(dst));
                match std::fs::rename(src, &tmp) {
                    Ok(()) => {
                        if let Err(e) = swap_into_place(&tmp, dst) {
                            // Put the source back where it was.
                            let _ = std::fs::rename(&tmp, src);
                            return Err(Halt::Error(e));
                        }
                        true
                    }
                    Err(e) if e.raw_os_error() == Some(libc::EXDEV) => false,
                    Err(e) => return Err(io_err(e, src)),
                }
            } else {
                match rename_noreplace(src, dst) {
                    Ok(()) => true,
                    Err(e) if e.raw_os_error() == Some(libc::EXDEV) => false,
                    Err(e) => {
                        let at = if e.kind() == ErrorKind::AlreadyExists { dst } else { src };
                        return Err(io_err(e, at));
                    }
                }
            };
            if renamed {
                if !counted {
                    ctx.item_done();
                } else if let Ok((b, i)) = fileops::tree_bytes(dst) {
                    ctx.done_items += i;
                    ctx.add_bytes(b);
                }
            } else {
                // Cross-device: copy, verify, then delete the original.
                if !counted {
                    let (b, i) = fileops::scan(ctx, &[src.to_path_buf()])?;
                    ctx.total_bytes += b;
                    ctx.total_items += i.saturating_sub(1);
                }
                let tmp = copy_to_temp(ctx, src, dst)?;
                if let Err(h) = verify(src, &tmp) {
                    let _ = remove_tree_quiet(&tmp);
                    return Err(h);
                }
                let installed = if replace { swap_into_place(&tmp, dst).map_err(Halt::Error) } else { rename_noreplace(&tmp, dst).map_err(|e| io_err(e, dst)) };
                if let Err(h) = installed {
                    let _ = remove_tree_quiet(&tmp);
                    return Err(h);
                }
                fileops::sync_dir(parent);
                delete_source(src)?;
            }
            out.moved.push((src.to_path_buf(), dst.to_path_buf()));
        }
    }
    Ok(dst.to_path_buf())
}
