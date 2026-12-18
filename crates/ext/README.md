# ext — Quick Actions

Discovery, conditions and execution for Finder's **Quick Actions** (design spec §7). The crate has
no UI and no dependency on the app. It reads five sources, maps them onto one model, matches them
against a context menu's selection in microseconds, and runs them off the UI thread.

| source | where | id |
|---|---|---|
| My Actions | Settings ▸ Actions (`prefs::CustomAction`, via `CustomActionDef`) | `own:<index>` |
| Extensions | `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/extension.toml` | `ext:<id>/<action id>` |
| Nautilus | `$XDG_DATA_HOME/nautilus/scripts` | `nautilus:<relative path>` |
| Thunar | `$XDG_CONFIG_HOME/Thunar/uca.xml` | `thunar:<unique-id>` |
| Dolphin | `kio/servicemenus/*.desktop` in `$XDG_DATA_HOME`, then each `$XDG_DATA_DIRS` entry | `dolphin:<file>#<action>` |

## Public API

```rust
// Model
pub struct Action { id, name, description, icon: Icon, source: Source, submenu: Vec<String>,
                    show_in_menu: bool, conditions: Conditions, exec: Exec, terminal: bool,
                    enabled: bool, origin: Option<PathBuf> }
pub enum Source { Own, Extension(String), Nautilus, Thunar, Dolphin }   // .section(), .label()
pub enum Icon { None, Symbol(String), Themed(String), Image(PathBuf), App(String) }
pub enum Exec { Command(CommandTemplate), NautilusScript(PathBuf) }    // .display(), .uses_shell()
pub struct Item { path, is_dir, mime, mime_parents: Vec<String>, name }  // Item::new(path, is_dir, mime)
pub struct Context { items: Vec<Item>, folder, in_git_repo, on_remote, on_removable,
                     window_geometry: Option<Geometry> }   // Context::background(f), ::selection(f, items)
pub struct Problem { source, path, item: Option<String>, reason }      // skipped items, also logged

// Registry
impl Registry {
    pub fn new() -> Registry;                                 // XDG dirs + locale from env; no I/O
    pub fn with_dirs(dirs: XdgDirs, locales: Vec<String>) -> Registry;
    pub fn set_own(&mut self, defs: &[CustomActionDef]);
    pub fn refresh(&mut self) -> bool;                        // BLOCKING (stat, parse on change)
    pub fn generation(&self) -> u64;
    pub fn actions(&self) -> impl Iterator<Item = &Action>;   // all, menu order
    pub fn action(&self, id: &str) -> Option<&Action>;
    pub fn extensions(&self) -> &[ExtensionInfo];
    pub fn problems(&self) -> impl Iterator<Item = &Problem>;
    pub fn set_enabled(&mut self, id: &str, on: bool);
    pub fn is_enabled(&self, a: &Action) -> bool;
    pub fn actions_for(&self, ctx: &Context) -> Vec<&Action>; // pure, µs
    pub fn pending_tests(&self, ctx: &Context) -> Vec<&Action>;
    pub fn run_tests(&self, ctx: &Context, on_done: impl FnOnce(Vec<String>) + Send + 'static) -> bool;
}

// Settings ▸ Actions
pub struct CustomActionDef { name, icon, command, show_for, terminal, enabled } // mirrors prefs::CustomAction
pub fn from_custom(index: usize, def: &CustomActionDef) -> Result<Action, String>;

// Running
pub struct Launcher { pub terminal: Option<Vec<OsString>> }   // e.g. ["kitty", "--"]
pub fn prepare(a: &Action, ctx: &Context, l: &Launcher) -> Result<Vec<Invocation>, ActionError>; // pure
pub fn run(a: &Action, ctx: &Context, l: &Launcher, on_done: impl FnOnce(RunOutcome) + Send + 'static) -> RunHandle;
impl RunHandle { pub fn cancel(&self); pub fn is_finished(&self) -> bool }
pub struct RunOutcome { action_id, action_name, status: RunStatus, stderr: String, stderr_truncated: bool, elapsed }
impl RunOutcome { pub fn success(&self) -> bool; pub fn error(&self) -> Option<ActionError> }
pub enum RunStatus { Success, Exited(i32), Signaled(i32), Cancelled, NotStarted(String) }
pub struct ActionError { message, detail }  // "The action “x” couldn’t be completed." + stderr lines
pub struct Invocation { argv: Vec<OsString>, cwd: PathBuf, env: Vec<(OsString, OsString)> }
```

