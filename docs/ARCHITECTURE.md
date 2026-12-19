# MacSuite Finder — architecture

A Finder-style file manager for Linux desktops, written in Rust. It does not depend on any particular
compositor or desktop configuration: it runs on any Wayland compositor (Hyprland, GNOME, KDE Plasma,
sway, …) and on X11, detects what the environment offers, and degrades gracefully where a visual
effect is unavailable.

## Crates

| crate      | role |
|------------|------|
| `gfx`      | wgpu renderer: scene, painter, text (cosmic-text), SVG/raster images, glass + blur shaders |
| `platform` | windowing backends behind one `Platform` API: Wayland (smithay-client-toolkit) and X11 (x11rb) |
| `ui`       | immediate-mode UI toolkit: input, hit testing, springs, scrolling, menus, theme, symbols |
| `fsx`      | filesystem: listing + watching, metadata, MIME, file operations, trash, tags, undo, archives |
| `desktop`  | desktop integration: applications/default handlers, icon theme, thumbnails, recents, volumes |
| `search`   | file-name index, full-text/line search, query language, saved searches |
| `sound`    | synthesized interface sounds and a dlopen'ed PulseAudio/PipeWire player |
| `portal`   | D-Bus: XDG Desktop Portal FileChooser backend, org.freedesktop.FileManager1, single instance |
| `update`   | GitHub release discovery, signed downloads, install-channel detection, transaction recovery and rollback |
| `finder`   | the application (binary `macsuite-finder`, app id `dev.macsuite.Finder`) |

## Rules every crate follows

- **Never block the UI thread** on I/O that can be slow (network mounts, large directories, D-Bus).
  Long work runs on worker threads and reports through a callback or channel; the app wakes its
  event loop with `platform::Waker`.
- **Never silently overwrite or lose data.** Writes go to a temporary sibling and are renamed into
  place; conflicts are reported to the caller, which decides (Replace / Keep Both / Skip / Stop).
- **No personal paths, names or secrets** in code, tests or assets. Tests use temporary directories.
- **No environment-specific assumptions.** Detect features at runtime (Wayland globals, X11 atoms,
  D-Bus names, binaries on `$PATH`) and fall back cleanly when absent.
- D-Bus uses the workspace `zbus` (version 6, async). Synchronous call sites run on a worker thread
  and use `zbus::block_on`.
- Errors carry Finder-style user-facing messages (`fsx::FsError`).
- Every crate keeps its manifest valid and its `src/lib.rs` compiling at all times, because the
  workspace includes `crates/*`.

## Environment integration

The core never edits the user's desktop configuration. Optional integrations are runtime-only and
reversible:

- Wayland: request client-side decorations via `xdg-decoration`; blur via `ext-background-effect-v1`
  or KDE's `org_kde_kwin_blur`; `cursor-shape-v1`; fractional scaling.
- X11: ARGB visual, `_MOTIF_WM_HINTS` (no WM frame), `_NET_WM_MOVERESIZE`, `_KDE_NET_WM_BLUR_BEHIND_REGION`.
- Hyprland: optional runtime window rules over the IPC socket (no config files touched), re-applied
  after config reloads; disabled with `integration.hyprland = false`.
- System-wide file chooser (portal) and default-file-manager registration are opt-in commands that
  back up and restore what they change.

## Finder app: windows, tabs and panes

`crates/finder/src/pane.rs` holds the per-pane state; `browser.rs` holds the window.

```text
BrowserWindow
  pane:   Pane           focused pane of the active window tab — every command acts on it
  split:  Option<Split>  the active tab's second pane (split.other, unfocused), divider ratio/drag
  others: Vec<WinTab>    inactive window tabs, each { pane, split }
```

- A `Pane` owns everything that differs between panes: place, `Folder`, history, view mode,
  sort, selection, the four view states (scroll lives in them), rename, type-select buffer,
  search state and query handle, filter bar, pending reveal/select, and the rect it was drawn in.
  Window-level things (sidebar, toolbar, path bar, status bar, alerts, palette, menus) stay on
  `BrowserWindow` and always reflect `pane`.
