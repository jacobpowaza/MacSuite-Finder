# fsx — filesystem backend for MacSuite Finder

`fsx` is the UI-agnostic file system layer: directory listing and watching, metadata and MIME
types, the file operations engine (copy, move, trash, rename, compress, …), batch rename with a
live preview, archives as read-only folders, the freedesktop.org Trash, undo/redo, Finder tags,
folder sizes and disk usage. Nothing here blocks the caller on slow I/O:
long work runs on worker threads and reports through callbacks.

Everything public is re-exported from the crate root (`fsx::OpsEngine`, `fsx::Trash`, …).

## Modules

| module | contents |
|---|---|
| `dir` | `open_dir(path, generation, sink) -> DirHandle`: streamed listing + inotify updates (`DirEvent`) |
| `entry` | `Entry` (metadata snapshot), `FileKind` |
| `mime` | shared-mime-info database, kind names, categories |
| `error` | `FsError { kind, code, raw_os, path, message }` with Finder-style messages; `ErrorCode` |
| `ops` | the operations engine (below) |
| `ops::names` (`fsx::names`) | Finder naming rules: `validate_name`, `keep_both_name` (`a 2.txt`), `duplicate_name` (`a copy.txt`, `a copy 2.txt`), `untitled_folder_name`, `alias_name`, `compress_name`, `archive_stem` |
| `trash` | `Trash`, `TrashDir`, `TrashItem`, `TrashedItem`, `trash_item_count()` |
| `undo` | `UndoStack`, `UndoRequest` |
| `tags` | `read_tags` / `write_tags` / `add_tag` / `remove_tag`, `read_comment` / `write_comment`, `TagColor` |
| `sizes` | `calculate_sizes(items, report) -> SizeHandle` (async, cancellable), `calculate_sizes_sync`; `FolderSizeService` (list views); `scan_tree` (disk usage) |
| `mounts` | `mounts()`, `Mount` (`is_remote()`), `mount_point_of`, `mount_for_path`, `is_on_remote_volume` |
| `archive` | archives as read-only folders: `list`, `ArchiveTree`, `is_browsable_archive`, `extract_to_cache`, `clear_archive_cache` |
| `rename` (`fsx::rename`) | Rename N Items…: `RenameBatch`, `RenameSpec`, `preview`, `PreviewRow`, `RenameProblem` |

## Operations engine

```rust
use fsx::*;

let engine = OpsEngine::new(
    Callbacks::new()
        .on_progress(|p: Progress| { /* forward to UI thread */ })
        .on_conflict(|req: ConflictRequest| { /* show "An item named … already exists" */ })
        .on_error(|req: ErrorRequest| { /* show the error with Retry / Skip / Stop */ })
        .on_finished(|r: JobReport| { /* select r.results, undo_stack.job_finished(&r) */ }),
);
let id: JobId = engine.submit(JobSpec::Copy { sources, dest_dir });
engine.pause(id);
engine.resume(id);
engine.cancel(id);
```

* `OpsEngine::new(callbacks)` uses the user's Trash; `OpsEngine::with_config(callbacks,
  EngineConfig { trash })` lets tests and sandboxes use a private one. The engine is `Clone`.
* `submit(spec) -> JobId`, `submit_as(spec, origin)` (for undo/redo), `cancel`, `pause`,
  `resume`, `is_paused`, `cancel_all`, `active_jobs() -> Vec<(JobId, JobKind)>`, `wait(id)` and
  `wait_all()` (blocking; never on the UI thread), `trash()`.
* Every job runs on its own worker thread. Callbacks are `Fn + Send + 'static` and are called on
  worker threads (serialised by the engine); they should only forward messages to the UI.

### Jobs (`JobSpec`)