### Using it from the app

1. Keep a `Registry` (e.g. in an `Arc`). Before showing a context menu, or when Settings opens,
   refresh it on a worker: clone it, call `refresh()` on the clone, and swap the clone in if it
   returns true. Nothing is read from disk until the first `refresh` (zero cost when unused).
2. Build the menu with `actions_for(&ctx)`. Put actions with `show_in_menu` inline (the spec
   says up to three), and the rest in a "Quick Actions" submenu using `submenu` paths. Hide the
   submenu when nothing applies.
3. If `pending_tests(&ctx)` is not empty, call `run_tests(&ctx, cb)`. When `cb` fires (on a
   worker), wake the event loop. If the menu is still open for the same context, rebuild it from
   `actions_for`. Results are cached per (action, `Context::selection_hash`).
4. On click, call `run(action, &ctx, &launcher, cb)`. When `cb` returns `Some(err)` from
   `outcome.error()`, show a sheet with `err.message` and put `err.detail` under "Show Details".
   Keep the `RunHandle` to offer Stop.
5. Call `set_own(&defs)` after Settings ▸ Actions changes, and `set_enabled(id, on)` for the
   per-item switches, which persist across refreshes.

`Context.in_git_repo`, `on_remote` and `on_removable` come from the caller (Git status and the
volume monitor). This crate does no I/O while matching. `Item.mime` is the MIME type the app
already knows. You can optionally fill `mime_parents` from `fsx::mime` for subclass matching.

## Behaviour

**Targets.** For a background menu (no selection), the folder itself is the target, as in Thunar
and Dolphin. It is matched as `inode/directory`, and `{file}`/`%f`/`%F` refer to it. The count
condition sees 1. The kind check uses `kinds.background` rather than `folders`. Nautilus scripts
are the exception: they get no arguments there, as in Nautilus.

**Conditions** (all must hold; every selected item must match the per-item ones):

- **kinds:** files, folders and background.
- **MIME types:** `image/*`-style wildcards. `*`, `*/*` and `all/all` match anything; `all/allfiles` matches any file but no folders. Inheritance: anything under `text/*` matches `text/plain`, any file matches `application/octet-stream`, plus `mime_parents`.
- **Excluded MIME types.**
- **Thunar file classes.**
- **Name globs:** case-insensitive by default.
- **Path globs:** `*` stays inside one folder, `**` crosses folders, and `~/` expands.
- **Count:** a min/max range, or an allowed set.
- **Context flags:** Git, remote and removable.
- **`test` command.**

**Execution.** No file name is ever pasted into shell code:

- *argv form* (extensions, and Dolphin/Thunar/Settings commands that use no shell syntax): the
  program runs directly. List placeholders (`{files}`, `%F`) become separate arguments. Single
  ones can be embedded (`--out={name}.png`) because no shell parses them.
- *shell form* (the command uses pipes, `$`, `;`, globs, …): it runs as
  `/bin/sh -c '<script>' sh <values…>`. Each placeholder becomes a positional-parameter reference
  quoted for where it stands:
  - outside quotes → `"${1}"`
  - inside `"…"` → `${1}`
  - inside `'…'` → `'"${1}"'`
  - inside `$(…)` or backticks → `"${1}"`

  So `"%f"`, `'%f'` and `$(basename %f)` all work, and so does the app's own preset
  `f="$(basename %f).tar.gz"`.
- *nested shells*: inside the script argument of `sh -c`, `bash -c`, `zsh -c`, … (`-c` with any
  flags, in either form), placeholders become `"${FINDER_ARG_n}"` references to exported
  environment variables. The inner shell then expands them without parsing them. This closes the
  injection hole that `Exec=sh -c "foo %f"` has in KDE itself.
- *per item*: Desktop `%f`/`%u` without `%F`/`%U`, and `{file}`/`{name}` without `{files}`, run
  one process per item, all in parallel.
- Each process gets its own process group. stdin and stdout are `/dev/null`. stderr is captured
  up to 64 KB, and the rest is drained and dropped. `on_done` fires once every process group
  leader has exited. A background child that keeps stderr open delays it by 200 ms at most.
- `cancel()` sends SIGTERM to every group, then SIGKILL after 2 s. A group is only signalled
  while its leader is unreaped (`waitid(WNOWAIT)`), so a recycled PID can never be hit.
- Terminal actions: the caller's launcher argv with the action's argv appended. The launcher's
  own exit status and stderr are what gets reported.