- **Focus is a swap.** `focus_other()` swaps `pane` and `split.other` and flips `other_left`, so
  code that means "the current folder" only ever reads `self.pane`. Work for the unfocused pane
  (drawing it, loading into it, routing a worker result to it) runs inside `with_other(|w| …)`,
  which swaps it in for the duration.
- **Worker results** are routed by generation: `pane_by_generation` / `all_panes_mut` search the
  focused pane, the split pane and the other window tabs.
- **ui ids are salted per pane** (`Ui::set_id_salt(pane.uid)`), so two panes showing the same
  folder never share hover, press, scroll or animation state, and the state survives swaps.
- **Hit order:** a press inside the unfocused pane focuses it before anything else handles the
  press, so the pane that receives a click is always `pane`.
- **Drops** go to the pane under the pointer (`pane_at`, `drop_dest_at`); spring-loading in the
  unfocused pane navigates that pane.
- **Filter as you type** is `Pane::filter` (`FilterBar`) plus `Folder::set_filter`: the folder
  keeps `order` filtered and `unfiltered` for the status bar; matching is `model::fuzzy_match`,
  bold matches are drawn via `gfx` `layout_emphasized`. In column view the filter applies to the
  active column. Navigation clears it (`dismiss_filter` in `load`).
- **Motion** (`motion.rs`): `reduced()` comes from `org.gnome.desktop.interface
  enable-animations` (read once on a worker with a timeout; default animations on;
  `MACSUITE_REDUCE_MOTION=1` forces it). `motion::panel()` / `released()` return the spring to
  use, or a 150 ms cross-fade when reduced; split open/close and the filter bar use them.
- Shortcuts that must work while a text field has the keyboard (split, focus, filter) are in
  `pane_shortcuts`; it returns the keys it used and `keys()` gets the rest.

## Finder app: terminal drawer

`crates/finder/src/terminal.rs` draws the drawer (spec §2) on top of the `term` crate
(`crates/term/README.md`), which owns the PTY, the VT emulation and directory following.

```text
BrowserWindow
  terminal: Drawer        per window (not per tab or pane)
    visible, fraction, follow   persistent state, plain fields (session.rs saves them)
    focused                     the terminal has the keyboard
    body: Option<Body>          None until first shown — zero cost when never opened
      shell: Option<Session>    spawned on a "terminal-open" thread, delivered as AppMsg::Terminal
      snapshot, glyphs          reused snapshot buffer and (char, bold, italic) → layout cache
```

- **Layout:** `terminal_layout()` runs before the panes are laid out. It takes the drawer's
  height off the bottom of the content area (both panes when split; never the sidebar; above the
  path and status bars), starts the shell on first show, syncs Follow Folder, routes keys and
  resizes the PTY (`Session::resize` is a no-op for an unchanged size, so this is once per changed
  frame). `Drawer::draw()` runs after the panes.
- **Height:** `ui::anim` keyed `terminal-height`. Toggles use `motion::panel()` (0.35/1.0); the
  grabber drags 1:1, rubber-bands past 70 %, and on release projects the velocity
  (`motion::project`) onto the detents 0 (close), 1/3 and 1/2 (`detent()`), then springs with
  `motion::released()` (0.3/0.8) from the release velocity. A settled drawer follows window
  resizes without a spring. Reduced motion: a 150 ms opacity fade at the target height.
- **Grid:** cell width and line height are rounded to whole device pixels and the origin is
  snapped, so the grid is crisp at fractional scales. Backgrounds and selection are filled as runs
  per row; each glyph is drawn at its own cell (wide characters span two). The font is
  `FontSpec::mono`, whose family `gfx` takes from fontconfig's `monospace` match (`fc-match`).
- **Events:** the session's notify sends `AppMsg::Terminal(win, Wake)`. `terminal_message()`
  always drains `take_events()` (hidden too) and returns whether to redraw: only a visible drawer
  redraws, and only a visible drawer snapshots. There are no timers.
- **Follow Folder:** `Body::sync` calls `Session::cd` whenever the focused pane's real folder
  (`Pane::dest_folder`) changes (deferred by `term` while a job runs; cancelled when the pane shows
  a virtual place or Follow is off). `CwdChanged { by_user: true }` navigates the focused pane
  unless a sheet, rename, palette or newer navigation is in the way. `last_folder` is set before
  navigating, so the navigation never echoes back as a `cd`.