| spec | behaviour |
|---|---|
| `Copy { sources, dest_dir }` | copies; copying into the items' own folder duplicates (`name copy.ext`) |
| `Move { sources, dest_dir }` | rename on the same volume; across volumes copy → verify sizes → delete source; moving into the item's own folder is a no-op |
| `MovePaths { pairs }` | exact moves (used by undo); recreates missing parent folders; swaps names safely |
| `Duplicate { sources }` | `name copy.ext`, `name copy 2.ext`, … |
| `Trash { items }` | moves to the Trash; items on volumes without a trash raise an `ErrorRequest` with `can_delete_immediately` |
| `DeleteImmediately { items }` | permanent removal with progress |
| `EmptyTrash` | empties the home trash and every per-volume trash of the user |
| `PutBack { items }` | restores trashed items (paths in `files/` or `.trashinfo` paths), recreating parent folders; conflicts are asked |
| `NewFolder { parent, name }` | `untitled folder`, `untitled folder 2`, … or the given name |
| `NewFolderWithSelection { items, name }` | `New Folder With Items` next to the items, items moved into it |
| `Rename { path, new_name }` | validated; "The name “x” is already taken…" on clashes; case-only renames work |
| `BatchRename { items, rule }` | `RenameRule::Replace { find, replace, case_sensitive }`, `Add { text, position }`, `Format { format: NameAndIndex / NameAndCounter / NameAndDate / NameAndNumber { digits }, custom, position, start }`, `Regex { find, replace, ignore_case, include_extension }`; numbered in the given order. Older preview: `batch_rename_preview(items, rule, now)` |
| `RenameItems { items, spec: RenameSpec }` | the Rename N Items… sheet's job (below): one job, one undo step |
| `MakeSymlink { items, dest_dir }` | Make Alias: `name alias`, `name alias 2` symlinks to the absolute path |
| `Compress { items }` | `name.zip` for one item, `Archive.zip`, `Archive 2.zip`, … for several (Deflate, Unix modes, mtimes, symlinks, ZIP64 for big files) |
| `ExtractEntries { archive, entries, dest_dir, password }` | extract chosen items of an archive (see Archives) |
| `ExtractAll { archive, dest_dir, password }` | expand a whole archive with optional decryption and the same naming and layout as `Extract` |
| `Extract { archive, dest_dir }` | zip, 7z, tar, tar.gz/tgz, tar.bz2/tbz2, tar.xz/txz, tar.zst/tzst, .gz, .bz2, .xz, .zst (`archive_format()` detects by name, then magic bytes). One top-level item is placed directly; several go into a folder named after the archive; names are made unique Keep-Both style |
| `SetPermissions { items: [(path, ModeChange)], recursive }` | `ModeChange::Set(mode)` or `Bits { set, clear }` (`+X` semantics when recursive) |
| `CreateFile { dir, name, template }` | empty `untitled` document or a copy of a template |
| `SetTags { items: [(path, tags)] }` | replaces tags |
| `Sequence(specs)` | runs specs in order as one job (used for compound undo) |

### Progress

`Progress { job_id, kind, phase, total_bytes, done_bytes, total_items, done_items, current,
bytes_per_sec, eta }` — about 15 per second plus one per phase change. `Phase` is `Preparing`
(counting), `Running`, `Waiting` (for a conflict/error answer), `Paused`, `Cancelling`, `Done`.

### Conflicts

`ConflictRequest { job_id, conflict: Conflict { src, dst, src_meta: Entry, dst_meta: Entry,
is_dir, kind } }`, answered with `req.reply(Resolution, apply_to_all)` from any thread at any
time. Only the job's worker thread waits. `Resolution`:

* `KeepBoth` — the new item gets a Keep Both name (`file 2.txt`);
* `Replace` — the new item is written to a hidden temporary sibling, then swapped in atomically
  (`RENAME_EXCHANGE`, or rename-aside + rename with rollback); the old item is deleted only after
  the swap succeeded;
* `Merge` — folders only: contents are merged, asking again for clashing children;
* `Skip`, `Stop`.

Nothing is ever overwritten without an answer: with no conflict callback, or when a request is
dropped unanswered, the job stops.

### Errors

`ErrorRequest { job_id, kind, error: FsError, current, can_retry, can_delete_immediately }`, answered with
`req.reply(ErrorChoice::{Retry, Skip, Stop, DeleteImmediately}, apply_to_all)`. Each failing item
is asked about separately; skipped errors are listed in `JobReport::skipped`. `FsError::code`
classifies errors (`PermissionDenied`, `NoSpace`, `ReadOnly`, `NameTooLong`, `InvalidName`,
`TrashUnavailable`, `IntoItself`, `UnsafeArchive`, `BadArchive`, `VerifyFailed`, `CantUndo`,
`PasswordRequired`, `WrongPassword`, …).

### Completion

`JobReport { job_id, kind, origin, status: JobStatus::{Completed, Cancelled, Stopped,
Failed(FsError)}, results, skipped, undo: Option<UndoRecord> }`. `results` are the new paths to
select; `undo` describes what was done, including for partially completed jobs.

### Copy engine details

* Data: `FICLONE` reflink, then `copy_file_range`, then a buffered copy in 1 MiB chunks.
  Sparse files are copied hole by hole (`SEEK_DATA`/`SEEK_HOLE`). Cancellation and pause are
  checked between chunks.
