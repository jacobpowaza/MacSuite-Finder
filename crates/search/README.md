# search

This crate is the search engine for MacSuite Finder. It provides:

- an instant file-name index with live updates
- a Spotlight/Finder-style query language
- ripgrep-class full-text search with document extraction and an optional trigram content index
- saved searches ("smart folders")
- a command-palette ranker
- an "open at line" helper for editors

The crate has no UI. All work runs on background threads, and results stream to a callback that
the UI forwards to its main loop. Measured performance is in [BENCHMARKS.md](BENCHMARKS.md).
In short, on 1,000,000 entries the first results arrive in under 5 ms, a full query finishes in
under 30 ms, the index uses about 75 bytes per entry, and a 54 MB snapshot loads in 37 ms.

## Public API

```rust
use search::{Config, Query, QueryOptions, Scope, SearchService, GrepQuery};

// Start indexing (returns immediately). `waker` is called from worker threads whenever new
// results or status are available. Use it to wake the UI loop.
let svc = SearchService::start(Config::load(&Config::default_path()), || ui_wake());

// Streaming query. Every batch carries the query's generation. Dropping the handle cancels it.
let handle = svc.query(Query::parse("report kind:pdf modified:thisyear", QueryOptions::default()),
                       Scope::Everywhere, move |batch| send_to_ui(batch));

// Full-text search with context lines.
let g = svc.grep(GrepQuery { context: Some(2), ..GrepQuery::literal("TODO") },
                 Scope::folder("/path/to/project"), move |batch| send_to_ui(batch));
```

| item | purpose |
|---|---|
| `SearchService::start(config, waker)` | Starts the indexer (or loads the snapshot) on background threads. |
| `query(Query, Scope, sink) -> QueryHandle` / `query_text(..)` / `query_blocking(..)` | File-name search. The sink receives `ResultBatch`es. |
| `grep(GrepQuery, Scope, sink) -> QueryHandle` / `grep_blocking(..)` | Line search in file contents and documents. The sink receives `GrepBatch`es. |
| `QueryHandle` | `generation()`, `cancel()`, `is_done()`, `wait()`, `detach()`. Dropping the handle cancels the search. |
| `status() -> IndexStatus` | State (`Loading`, `Scanning`, `Ready`, `Disabled`), counts, roots, `watch_mode` (`Inotify`, `Mixed`, `Polling`, `Off`), memory, last save and scan times, and content-index status. |
| `pause()` / `resume()` / `rescan(paths, deep)` / `refresh()` / `save_snapshot()` | Indexer control. |
| `record_open(path)` / `recent_opens(n)` | Open history, which feeds frecency ranking and the palette's Recents. |
| `palette(text, items, limit) -> Vec<PaletteHit>` | Command palette. Ranks caller actions, recent items, and indexed files and folders. A leading `>` limits results to actions. |
| `wait_idle(timeout)` / `wait_content_ready(timeout)` | For tests and tools. |
| `shutdown()` | Stops threads and saves the snapshot. `Drop` also does this. |
| `ResultBatch` | `generation`, `hits`, `replace` (the batch replaces earlier hits), `provisional` (a fast partial ranking that a later batch replaces), `total` matches, `done`, `elapsed`, `source` (`Index` or `Live`), `index_complete`, and `warnings` (for example "Invalid size"). |
| `Hit` | `path`, `name`, `name_ranges` and `path_ranges` (byte ranges to highlight), `is_dir`, `is_symlink`, `size`, `modified`, `created`, `kind`, `score`. |
| `GrepBatch` / `FileMatches` / `LineMatch` | Per-file results. Each line match has `line_number`, `column`, the trimmed `line`, highlight `ranges`, and `before`/`after` context lines. `document` is set when the text came from a PDF or office document. |
| `SavedSearches` / `SavedSearch` | Load, save, list, rename and delete `.savedsearch` files. Saving never overwrites silently: `save(s, replace=false)` returns `SavedError::AlreadyExists`. |
| `open_at_line(path, line, col) -> Option<EditorCommand>` | Builds the command that opens a file at a line in the user's editor. It checks the default `text/plain` handler, then `$VISUAL` and `$EDITOR`. It knows VS Code/VSCodium, Sublime, Zed, gedit, Kate, Geany, JetBrains IDEs, Neovim/Vim, Emacs, Helix, nano and micro, including Flatpak installs. `wrap_in_terminal` runs terminal editors in a terminal. |
| `Config` | TOML configuration (see below). `Config::load`, `save`, `from_toml`, `to_toml`, `default_path()`. |
| `Kind` | Finder kinds (PDF, Image, Music, Movie, Text, Code, Archive, Application, Document, Presentation, Spreadsheet, Font, Disk Image, Executable, Folder, Other). It uses an extension table, then falls back to `fsx::mime`. |

