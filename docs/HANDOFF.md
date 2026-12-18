# Handoff — MacSuite Finder (2026-12-16)

A Finder-style file manager for Linux, written in Rust: wgpu, smithay-client-toolkit with an X11 fallback, and an immediate-mode UI with springs.
- App id: `dev.macsuite.Finder`
- Binary: `macsuite-finder`

Nothing is committed yet; the folder isn't a git repository.

## Build / test
```bash
cargo build -p finder
cargo test -p finder -p ui -p fsx -p portal -p desktop -p sound -p search
cargo run --release -p search --example bench   # search benchmarks (see crates/search/BENCHMARKS.md)
```
All crate tests passed at the time of this handoff.

## Crates
| crate | state |
|---|---|
| `gfx`, `ui` | renderer, text, glass and the widgets: TextEdit, menus, springs |
| `platform` | Wayland and X11 backends, auto-selected (`MACSUITE_BACKEND=wayland\|x11`); `Platform::capabilities()`. See its README for limits. |
| `fsx` | listing and watching, the ops engine (copy/move/trash/…, conflicts, undo), the freedesktop Trash, tags, sizes. 37 tests. See README. |
| `desktop` | apps and MIME defaults, icon themes, thumbnails, recents, and volumes (UDisks2 with a mountinfo fallback). 54 tests. |
| `portal` | xdg-desktop-portal FileChooser backend, FileManager1, single instance. The `dist/` files are opt-in and haven't been installed. |
| `sound` | original sounds, played through libpulse |
| `search` | name index plus live search, grep with context, content index, saved searches, palette, open-in-editor. Benchmarks are measured, not estimated. |
| `finder` | the app |

## Working and verified on screen (Hyprland, Wayland)
- **Views:** icon, list (striped), and columns with a preview pane.
- **Window chrome:** tabs, path bar, status bar with an icon-size slider, and context menus.
- **Renaming:** inline rename with the extension and dot-name alerts.
- **Panels and windows:** Quick Look, Get Info (rename, Locked, comments, folder size, permissions), and sheet alerts.
- **File operations, all through the engine:**
  - New Folder (renames right away), Duplicate, Trash, Delete Immediately, Empty Trash, Put Back, Alias, Compress, tags.
  - Paste, and ⌥-Paste to move.
  - Undo and redo.
  - Conflict and error sheets.
  - A progress window, shown when an operation takes longer than 0.5 s.
- **Volumes in the sidebar:** live updates; unmounted volumes are dimmed and mount on click; eject button and menu; messages that name the busy programs.
- **Open/Save panels over the portal:**
  - Filters, choices, replace confirmation, and the last folder remembered per app.
  - The real backend name only accepts calls from the portal frontend. For testing, `MACSUITE_PORTAL_TEST_NAME=<other name>` serves under a different name that accepts any caller.
- **Single instance:** a second launch forwards its paths and exits.
- **Search:**
  - Ctrl+F opens the toolbar field and scope bar (This Computer / folder, Name / Contents).
  - Options cover match mode, case, whole word and hidden files.
  - Contents results show line numbers and highlighted matches.
  - Saved searches appear as sidebar smart folders.