* Metadata: permission bits (set-ID bits dropped when the copier isn't the owner), access and
  modification times with nanoseconds, extended attributes (tags, comments, …). Symlinks are
  copied as symlinks, FIFOs recreated; devices and sockets are reported as errors.
* Every file is `fsync`ed before it is renamed into place; items are written under hidden
  `.<name>.macsuite-partial-…` names (`names::is_partial_name`) and renamed with
  `RENAME_NOREPLACE`. A cancelled or failed item removes its partial output.
* Moving a folder into itself or a descendant fails with Finder's message
  “The operation can’t be completed because the folder “X” can’t be moved into itself.”

### Archive safety

Extraction writes into a hidden temporary folder and rejects entries with absolute paths or
`..` escapes, never writes through symlinks (files use `O_EXCL | O_NOFOLLOW`, parent folders are
verified to be real folders), creates symlinks last and removes any that resolve outside the
extraction folder (following link chains), accepts hard links only to extracted files, skips
device nodes and drops set-ID bits. Rejected entries are reported as `ErrorCode::UnsafeArchive`.

## Rename N Items…

```rust
use fsx::{RenameBatch, RenameItem, RenameSpec, RenameRule, SequenceOrder, rename, can_apply};
// When the sheet opens (no I/O: from the listing the window already has):
let batch = RenameBatch::new(selection.iter().map(RenameItem::from_entry).collect())
    .with_names_in(folder, listing.iter().map(|e| e.name.to_string().into()));
// (or RenameBatch::load(&paths) on a worker: stats the items and lists their folders)
let now = /* captured once */;
// Every keystroke:
let spec = RenameSpec { rule: RenameRule::Regex { find, replace, ignore_case, include_extension }, order: SequenceOrder::Given, now };
let rows = rename::preview(&batch, &spec);   // Vec<PreviewRow>, same order as the batch
let enabled = can_apply(&rows);
// Rename:
engine.submit(JobSpec::RenameItems { items: paths, spec });
```

* Modes: `Replace` (whole name, literal, optional case-insensitive), `Add` (before/after the
  base name), `Format` (`NameAndIndex`, `NameAndCounter` = 5 digits, `NameAndNumber { digits }`
  for the **Digits** field, `NameAndDate`; `start` is **Start at**), and `Regex` (Rust `regex`
  syntax; replacement `$1`, `${1}`, `${name}`, `$$`; `$1a` means group `1a`, write `${1}a`;
  base name only unless `include_extension`). Every mode replaces all matches. Names are
  handled as bytes, so non-UTF-8 names survive.
* `SequenceOrder` (**Sort by**): `Name` (case-insensitive, numbers by value), `DateModified`
  (oldest first), `Given`. Rows stay in the batch's order; only the numbers follow the sort.
* `PreviewRow { path, old_name, new_name, old_display, new_display, changed, problem }`:
  `changed` are byte ranges of `new_display` to tint; `is_unchanged()` rows are dimmed;
  `new_path()`.
* `RenameProblem` (`message()` is the inline text, `to_error()` the alert): `Empty` ("Empty
  name"), `InvalidCharacter(c)` ("Invalid character “/”"), `Reserved` (`.`/`..`), `TooLong`
  (> 255 bytes), `DuplicateInBatch` ("Name already used", on every row involved, including an
  unchanged item whose name another item takes), `AlreadyExists` (an item outside the batch has
  it), `InvalidPattern(msg)` (on every row; `RenameSpec::pattern_error()` gives it once).
  Stem-only regex replacements that leave an empty or whitespace-only base name report `Empty`,
  even when the preserved extension would otherwise produce a valid or duplicate filename.
  Swaps and cycles inside the batch are not problems.
* The job recomputes the plan from the file system and ends `Failed` with the first problem
  if anything changed meanwhile (an item with a target name appeared, …): nothing is renamed
  then. It renames with `RENAME_NOREPLACE` only: free targets first, which frees names for
  others; when only blocked items remain (a cycle) one item moves to a hidden temporary name.
  A case-only change on a case-insensitive volume renames over the same file. Errors ask
  Retry/Skip/Stop per item; after Stop or cancel no item is left under a temporary name
  (original name, else its new name, else a Keep Both name). The report's `results` follow the
  batch's order; the undo record is one `Moved` change ("Undo Rename").
* Preview speed: see Benchmarks (10,000 items in 4–6 ms).

## Archives

```rust
use fsx::archive::{self, ArchiveTree, ListEvent};
if fsx::is_browsable_archive(&path) {                 // or is_browsable_mime(&entry.mime)
    let mut tree = ArchiveTree::new();
    let handle = archive::list(path.clone(), move |ev| send_to_ui(ev));   // drop = cancel
    // on the UI thread: ListEvent::Entries(v) => tree.extend(v); ListEvent::Finished(r) => …
    let rows = tree.children(Path::new("docs")).map(|v| v.iter().map(|n| n.to_entry(&path)).collect::<Vec<_>>());
}
engine.submit(JobSpec::ExtractEntries { archive, entries: vec!["docs/a.txt".into()], dest_dir, password: None });
let file = archive::extract_to_cache(&archive, Path::new("docs/a.txt"))?;   // worker thread
archive::clear_archive_cache()?;                                         // on exit
```

* Formats: ZIP (Deflate, Deflate64, BZip2, LZMA, XZ, Zstandard, stored; ZipCrypto and AES),
  TAR plain/gzip/bzip2/xz/zstd, 7z (`sevenz-rust2`, pure Rust: LZMA, LZMA2, PPMd, BZip2,
  Deflate, Zstandard, AES-256; solid and non-solid). `ArchiveFormat::SevenZ` is new, so the
  plain Expand job handles 7z too.
* `is_browsable_archive(path)`: by extension (`.zip`, `.tar*`, `.tgz`…, `.7z`); else by the
  shared-mime-info type of the name (so `.docx`, `.odt`, `.epub`, `.jar`, `.apk` stay
  documents); else by magic bytes for names that say nothing. `foo.gz` counts only if it holds a
  tar. `split_archive_path(p)` splits `/x/a.zip/docs/r.txt` into `(/x/a.zip, docs/r.txt)`.
* `list(path, on_event) -> ListHandle` streams `ListEvent::Entries` batches (every 50 ms or 2048
  entries) and one `ListEvent::Finished(Result<ListSummary, FsError>)`. `list_sync` is the
  same on the calling thread. `ArchiveEntry { path, kind: File/Dir/Symlink/HardLink/Special,
  size, compressed_size, modified (Unix s), mode, encrypted, link_target }`. Paths are
  sanitized: entries that are absolute or climb out with `..` are left out (`ListSummary::rejected`).
  A leading `./` is stripped from every path (also in ZIP/7z), and the archive's root entry
  (`.`, `./`, as written by `tar -C dir .` or `bsdtar --format 7zip -C dir .`) is skipped silently,
  not counted as rejected; `./a/../../b` is still rejected. Listing and extraction (`Extract`,
  `ExtractEntries`, `extract_to_cache`) share this normalization, so inner paths match.
  ZIP and 7z read only the central directory/header; tar formats must be decompressed fully.
  Damaged archives give `ErrorCode::BadArchive`.
* `ArchiveTree`: `insert`/`extend` incrementally; `children(dir)` (one level, archive order;
  `""` is the top), `node(path)`, `totals(path)`, `any_encrypted(path)`, `iter()`. Folders
  only implied by paths are synthesized (`ArchiveNode::synthesized`). `ArchiveNode::to_entry(archive)`
  builds a read-only `Entry` with the virtual path `archive/inner`, `dev` 0.
  Times: a synthesized folder's `modified` is the newest mtime of everything inside it
  (maintained on insert). An entry with no time at all (`None`) shows the archive file's own
  mtime in `to_entry` (one `stat`, only in that case). An explicit time of 0 is kept as is.
* `JobSpec::ExtractEntries`: each chosen item (with its contents) lands in `dest_dir` under its
  own name; empty `entries` = every top-level item. Extraction goes to a hidden temporary
  folder in `dest_dir` with the same hardening as Expand (no escapes, `O_EXCL | O_NOFOLLOW`,
  links checked and created last, set-ID bits dropped, devices skipped), then each item is
  placed with the normal conflict questions (Replace / Keep Both / Merge / Skip / Stop).
  Cancel and failures remove the temporary folder. Undo trashes what was extracted ("Undo
  Extract of “a.txt”"). A hard link whose target isn't among the chosen items fails with
  `UnsafeArchive` (skippable); a symlink that points outside what was extracted is removed.
* `JobSpec::ExtractAll`: expands a complete archive with optional password. One top-level item
  is placed directly in the destination, while several become a folder named for the archive
  (including stripping compound suffixes such as `.tar.gz`). The job always uses a unique name
  for the installed result, and its undo moves that result to the Trash in one step.
* Passwords: encrypted entries have `encrypted = true` (lock badge). Extracting one without a
  password ends the job with `JobStatus::Failed(e)`, `e.code == ErrorCode::PasswordRequired`;
  a wrong one with `ErrorCode::WrongPassword` — ask and submit again with `password`. 7z
  archives with encrypted headers fail *listing* the same way; use `list_with_password`. A
  corrupt stream in an encrypted entry is reported as a wrong password (ZipCrypto's check byte
  lets 1 in 256 wrong passwords through to the data).
* Cache: `extract_to_cache(archive, inner)` / `extract_to_cache_with(archive, inner, password,
  cancel)` → `$XDG_CACHE_HOME/macsuite-finder/archive/<archive key>/<item key>/<name>` (keys:
  MD5 of the archive's path + dev/ino/size/mtime, and of the inner path). Returns at once when
  cached; extraction is atomic (temp folder + rename); files are made read-only.
  `clear_archive_cache()` removes it all; `archive_cache_dir()`.

## Trash (freedesktop.org Trash specification 1.0)

* `Trash::system()` — `$XDG_DATA_HOME/Trash` (default `~/.local/share/Trash`) plus per-volume
  trashes; `Trash::new(home_trash, Volumes::Only(topdirs))` for tests.
* Items on the home trash's device go to the home trash; others to `$topdir/.Trash/$uid` if
  `$topdir/.Trash` is a real sticky directory, else `$topdir/.Trash-$uid` (created 0700, must be
  owned by the user).
* `.trashinfo` files are reserved with `O_EXCL` before the item is moved; `Path` is
  percent-encoded (absolute for the home trash, `$topdir`-relative for volume trashes) and
  `DeletionDate` is local `YYYY-MM-DDThh:mm:ss`. Name clashes give `name 2.ext`, …
* `directorysizes` is updated atomically when folders enter or leave the trash.
* API: `trash_path(path) -> TrashedItem` (synchronous rename), `trash_dir_for`, `trash_dirs`,
  `list() -> Vec<TrashItem>` (with `original_path`, `deletion_date`), `item_for(path)`,
  `item_count()`, `is_empty()`, `home_trash()`; free functions `trash_item_count()`,
  `parse_trash_info`, `format_trash_info`, `read_directorysizes`. Put Back and Empty Trash are
  engine jobs.

## Undo

```rust
let mut undo = UndoStack::default();
// in on_finished (on the UI thread):
undo.job_finished(&report);
// Edit menu:
let title = undo.undo_title();            // "Undo Move of “a.txt”", "Undo Copy of 3 Items", "Undo Rename"
if let Some(req) = undo.undo() {
    match req {
        Ok(req) => { engine.submit_as(req.spec, req.origin); }
        Err(e) => { /* items changed: e.code == ErrorCode::CantUndo */ }
    }
}
```

Copies, duplicates, new folders, aliases, archives and new documents are undone by moving them
to the Trash; moves and renames by moving back; trashing by Put Back; Put Back by trashing again;
tag and permission changes by restoring the old values. Redo works the same way
(`redo_title()`, `redo()`). Targets are checked before undoing.

## Tags and comments

Tags are stored in `user.xdg.tags` as a comma-separated list (KDE Dolphin / Baloo compatible).
Finder's color tags are `Red`, `Orange`, `Yellow`, `Green`, `Blue`, `Purple`, `Gray`
(`TagColor`, with `rgb()`); any other name is a custom tag. Comments use `user.xdg.comment`. On
file systems without extended attributes, reads return nothing and writes fail with
`ErrorCode::NotSupported` without changing anything.

## Folder sizes

`calculate_sizes(items, |report: SizeReport| …) -> SizeHandle` reports `SizeTotals { bytes,
disk_bytes, items, files, dirs, unreadable }` about ten times a second and once with
`done = true`. Hard links are counted once, symlinks are not followed, mount points are not
crossed. Dropping the handle (or `cancel()`) stops it.

### Folder sizes in list views

```rust
let svc = FolderSizeService::new(|r: FolderSizeResult| send_to_ui(r));   // no threads yet
if let Some(t) = svc.cached_entry(&entry) { /* show at once */ }
svc.request(generation, &shown_folder, visible_folders, other_folders);
svc.prioritize(generation, &newly_visible);   // after scrolling
// on navigation: request(generation + 1, …) drops the queue and cancels running walks
```

* One worker by default (`with_workers(n, …)` for more), nice 19 + idle I/O class, started on
  demand and gone after 2 s idle. Visible folders first (in the given order), then the rest.
* Results: `FolderSizeResult { generation, path, outcome: Done(SizeTotals) | Skipped(RemoteVolume
  | NotAFolder) | Failed(FsError), cached }`. Ignore results whose generation is old.
* LRU cache (8192 folders) keyed by `(dev, ino, mtime ns)`; `cached`/`cached_entry` never do
  I/O. A folder's mtime only changes with its direct contents, so a change deep inside keeps an
  old size until `invalidate()`.
* Folders on network or MTP volumes (`Mount::is_remote`: NFS, SMB/CIFS, SSHFS, WebDAV, rclone,
  GVfs/KIO FUSE, `fuse.*mtp*`, …) are skipped without touching them, unless the shown folder is
  on such a volume itself.

### Disk usage

```rust
let handle = scan_tree(folder, ScanOptions::default(), |s: UsageSnapshot| send_to_ui(s));
// zoom: handle.subtree(Path::new("Library/Caches"), 0.01, 6)
```

* One worker at idle priority; depth first. `UsageSnapshot { root: Arc<UsageNode>, folders,
  files, unreadable, first_error, done, cancelled, elapsed }` every 250 ms and at the end.
* `UsageNode { name, kind: Folder | File | MountPoint | SmallerItems | Unreadable, size
  (allocated), bytes (logical), files, items, complete, children (largest first) }`. Per folder,
  children below `min_fraction` (0.1 %) of the root or beyond `max_children` (64) are merged
  into one `SmallerItems` node; while scanning only the `files_per_folder` (32) largest files
  of a folder are kept individually (memory bound), the others only as a total.
* Never crosses file systems: mount points are leaves of kind `MountPoint` with size 0 (the UI
  draws them as minimum-size tiles). Hard links counted once; symlinks not followed.
* `ScanHandle`: `cancel()`, `wait()`, `is_finished()`, `subtree(rel, min_fraction, max_depth)`
  (works while scanning); dropping it cancels.

## Benchmarks

`cargo run --release -p fsx --example power_bench [-- <folder>]` (read-only outside its temp
folder). Intel Core Ultra 5 235 (14 threads), NVMe SSD, ext4, 2026-12-16:

| what | time |
|---|---|
| rename preview, 10,000 items — regex / format sorted by name / replace | 6.1 / 4.4 / 5.4 ms |
| list + build tree, 20,000-entry ZIP | 15 ms (first batch after 3 ms) |
| list + build tree, 20,000-entry tar.gz | 17 ms (first batch after 1.4 ms) |
| `scan_tree /usr` (12,809 folders, 276,128 files, 10.5 GB): first run of the session / warm | 763 ms / 232 ms; final snapshot 489 nodes |
| `FolderSizeService`, the 9 folders of `/usr`, warm / from the cache | 247 ms / 0.4 ms |

"First run" had a partly warm page cache (not a true cold-cache figure: dropping caches needs
root). Spinning disks and network volumes will be much slower; the scans run at idle I/O
priority.

## Tests

`cargo test -p fsx` runs unit tests, `tests/ops.rs` (engine, batch rename cycles),
`tests/archive.rs` (generated ZIP / tar / tar.gz / tar.zst / 7z archives, encrypted ZIP and 7z,
hostile entries, conflicts, undo, cancel) and `tests/archive_cache.rs` (with `XDG_CACHE_HOME`
pointed at a temporary folder), all inside temporary directories with a private Trash. The
disk-usage test for mount points stats `/dev` read-only. The cross-device tests use a temporary directory under `/dev/shm` and are skipped
when it is on the same device as the system temp directory.

## Known limits

* Rename preview doesn't know about case-insensitive volumes: a clash that differs only in
  letter case is caught by the job (`AlreadyExists`), not the preview.
* Archives: RAR, ISO, cpio and `.tar.lz`/`.tar.lzma` aren't browsable. Listing a tar format
  decompresses the whole stream (no index). Extracting a few items from a solid 7z or any tar
  still decodes everything before them. ZIP entries with Unix special files are listed as
  files. Hard links inside tar archives are extracted only together with their target.
* Disk usage: mount points count 0 bytes; sizes are allocated blocks (compressed or
  deduplicated file systems show what they actually use; holes in sparse files aren't counted).
* Folder sizes: cached by the folder's own `(dev, ino, mtime)` as specified, so a change deep
  inside isn't noticed until `invalidate()`.
* Not verified on real network shares or MTP phones (remote detection is by mount table type
  and tested with a synthetic table only).