The `bench_support` module is hidden and exists only for the benchmark. It is not a stable API.

### Threads and the UI

`SearchService` never blocks the caller except in the `*_blocking` and `wait_*` methods.
Indexing runs on a coordinator thread plus a crawler pool, at nice 19 with the idle I/O class by
default. Each query and grep runs on its own worker thread, which uses rayon internally. A new
query does not cancel the previous one unless the previous handle is dropped. The UI should keep
only the latest handle and ignore batches whose `generation` is out of date.

## Query syntax

Words are ANDed. `OR` or `|` separates alternatives, and AND binds tighter than OR. `-term`
negates a term. Parentheses group terms. Filters are `key:value`, and their values may be quoted
(`in:"My Folder"`). Unknown keys are treated as plain words. Invalid filter values are ignored,
and a warning is reported in `ResultBatch::warnings`.

| syntax | meaning |
|---|---|
| `report` | Name contains "report" (case-insensitive by default). |
| `budget report` | Name contains both words. |
| `"annual report"` | Exact phrase. |
| `invoice \| receipt`, `invoice OR receipt`, `a\|b` | Either word matches. |
| `-draft` | Excludes names containing "draft". |
| `*.rs`, `IMG_??.jpg` | Glob over the whole name. Any word containing `*` or `?` is a glob. |
| `/^img_\d+/i` | Regular expression. Flags: `i`, `m`, `s`, `x`, `u`. |
| `src/main` | A word containing `/` matches against the full path. `~/` is expanded. |
| `name:foo`, `exact:Makefile`, `path:~/Projects/*`, `regex:..`, `glob:..` | Explicit name, exact-name, path, regex and glob matchers. |
| `kind:pdf` | kind: `pdf`, `image`, `music`/`audio`, `movie`/`video`, `text`, `code`, `archive`, `app`, `document` (any document-like kind), `word`, `presentation`, `spreadsheet`, `font`, `diskimage`, `executable`, `folder`, `other`. Separate several values with `,`. |
| `ext:rs,toml` | Extension, case-insensitive (`.rs` and `*.rs` also work). |
| `size:>10mb`, `size:<1k`, `size:1mb..1gb`, `size:empty` | Size. Units are decimal (`k`, `mb`, `gb`, `tb`) as in Finder. Use `kib`, `mib` or `gib` for binary units. |
| `modified:today`, `modified:yesterday`, `thisweek`, `lastweek`, `thismonth`, `lastmonth`, `thisyear`, `lastyear` | Calendar ranges in local time. |
| `modified:7d`, `modified:<7d` | Changed within the last 7 days. Units: `s`, `m`/`min`, `h`, `d`, `w`, `mo`, `y`. |
| `modified:>30d` | Older than 30 days. |
| `modified:2024-03-01`, `modified:>2024-01-01`, `modified:2023-01-01..2023-06-30`, `modified:2024-05` | Absolute dates, months and ranges. |
| `created:…` | The same date syntax, applied to birth time (or status-change time when the filesystem has no birth time). |
| `tag:red,work` | Tags from the `user.xdg.tags` extended attribute. The attribute name is configurable. |
| `in:Projects`, `in:~/Documents`, `in:"/mnt/data"` | A value that is a path limits results to that subtree. A bare name matches any ancestor folder with that name. |
| `type:file`, `type:dir`, `type:symlink`, `type:hidden`, `type:exec` | Entry type. |
| `perm:x`, `perm:rw` | The current user can read, write or execute the entry. |
| `hidden:yes` / `hidden:no` | Hidden files are left out unless this filter or the configuration includes them. |

`QueryOptions` controls the rest:

- `mode`: `Substring` (default), `Fuzzy` (fzf/VS Code-style subsequence matching with highlight
  positions), `Glob`, `Regex` or `Exact`
- `case`: `Insensitive` (default), `Sensitive`, or `Smart` (case-sensitive when the word contains
  an uppercase letter)
- `whole_word`, `include_hidden`, `limit`
- `sort`: `Relevance`, `Name`, `Modified`, `Created`, `Size` or `Kind`, with `reverse` to flip it

**Ranking** orders matches as exact name > exact name without extension > prefix > word start
(`-`, `_`, `.`, space, camelCase) > other pattern > substring > fuzzy. Fuzzy matches are scored by
consecutive runs and boundary bonuses. On top of that score:

- recently modified items get a bonus
- deep paths and items inside hidden folders get a small penalty
- items inside the standard user folders (Desktop, Documents, Downloads, …) get a small boost
- items the user opened often or recently get a frecency boost

Ties are broken by name.

**Scope**: `Scope::Everywhere` searches the index. `Scope::Folders(paths)` restricts results to
those folders. A folder that the index does not cover (outside the roots, excluded, or with the
index disabled) is searched live with a parallel walk. The results then stream with
`source = Live`.

## Full-text search

`GrepQuery` fields:

- `pattern` and `mode`: `Literal`, `Regex`, or `Fuzzy` (the words in order on one line)
- `case`, `whole_word`, and `context` (lines before and after each match)
- `include` / `exclude` file-name globs
- `hidden`, `gitignore`, `documents`, and size and match limits
- `include_private`, `no_content_index`

Unset fields fall back to `[grep]` in the configuration.

- The searcher is ripgrep's (`grep-searcher`, `grep-regex`). Binary files (a NUL in the first
  8 KiB) are skipped. UTF-8, and UTF-16 with a BOM, are decoded. Long lines are trimmed around
  the match.
- Documents are extracted to text first:
  - PDF through `pdftotext` (poppler), when it is installed. Its presence is detected at runtime
    and extraction has a 20 s timeout.
  - `.docx`, `.pptx` and `.xlsx`, OpenDocument (`.odt`, `.ods`, `.odp`, `.odg`) and EPUB are read
    directly from their zip containers.

  Extracted text is cached in memory (LRU, 64 MiB by default) and on disk under
  `$XDG_CACHE_HOME/macsuite-finder/text-cache`. Cache entries are keyed by path, mtime and size.
- Private locations (see below) are never read unless the query sets `include_private`.

### Content index

When `[content_index] enabled = true` (the default), a background thread at idle priority builds
a trigram index over the text files in the indexed roots. Files up to 1 MiB are indexed, and
document text is included. A grep for a pattern with a literal of at least 3 bytes intersects the
posting lists of the literal's trigrams. Only those candidate files are opened, and the real
matcher checks them, so results are always exact. Files the index does not cover are scanned
directly, as before: files changed since the last sync, files that are too large, or files over
the memory budget. Posting lists are delta and varint encoded. Updates are append-only with
tombstones, and the index is compacted once a third of its entries are tombstones. It is
persisted next to the name index.

**Why trigrams and not tantivy or another inverted word index?** Finder's content search is
substring search ("find this text"), not ranked word retrieval. Code and file contents have
tokens like `foo_bar.baz(`, which a word tokenizer splits, so it cannot answer arbitrary
substrings or regexes. A trigram index (as in Google Code Search, zoekt and livegrep) answers any
literal and narrows most regexes. The results are exact because candidates are re-checked. The
index is a single compact file with no schema or segment management, and it needs no extra
dependency. On the benchmark corpus a rare literal took 1.2 ms with the index and 8.8 ms without
it. The index is optional because a scan with ripgrep's searcher already runs at many GB/s on
warm caches. The index matters most for large trees on slow or cold disks. It cannot help with
patterns that have no literal (such as `\w+\d`) or very common literals. In those cases grep
falls back to a scan automatically.

## Index design

- **Layout:** one 40-byte node per entry. A node holds the parent id, an offset into a shared
  name arena, kind, flags, depth, size, mtime and birth time. Names are interned during the
  crawl, and the lowercase form is stored only when it differs from the original. Paths are never
  stored. They are rebuilt from parent pointers.
- **Crawl:** parallel `openat`/`readdir` plus `statx` with `AT_SYMLINK_NOFOLLOW` and
  `AT_NO_AUTOMOUNT`. The crawler:
  - never follows symlinks
  - does not cross filesystems unless `cross_filesystems` is set
  - skips unreadable folders with `EACCES`, marks them, and carries on
- **Updates:** every change becomes "list this directory and diff it against the indexed
  children". This covers:
  - inotify events, debounced
  - polling of folders without a watch
  - periodic refreshes
  - startup reconciliation, which re-lists only directories whose mtime changed since the
    snapshot
- **Watches:** inotify watch descriptors are budgeted to half of
  `/proc/sys/fs/inotify/max_user_watches` by default. When the budget is used up, or the kernel
  returns `ENOSPC`, the remaining folders are polled by directory mtime and `watch_mode` becomes
  `Mixed`.