- `test` commands start in parallel with a shared 150 ms budget. Stragglers are SIGKILLed and
  count as failed. A failed or timed-out test hides the action for that selection.

**Discovery cache.** Each source records the paths it depends on: its roots (whether or not they
exist), every subfolder, and every file, including non-executable scripts. `refresh()` stats
those paths and compares dev, inode, mtime, ctime, size and mode. Only a source whose stamp
changed is parsed again. ctime catches `chmod +x`, and inode/ctime catches atomic-save editors.

Paths modified within about 1 s of a scan are recorded as unknown, so the next refresh re-parses
them once more. This is git's "racy clean" rule: it keeps coarse timestamps from hiding an edit
made during a scan.

**Problems.** A file or action that can't be used is skipped with a `Problem` (a full sentence)
and a `log::warn!`. Nothing panics on bad input: TOML, XML and key-file errors, unknown keys,
broken links, link loops, unreadable files and non-UTF-8 names are all handled.

## extension.toml (schema 1)

An extension is a folder `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/` that contains
`extension.toml` and any scripts or icons it uses. `<id>` is the folder name.

```toml
schema = 1                       # optional; newer schemas are refused with a clear reason
name = "Image Tools"             # shown in Settings ▸ Actions ▸ Extensions (default: folder name)
description = "Convert and inspect images."
version = "1.0"

[[action]]
id = "to-png"                    # required; letters, digits, . _ -; unique in the file
name = "Convert to PNG"          # required; menu title
description = "Writes a PNG next to each image."   # optional; tooltip
icon = "symbol:photo"            # optional: symbol:<app symbol> | app:<desktop id> |
                                 #   theme:<icon name> | <icon name> | path (relative = this folder)
submenu = "Images/Convert"       # optional: "A/B" or ["A", "B"] below Quick Actions
show_in_menu = false             # also show inline above the Quick Actions submenu
terminal = false                 # run in the user's terminal
exec = ["magick", "{file}", "{file}.png"]   # argv; never goes through a shell
# — or —
# script = "convert.sh"          # path inside this folder; must be executable
# args = ["{files}"]             # default ["{files}"]

[action.when]                    # every key optional
kinds = ["files"]                # files | folders | background   (default: files, folders)
mime = ["image/*"]               # any of these (wildcards, inheritance as above)
exclude_mime = ["image/svg+xml"]
name = ["*.jpg", "*.jpeg", "*.heic"]   # globs on the name (* ? [..] {a,b}); any must match
path = ["~/Pictures/**"]         # globs on the full path
match_case = false               # for name/path globs
min_count = 1
max_count = 50
git = true                       # true: only inside a Git repository; false: only outside
remote = false                   # true: only on network volumes; false: only local ones
removable = false                # same for removable volumes
test = ["sh", "-c", "exiftool -q {file} >/dev/null"]   # exit 0 = offered; ≤150 ms
```

Placeholders in `exec`, `args` and `test`:

| placeholder | value |
|---|---|
| `{files}` | every target path, one argument each. It must be a whole argument, except inside an `sh -c` script. |
| `{file}` | the target's path |
| `{name}` | the target's file name |
| `{folder}` | the folder the window shows |

Any other `{…}` text, such as `find -exec … {} ;`, is passed through literally.

When an action uses `{file}` or `{name}` but not `{files}`, it runs once per selected item, in
parallel. The working directory is the window's folder. With nothing selected, `{file}` and
`{files}` mean that folder.

Unknown keys in `[[action]]` or `[action.when]` skip that action with a reason. A misspelt
condition would otherwise make the action appear everywhere. Unknown top-level keys only log a
warning.

## Compatibility