- **Keyboard:** while `focused`, every key goes to the shell (`terminal_key` + `KeyPress::text`,
  the same text path `TextEdit` uses) except Ctrl+` (focus back to the files) and
  Ctrl+Shift+C / Ctrl+Shift+V (selection to the clipboard via `AppAction::Clipboard`; paste via
  `AppAction::TerminalPaste` → clipboard request → `paste_terminal`). A press inside the drawer
  focuses it; a press elsewhere (except on the grabber) gives the files the keyboard back.
- **Drops:** `drop_dest_at` returns `DropDest::Terminal` over a live drawer; the app inserts the
  dropped paths with `Session::insert_paths` and never reports a move to the drag source.

## Finder app: Disk Usage, folder sizes, archive drag-out

Spec §4 and §3. All three run their I/O on fsx workers and cost nothing once idle.

- **Disk Usage** (`crates/finder/src/usage.rs`) is a utility window per scanned folder, stored in
  `FinderApp::usage` next to the Get Info windows. It is opened by `AppAction::DiskUsage`, which
  comes from `Cmd::ShowDiskUsage` (Ctrl+Alt+U, the item and background menus, the palette) and from
  a click on the status bar's "… available" text (`bars::status_bar` returns that click).
  - `fsx::scan_tree` streams `UsageSnapshot`s as `AppMsg::Usage`; each one rebuilds a flat
    pre-order `Node` list with absolute angular extents (`build`). Children under 1 % of their
    folder are merged into one Smaller Items node, and mount points get a minimum tile.
  - A zoomed folder gets a deeper copy from `ScanHandle::subtree` on a "disk-usage-detail" thread
    (`AppMsg::UsageDetail`, stamped with the snapshot sequence).
  - Drawing uses the gfx `PrimKind::Ring` primitive, an annular sector with an analytic
    anti-aliased edge (`Scene::ring`, prim.wgsl kind 5).
  - Animation: every node animates its extent, ring growth and colour, keyed by its relative
    path. The viewport (`du-vx0/vx1/vd`) springs with `motion::panel()` from the current
    geometry, so a new click retargets the spring in flight. Under reduced motion the viewport
    snaps and the old and new charts cross-fade (`motion::fade()`).
  - Move to Trash submits `JobSpec::Trash` for the window's owner. `job_finished` prunes the item
    from the chart: size, file count and folder count. After an Undo/Put Back,
    `recheck_removed` brings it back.
  - Closing the window cancels the scan (`close_usage`). After the last snapshot only hover,
    clicks and animations redraw.
- **Folder sizes** (`crates/finder/src/dirsizes.rs`) apply when View Options ▸ "Calculate all
  sizes" is on (`Pane::calc_sizes`, saved per folder as `FolderView::calc_sizes`; Use as Defaults
  writes `view.calculate_all_sizes`).
  - A pane showing a real folder in list view owns one `PaneSizes` (one `FolderSizeService`,
    because the service has a single generation). It is dropped, cancelling every walk, when the
    pane leaves list view or the option goes off.
  - The service generation is the folder's load generation. Results come back as
    `AppMsg::DirSize`, are routed with `pane_by_generation` and are stored in
    `Folder::dir_sizes`.
  - Order of work: `tick` queues rows on screen first and the rest after. Rows that scroll into
    view are prioritised once scrolling settles. Cached sizes are applied at once.
  - A watch `Upsert` that changes a subfolder's mtime or inode re-measures it. An atime-only
    change does not, so a walk can't retrigger itself.
  - The list shows "—" until a value arrives, then cross-fades to the value (`SIZE_FADE`).
    Network and MTP folders, which the service skips, show "--".
  - Sorting by size re-sorts as values land. The selected row keeps its screen position
    (`ListView::row_y` / `shift`).
- **Archive drag-out** (`archives::DragStage`): a drag from an archive pane starts at once.
  - The drag carries paths in a private staging folder,
    `$XDG_CACHE_HOME/macsuite-finder/archive/.drag-<pid>-<n>/` (0700). An "archive-drag" worker
    extracts each item through its own `PreviewCache` and renames it into place.
  - A drop inside the app whose sources are exactly staged paths (`entries_for`) submits
    `JobSpec::ExtractEntries` for those items into the drop folder, with progress, conflicts,
    the password prompt and undo, and discards the staging. A drop on the Trash is ignored.
  - A drag that ends without a drop discards its staging. Copies given to other apps stay until
    exit. `archives::shutdown` removes this instance's `.drag-*` folders and then the `archive`
    folder itself if it is empty.

## Finder app: Quick Actions, Get Info padlock, permission wording

Spec §7 and §5.

- **Quick Actions** (`crates/finder/src/quick.rs`) owns one `ext::Registry` behind a process-wide
  snapshot.
  - `quick::configure` (UI thread, at start-up and on every settings change) applies the user's
    own actions (`prefs::CustomAction` → `ext::CustomActionDef`, `set_own`) and the per-source and
    per-action switches (`prefs::QuickActionPrefs`, keys `source:<…>` and action ids, through
    `set_enabled`).
  - `quick::refresh` rescans on a "quick-actions-scan" worker and resolves themed icons there. It
    runs on the first context menu and when Settings ▸ Actions is shown or changed. The result
    comes back as `AppMsg::Quick(Msg::Refreshed)`.
  - A right-click builds an `ext::Context` (`BrowserWindow::quick_context`):
    - items with MIME types and the folder;
    - `in_git_repo` from the Git annotations;
    - remote/removable from the volume list (`volume_flags`) and the gvfs runtime folder;
    - no window geometry, because the platform exposes none.
  - `Snapshot::menu_block` puts up to three `show_in_menu` actions inline after Tags… and the rest
    in a Quick Actions submenu; submenu paths become nested submenus. The block is kept in
    `BrowserWindow::quick_menu` and the popup carries its token as `MenuPopup::tag`.
  - Actions with `test` conditions run on a worker (`quick::run_tests`, `Msg::Tested`).
    `FinderApp::update_quick_menus` then refreshes the open menu:
    - It replaces the submenu items in place when only the submenu changed.
    - It reopens an untouched menu at the same spot when inline rows change.
    - It otherwise leaves the menu alone.
  - `Cmd::QuickAction(id)` runs `ext::run` on a worker with a `Launcher` built from
    `launch::terminal_command`. A failure comes back as `Msg::Done` and shows a caution sheet whose
    stderr is behind Show Details (`alert::Alert::details`). Paths are always argv values; no
    path is ever pasted into a shell command.
  - Settings ▸ Actions (`settings_ui.rs`) has the My Actions editor (with "Show in menu") and a
    scrolling list of Extensions and From Other File Managers, with switches and
    `Registry::problems`.
  - `actions.rs` keeps only icon and preset helpers for the editor.
- **Get Info padlock** (`getinfo.rs`, `admin.rs`):
  - `admin::probe` (worker "admin-probe", once per process) caches `elevate::available()` and the
    user/group names from /etc/passwd and /etc/group, then sends `AppMsg::AdminProbed`.
  - The lock row appears only when the helper is available and the item isn't owned by the
    user. Unlocking turns the owner/group names into pop-ups (`Cmd::InfoOwner/InfoGroup`) and
    sends privilege changes through `admin::mode_request` / `owner_request` (both validated by
    `elevate::prepare`).
  - `FinderApp::start_info_requests` calls `elevate::run`, and the result returns as
    `AppMsg::InfoElevated`. Success re-reads the item. Cancel shows nothing. Errors appear in the
    window.
  - `MACSUITE_SCRIPT_ADMIN=1` (only together with `MACSUITE_SCRIPT`) pretends the helper exists
    for screenshots. Nothing privileged can run with it, because `elevate` still checks the
    helper first.
- **Permission wording**: `admin::error_text(kind, err, dest)` rewrites fsx's generic
  permission-denied text into a sentence about the operation, e.g. "The folder “x” can’t be
  created because you don’t have permission to access “F”." `JobInfo::dest` supplies the
  destination of copies and moves. Job error sheets, the finished alert, Get Info and the
  Authenticate offer (title plus "You can authenticate as an administrator to do it anyway.",
  [Cancel] [Authenticate…]) all use it.

## Finder app: session restore, per-folder views, keyboard

Spec §8.

- **Session restore** (`crates/finder/src/session.rs`, wired in `app.rs`).
  - `Session { version, windows: [Window] }`; a `Window` has size, maximized/full screen, bars,
    sidebar width, `terminal { visible, fraction, follow }`, the active tab and `tabs`. A `Tab`
    has `panes` left to right (one, or two while split), `focused` and the divider `ratio`. A
    `Location` has a folder (or `place` = recents/applications/trash/network/tag-N), view, sort,
    selection, cursor and scroll. File: `$XDG_STATE_HOME/macsuite-finder/session.toml` (0600).
  - **Capture** (`FinderApp::capture_session`) is UI-thread and I/O-free. Windows are taken in
    the order they were opened. The size is `BrowserWindow::normal_size`: the last size the window
    had while neither maximized, full screen nor tiled. Archives are saved as their folder with
    the archive selected. Search results are saved as the place the search started from.
    AirDrop is saved as home.
  - **Save** (`FinderApp::save_session`): runs on `Cmd::Quit`, a script `quit`, and when the
    last browser window closes. It also runs from `session::SAVE_TIMER`, a one-shot 30 s timer
    that `session_touch` arms on the first change after a save: key, button, scroll or configure
    events in a browser window, and windows opening or closing. Nothing runs while idle. An
    unchanged snapshot is not written. Writes go through `prefs::enqueue`, which writes
    atomically on the settings writer thread; `main` drains it before exit.
  - **Restore** (`FinderApp::new` → `Session::read_async`): only when started without paths and
    `general.reopen_windows` is on.
    - Reading, parsing, the nearest-existing-ancestor fallback and the selection existence
      checks run on a "session-restore" worker. The result arrives as `AppMsg::Session`. In tests
      it was read in 0.3–0.9 ms.
    - Windows are created at their saved size, which the platform only accepts at creation:
      `request_size` would pin a fixed size. That is why the app waits for the file instead of
      resizing a default window.
    - `session::RESTORE_TIMER` (120 ms) opens a default window if the file is slow, for example
      on a hung network home. When the session arrives later, its windows open and the stand-in
      closes, unless the user has used it.
    - `Window::apply` rebuilds tabs and panes with `new_tab`, `load` and `with_other`. The
      selection and scroll wait in `Pane::restore` and are applied in `draw_pane` once the
      folder has finished listing, but only if the user hasn't selected or scrolled meanwhile.
    - A restored visible terminal drawer starts its shell in `terminal_layout` on the first frame,
      on its own thread, as before.
- **Per-folder views** (`browser::folder_view_mode`, used by `apply_folder_view` on every load):
  "Always open in" on the folder, then the parent's "Browse in", then the folder's remembered view
  (`folders.toml`, written by `remember_view` whenever the view, sort, columns or icon size
  change), then `defaults.default_view`. The previous folder's view never carries over.
- **Keyboard**:
  - `keymap::is_command(mods)` / `command_chord(k, c)` are the only ⌘ tests outside the keymap
    table. They are used by Quick Look, Get Info, alerts, Disk Usage, ⌘-click and ⌘-double-click.
    Bindings are rendered for the command key in `Bindings::rebuild`.
  - Overrides in `shortcuts.toml` are stored modifier-neutral: `Cmd` is the command key and
    `Control` the other one of Ctrl/Super. `keymap::neutral` writes them and `render` reads them.
    Literal `Ctrl+`/`Super+` overrides written by older builds are converted at start-up
    relative to the current command key.
  - Keys are handled at the end of `BrowserWindow::ui`, after the frame is laid out. `keys()`
    therefore asks for another frame whenever it takes a key, so a reveal-scroll (End, G,
    Ctrl+d, type-select) starts at once.
- **Vim mode** (`vim.rs`, `BrowserWindow::vim_key`):
  - `vim::Mode` is Follow, Marking or Visual { anchor, base }. It is keyed by (pane uid, active
    folder generation), so navigating, switching pane or column, or clicking resets it to Follow.
  - Motions call `vim::motion`. In Marking and Visual the cursor (`Selection::cursor`) moves
    without the selection and is drawn as a focus ring (`ViewCtx::ring`, `views::draw_ring`) in
    all four views.
  - The status bar (or a floating label when it's hidden) shows a pending prefix or VISUAL.