- **Snapshot:** stored at `$XDG_CACHE_HOME/macsuite-finder/index`. It is versioned, checksummed
  with xxh3, and stamped with a hash of the options that affect its contents. Saves stream to a
  temporary sibling file that is then renamed into place, so a crash never leaves a truncated
  snapshot. A damaged, outdated or mismatched snapshot is discarded and the tree is crawled again.
- **Resources:** the configuration has crawler thread count, nice and I/O priority, a per-folder
  throttle, an entry cap, a content-index byte and memory budget, and `pause()` and `resume()`.

### Exclusions and privacy

Excluded entries are never indexed or walked:

- the defaults (`DEFAULT_EXCLUDES`): VCS folders, `node_modules`, Python, Gradle and other tool
  caches, `~/.cache`, Trash, Steam, Flatpak, containers, `/proc`, `/sys`, `/dev`, `/run`, `/tmp`,
  and similar locations
- Rust `target` folders that sit next to a `Cargo.toml`
- folders tagged with `CACHEDIR.TAG`
- the user's patterns

Path patterns that would exclude a root the user chose explicitly are dropped for that root.
`.gitignore` is honoured by grep by default, and by the index only when `respect_gitignore` is
set.

**Private** locations (`DEFAULT_PRIVATE` plus `[exclude] private`) are indexed by name only.
Their contents are never read for grep or the content index unless a query explicitly asks for
it. The defaults include SSH and GPG keys, password stores and keyrings, browser profiles,
messenger data, cloud credentials, `*.kdbx`, `*.pem` and `*.key`.

## Configuration

Location: `$XDG_CONFIG_HOME/macsuite-finder/search.toml`. Every key is optional. `Config::to_toml`
writes the full file with all defaults, and `src/config.rs` documents every field.

```toml
[index]
enabled = true
roots = []                    # empty = home folder; "~" is expanded
index_mounted_volumes = false # /run/media/$USER/*, /media/*
cross_filesystems = false
respect_gitignore = false
persist = true
snapshot_interval_secs = 300
watch = true
max_watches = 0               # 0 = half of fs.inotify.max_user_watches
poll_interval_secs = 120      # for folders without a watch
refresh_interval_secs = 21600 # full metadata refresh; 0 = off
max_entries = 10000000

[exclude]
use_defaults = true
exclude_build_dirs = false    # build, dist, out, _build, .next, cmake-build-*, …
patterns = []                 # "*.o", "~/VMs", "/data/**/tmp"
include = []                  # overrides exclusions
use_default_private = true
private = []

[query]
max_results = 2000
batch_size = 250
include_hidden = false
frecency = true
history_size = 2000
tags_xattr = "user.xdg.tags"
boost_user_dirs = true

[grep]
max_file_size = 67108864      # 64 MiB
context_lines = 2
threads = 0                   # 0 = CPUs, capped at 12
respect_gitignore = true
search_hidden = false
documents = true
max_matches_per_file = 200
max_total_matches = 20000
max_line_len = 240
text_cache_bytes = 67108864

[content_index]
enabled = true
max_file_size = 1048576
max_total_bytes = 2147483648
max_memory_bytes = 268435456
documents = true

[resources]
threads = 0                   # 0 = half the CPUs, 2..8
low_priority = true           # nice 19 + idle I/O class
throttle_us = 0

[storage]
# cache_dir = "…"             # default $XDG_CACHE_HOME/macsuite-finder
# data_dir = "…"              # default $XDG_DATA_HOME/macsuite-finder
```

## Saved searches

Saved searches are stored at `$XDG_DATA_HOME/macsuite-finder/Saved Searches/<name>.savedsearch`.
A `/` in the name is stored as `:`. The file is TOML and is written atomically:

```toml
version = 1
name = "Recent PDFs"
query = "kind:pdf modified:thisweek"
scope = { folders = ["/home/me/Documents"] }   # or scope = "everywhere"
created = 1765843200

[options]
mode = "substring"
case = "insensitive"
sort = "modified"

[content]          # optional: files must also contain this text
pattern = "invoice"
```

## Testing

Run `cargo test -p search`. There are 51 unit tests and 10 integration tests. They cover:

- the parser, filters and ranking
- fuzzy match positions
- regex, glob, whole-word and case options
- exclusions
- the snapshot round trip
- incremental create, rename, delete and folder moves under inotify
- the polling fallback
- restart reconciliation
- live search
- grep context lines, UTF-16 and binary detection
- `.docx` and `.odt` extraction
- the content index
- frecency and the palette
- saved searches
- cancellation

Every test works on synthetic trees in temporary directories and never reads the user's files.

Run `cargo run --release -p search --example bench` for the benchmarks. See BENCHMARKS.md.