| feature | Nautilus scripts | Thunar `uca.xml` | Dolphin service menus | Settings ▸ Actions |
|---|---|---|---|---|
| discovery | executable files, recursive; subfolders → submenus; hidden and non-executable files ignored (like Nautilus) | `<action>` elements | user folder, then `$XDG_DATA_DIRS`. A file name in an earlier folder hides later ones. **User-folder menus must be executable**, as KIO requires | the app's list |
| name / icon | file name / none | `<name>` with `xml:lang` localization; `<icon>` theme name or absolute path | `Name[locale]`; action `Icon`, else the entry's | name; `symbol:`, `app:` or path icon |
| submenu | folders | `<submenu>`, split on `/` (newer Thunar) | `X-KDE-Submenu` (localized) | — |
| description | — | `<description>` | — | — |
| conditions | always offered (files, folders, background) | `<patterns>` (`;`-separated, case-insensitive), `<directories/>` (also enables background) and the audio/image/text/video/other file classes; `<range>` (`N`, `N-M`, `N-*`). Commands without `%F %D %N %U` are offered for one item only, as in Thunar | `MimeType` (wildcards, `all/all`, `all/allfiles`, `inode/directory`), `X-KDE-ExcludeMimeTypes`, `X-KDE-MinNumberOfUrls`, `X-KDE-MaxNumberOfUrls`, `X-KDE-RequiredNumberOfUrls`, `TryExec` | `show_for` |
| field codes | — | `%f %F %d %D %n %N %u %U %%` | `%f %F %u %U %i %c %k %%`. The deprecated `%d %D %n %N %v %m` are removed, as the spec says | `%F %f %d %n %%` |
| how it runs | `script <names…>`. Names are relative to the folder (absolute when outside it), cwd is the folder, and `NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`, `_SELECTED_URIS` (newline-terminated) and `_CURRENT_URI` are set. `_WINDOW_GEOMETRY` (`WxH+X+Y`) is set only when the caller provides it | shell form (Thunar runs `sh -c`) or argv form when no shell syntax is used; cwd is the first item's folder | `Exec` unescaped per the Desktop Entry spec. argv form when it has no shell syntax, else `sh -c` like KIO. `%f`/`%u` alone → one process per file. cwd is the folder | shell form, like the app's `sh -c`. Terminal items keep the shell open in the selected folder (unchanged) |
| terminal | no | no | `Terminal=true` | yes |
| **not supported** (skipped and logged, or ignored) | remote folders (`NAUTILUS_SCRIPT_SELECTED_FILE_PATHS` holds local paths only) | `<startup-notify/>` (ignored) | `X-KDE-ShowIfRunning` and `X-KDE-ShowIfDBusCall` (skipped). `X-KDE-Protocols` without `file` (skipped). `X-KDE-Priority`, `X-KDE-AuthorizeAction` and `Path` (ignored). Non-`KonqPopupMenu/Plugin` `ServiceTypes` and non-`Service` types (skipped) | — |

## Measured performance

`cargo run --release -p ext --example ext_bench` uses synthetic fixtures in a temporary XDG root on
tmpfs (warm page cache): 25 extensions × 4 actions, 100 Nautilus scripts in 10 folders, 30 Thunar
actions and 40 service menus × 2 actions, for 310 actions in total. Measured on an Intel Core
Ultra 5 235 (14 threads), Linux 7.3, medians:

| operation | time |
|---|---|
| `refresh`, first scan (parse everything) | 3.5 ms |
| `refresh`, nothing changed (≈200 `stat`s) | 71 µs |
| `actions_for`, 1 item (280 actions offered) | 11 µs |
| `actions_for`, 100 items | 166 µs |
| `actions_for`, 1000 items | 1.24 ms |
| `actions_for`, background | 7 µs |

`refresh` is blocking I/O. On a cold cache or a slow home directory (NFS), each `stat` can take
milliseconds, so the app should call it from a worker.

## Known limits

- **Programs that parse their own arguments.** The injection protection covers our own shell and
  nested `sh -c`-style shells. A program that re-parses an argument itself (`konsole -e "vim
  %f"`, `fish -c`, `eval`, `xterm -e "…"` with a single string) can still be confused by
  hostile names. It stays as safe as in the original file manager, not safer.
- **Remote volumes.** Thunar/Dolphin actions for remote (non-`file:`) locations aren't offered.
  gvfs FUSE paths are local paths and do work.
- **Terminal actions.** Their exit status and stderr are the terminal emulator's, not the
  command's.
- **Window geometry.** Nautilus 3 set `NAUTILUS_SCRIPT_WINDOW_GEOMETRY`. Wayland has no global
  window position, so the variable is only set when the caller provides a geometry.
- **Nautilus arguments.** File names are passed relative to the current folder, exactly as
  Nautilus does, rather than as absolute paths. This keeps scripts like `mv "$1" "new_$1"`
  working; the absolute paths are in `NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`.
- **Desktop `%i`.** It expands to `--icon <name>` only as a whole argument; embedded, it becomes
  the icon name.
- **Not checked.** Real Thunar 4.18+ `<range>` and `<submenu>` files from the wild haven't been
  checked against this parser; the formats were implemented from the documented elements.