- **Command palette:** Ctrl+K or Ctrl+Shift+P, covering actions, places, recents and indexed files.
- **Split view** (F3 or Ctrl+Alt+S; also in the background menu's View submenu and the palette):
  - Two panes per window tab, each with its own folder, history, view, selection and scroll; the
    toolbar, path bar and status bar follow the focused pane; the other pane's selection is gray.
  - The pane slides in from and out to the trailing edge; with reduced motion it cross-fades
    (`MACSUITE_REDUCE_MOTION=1`, or GNOME `enable-animations` off).
  - The divider drags 1:1 (minimum pane width 240 px), and a double-click resets it to 50/50.
  - Focus moves by clicking or F6; the toolbar title switches with it.
  - Copy to / Move to “other folder” (item menu and palette) run through the jobs engine. Copy,
    move and undo of a move were checked on disk; a name clash brings up the conflict sheet.
  - Icon, list, column and gallery views were checked in both panes; gallery hides its inspector
    when the pane is narrow.
- **Filter as you type** (Ctrl+Alt+F): the field slides down under the toolbar in the focused
  pane, filters with fuzzy subsequence matching, shows matches in bold and puts "4 of 11 items"
  in the status bar. Return opens the single remaining item, Escape clears and hides the field,
  and navigating clears the filter. Checked in icon, list (in one pane of a split), column and
  gallery views. Only the matched characters are bold, also when the first character of a word
  matches ("Draft.docx" for "dt"; fixed in `gfx` `layout_emphasized`, with a unit test).

- **Terminal drawer** (Ctrl+`; View submenu of the background menu, and the palette as
  Show/Hide Terminal). Checked on a private Xvfb display (`tools/dev/headless`, X11 backend),
  light and dark, at scale 1 and 1.25:
  - Lazy start in the focused pane's folder; `echo`, `ls`, colours, bold, italic, underline,
    inverse, dim, strike-through, 256-colour and truecolor, wide (CJK) and combining characters,
    background runs without seams.
  - Follow Folder both ways: navigating the pane types ` cd -- '…'`; typing `cd ../Beta` or
    `cd /tmp` moves the focused pane; during `sleep 3` the `cd` waits and is typed at the next
    prompt. With the link toggle off nothing is followed.
  - Split view: the drawer spans both panes and follows the focused one. With the path and status
    bars shown it sits above them.
  - Grabber: a press/move/release drag past 70 % rubber-bands and releases to the 1/2 detent; a
    quick downward flick closes the drawer. Opening slides up from the bottom edge.
  - Hide and show keep the scrollback; the wheel scrolls it. Double-, triple-click and drag
    selection; Ctrl+Shift+C then Ctrl+Shift+V round-trips through the clipboard.
  - Dropping files (scripted external drop) inserts their paths; the drawer shows a drop
    highlight. `exit` shows "Process completed" and Restart starts a new shell.
  - Closing the window hangs up the shell: a running `sleep` ended within 0.5 s while the app
    was still running.

## Not verified / known gaps
- **Terminal drawer, unverified:**
  - On the Wayland compositor: the scripted Wayland capture (`run-scripted.sh`) shows other
    windows through the 12 px margin and the glass sidebar, so it was not used; the active-window
    look (solid block cursor, accent selection) only appears with a window manager.
  - A real pointer drag of items from the file view onto the drawer (same drop path as the
    scripted external drop, but the platform drag source can't be scripted).
  - IME composition (the platform has no text-input protocol; committed text arrives as key text,
    like `TextEdit`), the reduced-motion cross-fade mid-frame, a live window resize with the drawer
    open, zsh and fish.
- **Split view / filter, unverified:**
  - A real pointer drag between panes (the scripted input can't drag files).
  - A divider fling with momentum. Only a slow drag was scripted; the velocity projection and
    centre snap are covered by unit tests only.
  - Ctrl+Alt+←/→ focus switching on screen (F6 was checked).
  - Quick Look and inline rename inside the unfocused-then-focused pane.
  - Search results inside a split.
- **Scripted input can't drive type-select:** `type` sends text without a key code, and `key`
  sends a key code without text.
- **Drag and drop:** dropping onto a window moves or copies (cross-volume copies; Alt copies), but it hasn't been tested with a real drag. The scripted input can't drag. There's no highlight on folders under the pointer, and drops always go into the window's folder.
- **Portal with real apps:** Chrome, Firefox, GTK, Qt, Flatpak and Electron are untested; it needs `crates/portal/dist` installed (opt-in). Panels don't yet use `set_parent_foreign` to attach to the calling app's window.
- **Real hardware:** mounting, ejecting and unlocking real USB devices are untested (tested against a mock UDisks2 only).
- **Search results:** inline rename is disabled in search results, because results are keyed by path (`Folder::set_virtual`); Get Info rename still works there. Context lines from grep are fetched but not drawn.
- **Missing views:** gallery view uses the icon view; Recents, Applications, Network and Tag places are minimal.
- **Not built yet:** the settings window, per-folder view persistence (`prefs::FolderViews` exists but isn't wired), and the trash icon full/empty state.
- **Packaging:** no PKGBUILD, .desktop/MIME/icons install, CI, README, parity checklist, or visual-regression tests yet.
- **Search index defaults:** the index is on by default with the default roots (home), runs at idle priority, and stores a snapshot in `$XDG_CACHE_HOME/macsuite-finder`. Settings are in `$XDG_CONFIG_HOME/macsuite-finder/search.toml`. Consider documenting this prominently or making it opt-in before publishing.

## Agents and dev tools
Development roles used on this project:
- `finder-crate-engineer`: backend crates.
- `finder-ui-engineer`: app features, verified on screen.
- `finder-verifier`: independent QA, including the portal over D-Bus.
- `finder-release-engineer`: packaging and CI.

Shared helper scripts in `tools/dev/`:
- `cb`: quiet cargo.
- `shootwin.sh`: captures the app's window only.
- `run-scripted.sh`: launch, script and capture in one step.

## Testing tips
- `MACSUITE_SCRIPT="wait 1; key ctrl+f; type foo; click X Y; quit"` replays input. Coordinates are window coordinates; screenshots include about 12 px of shadow margin.
- **Single instance:** use `--standalone` to bypass it. Scripted runs skip it automatically.
- **Window screenshots:** use `tools/dev/shootwin.sh`, which captures only when the Finder window is in front.
- **Writes:** point `XDG_DATA_HOME` at a temp folder when testing anything that writes app data, such as saved searches.
- **Trash on other filesystems:** trashing on a separate filesystem uses `$topdir/.Trash-$uid`, so tests under /tmp create `/tmp/.Trash-1000`. Clean it up afterwards.

## Constraints from the owner (keep)
- Don't modify personal files. Use temp folders for destructive tests.
- Don't replace the default file manager or enable the portal without explicit approval.
- Keep the app distro/DE/WM-neutral: no Hyprland dependency, and environment integrations stay optional and reversible.
- Don't bundle Apple assets: SF Pro is used if the user installs it, and SF Symbols can be overridden by the user in `~/.local/share/macsuite-finder/symbols/`. Don't publish under the name "Finder".
- **Icons from the owner's Mac:** the owner may copy Apple's Finder icons (`.icns`) from their own Mac into `~/.local/share/macsuite-finder/icons/`, and they replace the bundled artwork at run time (`crates/finder/src/icon_overrides.rs`).
  - The file names and the steps are in the README and in `crates/finder/assets/icons/README.md`.
  - These files must never enter the repo, `assets/`, `dist/`, packages or tests.
  - Not yet tested with real Apple files, which weren't available. It was verified on screen with a generated `.icns`.
  - `alert.rs` still uses the `icons::APP_ICON` / `icons::CAUTION` constants, which are the original artwork only. Switch them to `icons::by_name(..)` to make those icons replaceable too.
- No claims without verification; benchmarks must be measured.
