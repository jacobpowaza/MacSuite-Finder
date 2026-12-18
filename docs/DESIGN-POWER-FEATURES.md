# Power features, designed like Finder — design spec

This is the single source of truth for the power-user feature set. Every agent working on it
builds against this document. When reality forces a deviation, record it in §9 instead of
improvising silently.

## 1. Principles (apply to every feature)

1. **The default window does not change.** A first launch looks exactly like today. No new
   toolbar buttons, columns, badges or panes appear until the user asks for them or the context
   makes them meaningful (Git badges only inside a repository; the Extract button only inside an
   archive; "Copy to Other Pane" only while split).
2. **Three levels of disclosure.**
   - *Contextual*: appears by itself where it is relevant (archive opens like a folder, Git badges,
     Authenticate button on a permission error).
   - *On demand*: a menu item with a shortcut, and an entry in the command palette (⌘K). Every new
     `Cmd` is added to the menus **and** `palette.rs`.
   - *Opt-in*: Settings, for preferences that change existing behaviour (Vim keys, follow-folder).
3. **Familiar before novel.** Use Finder's own names and places: "Quick Actions" submenu,
   "Rename N Items…", "Add to Sidebar" (⌃⌘T), "Connect to Server" with Favorite Servers,
   "Show View Options" (⌘J). Linux-specific power is phrased in Finder's voice, never as jargon
   ("Authenticate…", not "Run as root").
4. **Motion** (see the apple-design skill; values are Apple's `response`/`damping`):
   - Panels toggled from keyboard/menu: critically damped, `response 0.35, damping 1.0`.
   - Anything the user drags and releases (terminal drawer, split divider): hand off release
     velocity, project the landing point (`decel 0.998`), snap to the nearest detent with
     `response 0.3, damping 0.8`; rubber-band past min/max.
   - Enter and exit along the same path; things grow from the control that opened them.
   - Every animation is interruptible and starts from the current presented value (`ui::anim`).
   - Reduced motion (existing app/theme setting if present, else
     `org.gnome.desktop.interface enable-animations` via the settings portal / gsettings fallback):
     replace slides with 150 ms cross-fades.
5. **Never block the UI thread; never cost anything idle.** Workers + `AppMsg`, idle priority for
   background scans, cancellation on navigation, no polling timers when nothing is visible. A
   feature that is not on uses zero threads and zero memory (terminal shell spawns on first show;
   Git runs only inside repositories; extension discovery is lazy and cached by mtime).
6. **Safety.** Destructive actions are undoable through the ops engine where possible. Elevated
   operations are narrow, explicit and per-operation. Scripts never run without a user click.
7. **Distro/DE neutral.** Every external tool (git, gvfs, pkexec, 7z backends, shells) is detected
   at runtime; when missing, the feature quietly hides its UI and Settings explains why in one line.

## 2. Panes & Terminal

### Split view
- Shortcut notation: ⌘ means the user's command modifier (`prefs.general.command_key`, Ctrl by
  default). Every new shortcut goes into the central keymap (§8) and must not collide with an
  existing binding; on collision pick the nearest free chord and log it in §9.
- **View ▸ Show Split View** (⌥⌘S; also `F3`). Toggles a second
  pane to the right of the current one inside the same window. The new pane opens at the current
  folder's location of the *previous* split (remembered per window), else the same folder.
- Each pane has its own tabs-in-pane state (folder, history, view mode, selection, scroll). The
  window's tab bar continues to belong to the window; each window tab holds one or two panes.
- **One toolbar, one path bar.** They reflect the *focused* pane. The focused pane is the one last
  clicked or navigated; the unfocused pane draws its selection in the inactive (gray) selection
  colour, exactly like an unfocused macOS window — no extra borders or headers.
- A 1 px hairline divider with a 6 px grab zone. Dragging resizes 1:1; release snaps to 50% when
  within 4% of the centre (velocity-projected), double-click resets to 50/50, min pane width 240 px.
  Opening slides the pane in from the trailing edge; closing slides it back out to the same edge.
- Focus: click, or `F6` cycles panes (also ⌘⌥← / ⌘⌥→ when split).
- Context menu, only while split: **Copy to “<other folder>”** and **Move to “<other folder>”**
  under the Copy item. Drag between panes uses the existing drop logic (move on same volume, copy
  across, ⌥ forces copy).
- Closing the split keeps the focused pane.

### Terminal drawer
- **View ▸ Show Terminal** (`Ctrl+\``). A drawer at the bottom of the focused window, below the
  content and above the status bar, spanning the content area (not the sidebar). Dark glass
  material in both themes is *not* used — it follows the window theme, with a monospace font
  (user's `monospace` fontconfig match) and a 16-colour palette tuned for light and dark.
- A thin grabber line at the drawer's top edge: drag to resize (detents: collapsed 0, 1/3, 1/2 of
  content height; rubber-band past 70%); flick down to close. Header row is 22 px: the shell's
  current folder as a quiet label on the left, and on the right one icon toggle — **link**
  (`link` symbol) for "Follow Folder" — plus a close ✕ on hover.
- **Follow Folder** (on by default; persisted): when the focused pane navigates, the terminal
  `cd`s there — only if the shell is at an idle prompt (no foreground process group other than the
  shell, input line empty as far as we can tell). The command is sent with a leading space (keeps
  it out of history under `ignorespace`) as `cd -- '<escaped>'` followed by Return; if
  the shell is busy the `cd` is deferred until the foreground job ends. Reverse direction: when the
  shell's cwd changes because the *user* typed `cd` (OSC 7 if emitted, else `/proc/<pid>/cwd` on
  prompt return), the focused pane navigates there — only while Follow Folder is on.
- The shell is the user's `$SHELL` (fallback `/bin/sh`), started lazily on first show with
  `TERM=xterm-256color`, `COLORTERM=truecolor`, `MACSUITE_FINDER=1`. Hiding the drawer keeps the
  session; closing the window ends it (SIGHUP). If the shell exits, the drawer shows "Process
  completed" with a **Restart** text button (Terminal.app wording).
- Keyboard: while the terminal has focus it owns every key except `Ctrl+\`` (toggle focus back to
  the files) and `Ctrl+Shift+C/V` (copy/paste). Mouse selection copies on ⌘C-equivalent
  (Ctrl+Shift+C). Scrollback 10,000 lines; scroll wheel; URL-free (no link detection needed).
- Dropping files from the browser onto the terminal inserts their shell-quoted paths.

## 3. Renaming & Archives

### Rename N Items… (existing sheet, extended)
- Keep Finder's popup with **Replace Text / Add Text / Format**, and add a fourth mode
  **Regular Expression** below a separator (progressive: Finder users never need to look at it).
  Regex mode: Find (regex), Replace (with `$1`, `${name}`, `\L`/`\U` case not required), options
  "Ignore Case" and "Include Extension" (default off: regex applies to the base name only).
- Format mode gains **Start at** and **Digits** (zero-padding), and a **Sort by** popup
  (Name / Date Modified / Current Order) for the sequence.
- **Live preview** below the controls: a list of `old → new` rows (up to the sheet height,
  scrollable), the changed span highlighted in accent tint; unchanged rows dimmed. Problems render
  inline in red with a reason ("Name already used", "Invalid character “/”", "Empty name"),
  and the **Rename** button is disabled while any exist. Preview recomputes per keystroke
  (synchronous; capped work, it is string-only).
- The whole batch is one undo step ("Undo Rename").

### Archives as folders
- Double-clicking a ZIP, TAR (plain/gz/bz2/xz/zst) or 7z archive **opens it like a folder**
  (Settings ▸ General ▸ "Open archives as folders", default on; off restores Expand-on-open).
  Expand remains in the context menu and File menu.
- Inside an archive: the path bar shows the archive's icon as a segment; items are read-only (no
  rename/new folder/trash; those menu items are disabled, not hidden); a single toolbar control
  appears on the trailing side, **Extract** (`archivebox` symbol), which extracts the selection, or
  everything if nothing is selected, next to the archive. Whole-archive extraction uses Expand's
  layout: a single top-level item is placed directly beside the archive, and several top-level
  items are grouped in a folder named after the archive stem, with a unique name on conflict.
  Explicit selections are extracted directly with the normal conflict and undo handling. The status bar reads
  "12 items, read-only archive".
- Dragging items out of the archive (to a folder, the other pane, the sidebar, or another app)
  extracts exactly those items through the ops engine with progress, conflicts and undo.
- Quick Look and Open on a file inside an archive extract it to a private cache folder
  (`$XDG_CACHE_HOME/macsuite-finder/archive/…`, cleaned on exit) and open that.
- Listing is streamed on a worker; very large archives show items as they arrive. Encrypted
  entries show a lock badge; extracting them asks for the password in a sheet.

## 4. Folder intelligence

### Folder sizes
- List view: when View Options ▸ "Calculate all sizes" is on, folder sizes fill in asynchronously,
  with a quiet "—" placeholder that cross-fades to the value. Visible rows first, then the rest;
  cancelled on navigation; idle priority; cached by `(dev, ino, mtime)` with an LRU; network and
  MTP mounts excluded unless the folder itself is on them. Sorting by size re-sorts as values land
  without jumping the selection out of view.

### Disk usage
- **File ▸ Show Disk Usage** (`Ctrl+Alt+U`), also in the folder's context menu, and by clicking
  the "N GB available" text in the status bar. Opens a utility window (like Get Info) titled
  "<Folder> — Disk Usage".
- Content: an interactive **sunburst** on the left; a list of the largest items in the focused
  ring on the right (name, size, a thin proportional bar) with "Show in Enclosing Folder" and
  "Move to Trash" in its context menu.
- Rings grow in as scanning streams results; centre shows the focused folder's name and total.
  Hover highlights a segment and its list row (and vice versa); click a segment to zoom into it
  with a spring (angle and radius interpolate from the current geometry); click the centre to zoom
  out. Items under 1% of their parent merge into "Smaller Items". Colours: per top-level segment a
  hue from the tag palette, children are lighter steps of their parent's hue; files are desaturated.
- Never crosses filesystems (shows mount points as single tiles), cancellable, idle priority.

### Git status
- When the shown folder is inside a Git work tree and `git` is installed, items carry a small
  status mark: icon view — a 7 px dot at the icon's bottom-leading corner; list/column view — the
  same dot in a 12 px gutter before the name. Colours: modified orange, added/untracked green,
  deleted (n/a), conflicted red, renamed blue; folders show the "strongest" status of their
  contents. Ignored items draw their name at secondary label colour.
- Status bar gains a trailing segment "⎇ main · 3 changes" (branch symbol, branch name,
  count); nothing when not in a repo.
- View Options ▸ "Show Git status" (default on; it is contextual so it costs nothing outside repos).
- Refresh is debounced (300 ms) on directory-watch events and on window focus; runs on a worker;
  repositories larger than a time budget (2 s) degrade to "status unavailable" without blocking.

## 5. Administration & connectivity

### Authenticate (polkit)
- When an operation fails because of permissions on items the user does not own, the existing
  error sheet gains **Authenticate…** as the default button ("“x” can’t be moved because you
  don’t have permission to access “/etc”." → [Cancel] [Authenticate…]).
- Authenticate re-runs exactly the failed operation through `pkexec
  /usr/lib/macsuite-finder/macsuite-finder-helper` with polkit action
  `dev.macsuite.Finder.modify-system-files` (`auth_admin_keep`). The helper accepts one operation
  per invocation over stdin as a typed message (copy, move, rename, trash→delete, mkdir, chmod,
  chown), validates absolute paths, never uses a shell, refuses symlink traversal tricks
  (`O_NOFOLLOW`, `openat2` with `RESOLVE_NO_SYMLINKS` where available), and reports progress/
  errors back on stdout.
- Get Info's Sharing & Permissions lock (bottom-right padlock, as on macOS) authenticates to edit
  owner/group/permissions of files the user does not own.
- If `pkexec` or the helper is not installed, the Authenticate button is not shown.

### Phones and cameras (MTP/PTP)
- Devices appear in the sidebar's Locations as soon as GVfs reports them (volume monitor, before
  mounting), with phone/camera symbols; click mounts and opens; eject button as for disks. Without
  GVfs, nothing changes. Busy/locked phones get the Finder-voiced hint: "Unlock “Pixel 8” and
  allow access to its files."

### Servers (SMB, SFTP, …)
- Connect to Server (keeps its existing shortcut; ⌘K is the palette in this app) gains **Favorite Servers**: a `+` button next to the address field saves it; favorites
  list above recents; remove with the context menu. Persistent in `servers.toml`.
- Connected servers show in the sidebar under Locations (existing mount detection), with eject.
  Favorite servers also show there, dimmed, when not connected; clicking connects.
- Credentials sheet (Finder's "Enter your name and password for the server “x”"): Name, Password,
  "Remember this password in my keychain" → stored in the Secret Service (if available) keyed by
  URI; later connections use it silently. Registered user / Guest radio for SMB.

## 6. Search

- Content search already uses ripgrep's engine (`search::grep`); keep it, make sure it streams
  and is cancellable as the query changes.
- **Filter as you type**: **View ▸ Filter Items** (`Ctrl+Alt+F`; `/` in Vim mode). A slim
  filter field slides down under the toolbar in the focused pane (same material as the toolbar).
  Typing narrows the visible items live (fuzzy subsequence, matched characters bold), preserving
  selection where possible; Return opens the single remaining item; Escape clears and slides it
  up. Status bar: "12 of 340 items". The filter is per pane and cleared on navigation.
  Plain letters keep doing Finder's type-select; the filter is opt-in.

## 7. Extensibility — Quick Actions

- Context menu gets Finder's **Quick Actions** submenu (only when at least one applies), and up to
  three actions marked "Show in menu" appear inline above it. Existing Settings ▸ Actions items
  migrate into this model unchanged.
- **Sources** (discovered lazily, cached by directory mtime):
  1. Own actions (Settings ▸ Actions, existing).
  2. Extensions: `$XDG_DATA_HOME/macsuite-finder/extensions/<id>/extension.toml` (+ scripts).
  3. Nautilus scripts: `$XDG_DATA_HOME/nautilus/scripts` (subfolders → submenus; executable bit
     required; `NAUTILUS_SCRIPT_*` env vars set as Nautilus does).
  4. Thunar custom actions: `$XDG_CONFIG_HOME/Thunar/uca.xml` (patterns, file types, `%f %F %d %D
     %n %N`, startup notify ignored).
  5. Dolphin service menus: `$XDG_DATA_HOME/kio/servicemenus/*.desktop` and the system
     `$XDG_DATA_DIRS/kio/servicemenus` (`MimeType`, `X-KDE-Submenu`, `X-KDE-MinNumberOfUrls`,
     `X-KDE-MaxNumberOfUrls`, `X-KDE-Protocols` file only, `Exec` field codes `%f %F %u %U`).
- **Conditions** (own format, and the mapping target for the others): item kinds (files/folders/
  background), MIME types and globs, count range, path globs, "inside a Git repository",
  "on a remote/removable volume", and an optional `test` command (exit 0 = shown; run with a 150 ms
  budget, cached per selection, never on the UI thread — the menu shows the action when the test
  finishes, or not at all).
- Settings ▸ Actions shows sections **My Actions**, **Extensions**, and **From Other File
  Managers** (Nautilus / Thunar / Dolphin), each item with an enable switch; third-party ones are
  enabled by default because the user installed them for their own file manager, but nothing runs
  until clicked.
- Running: no shell interpolation of paths (argv where the format allows; `sh -c` only where the
  source format requires it, with paths passed as positional parameters). Non-zero exit with stderr
  → a sheet "The action “x” couldn’t be completed." with the first lines of stderr under
  "Show Details".

## 8. Personalization & navigation

- **Per-folder views**: finish wiring `prefs::FolderViews` — view mode, sort, grouping, icon/text
  size, list columns remembered per folder; View Options ▸ "Always open in <view>" and "Use as
  Defaults" behave as in Finder.
- **Bookmarks**: sidebar Favorites are the bookmarks. Add **File ▸ Add to Sidebar** (Finder's ⌃⌘T;
  ⌘ is the user's configurable command modifier, `prefs.general.command_key`, so ⌃⌘T = Ctrl+Super+T
  or similar — if it collides, pick the nearest free chord and log it in §9). Dragging folders into Favorites already works; add reorder by drag and "Remove from
  Sidebar". Servers bookmarks: §5.
- **Customizable shortcuts**: Settings ▸ new tab **Keyboard** (`keyboard` symbol). A searchable
  list of every command (grouped by menu) with its shortcut; click the shortcut to record a new one
  ("Type shortcut…"), Backspace clears, conflicts shown inline in red with the other command's
  name; **Restore Defaults**. Stored in `shortcuts.toml`; menus and the palette display the live
  bindings. Optional AirDrop commands appear and reserve shortcuts only when the picker is
  detected; saved shortcuts for other commands take precedence when AirDrop becomes available.
  All keyboard dispatch goes through one keymap table — no hard-coded key matches left
  in `BrowserWindow::keys` for commands.
- **Vim-style navigation** (Settings ▸ Keyboard ▸ "Vim-style navigation", default off):
  `h/j/k/l` move, `gg`/`G` first/last, `Ctrl+d/u` half page, `l`/Return open, `h` parent,
  `/` filter, `n/N` next/previous filter match, `yy` copy, `dd` move to Trash (undoable), `p`
  paste, `v` toggle selection, `gt/gT` next/previous tab, `:` command palette. A pending prefix
  ("g", "d", "y") shows as a small transient label in the status bar and times out after 1 s.
  Type-select is disabled while Vim mode is on. Text fields are unaffected.
- **Session restore**: on quit (and every 30 s if dirty, atomically), save every browser window:
  geometry/state, tabs, each tab's panes (folder, view, sort, scroll, selection), split ratio,
  terminal drawer visibility/height/follow, sidebar width/visibility. Restore on launch when
  started with no paths and Settings ▸ General ▸ "Reopen windows when launching" is on (default
  on). Missing folders fall back to the nearest existing ancestor. File:
  `$XDG_STATE_HOME/macsuite-finder/session.toml`. Restore must not delay the first frame.

## 9. Deviations log

Record any deviation from this spec here with a one-line reason.
- **vcs (Git status):** repository-local `.git/config` command hooks (fsmonitor, clean/smudge filters) are neutralised by default, because a downloaded or unpacked repository must not run code just by being browsed. As a result, a stat-dirty file under a repo-local filter such as git-crypt may show as Modified. `StatusConfig.trust_repo_config` turns this protection off.
- **vcs:** the status-bar change count covers changes at or below the shown folder; at the work-tree root that is the repository-wide count. Uncommitted edits inside a submodule don't badge the submodule folder; only a moved submodule commit does.
- **vcs:** directory watches don't see edits deeper than the shown folder or changes to a parent `.gitignore`, so the app must also refresh Git status when the window gains focus.
- **ext (Quick Actions):** Nautilus scripts receive item names relative to the current folder as arguments, exactly as Nautilus passes them; absolute paths are in `NAUTILUS_SCRIPT_SELECTED_FILE_PATHS`. Passing absolute paths would break scripts such as `mv "$1" "new_$1"`.
- **ext:** a Dolphin service menu in the user's own folder must be executable, as KIO requires; a non-executable one is skipped with a logged reason. Service menus that need a protocol other than `file`, ShowIfRunning or ShowIfDBusCall are skipped too.
- **elevate (Authenticate):** stricter than §5. `pkexec` is only looked for in `/usr/bin`, `/usr/local/bin` and `/bin`. The helper path is fixed at build time and has no environment override; the helper and every folder above it must be owned by root and not writable by group or others. A move across volumes is refused as Unsupported rather than done as copy-then-delete, because the filesystem must be able to refuse overwrites (`RENAME_NOREPLACE`). `SetMode` is capped at 0o1777, so it can't set setuid/setgid. The helper keeps only the CHOWN, DAC_OVERRIDE and FOWNER capabilities and refuses to run if installed setuid or setgid. The feature needs a security review before it is enabled in a release.
- **desktop:** mounted MTP/gphoto2 volumes now report `VolumeKind::Phone`/`Camera` (they were `Removable`); the sidebar must map them to the phone/camera symbols. Saved passwords use the Secret Service's encrypted (Diffie-Hellman) session with its own HKDF/AES code instead of `oo7`, which would have pulled in zbus 5 next to the workspace's zbus 6.
- §2 Split view / §6 Filter (2026-12-16): ⌘ is Ctrl by default, so the chords are Ctrl+Alt+S
  (split), Ctrl+Alt+F (filter), Ctrl+Alt+←/→ (focus a side); none collided with an existing
  binding. On GNOME, Ctrl+Alt+←/→ is taken by the compositor for workspace switching; F6 and
  clicking still move focus there. There is no menu bar yet, so View ▸ Show/Hide Split View,
  Focus Other Pane and Filter Items live in the background context menu's View submenu and in the
  command palette.
- §2 Split view: the divider release projects velocity and snaps to 50 % within 4 % of the
  centre; past the 240 px minimum it rubber-bands while dragging and springs back on release.
- §2 Terminal drawer (2026-12-17): Ctrl+` is fixed (not the ⌘ modifier) as the spec says and
  collides with nothing. It shows and focuses a hidden drawer; from the terminal it gives the
  keyboard back to the files; from the files with the drawer open it hides the drawer. There is no
  menu bar, so View ▸ Show/Hide Terminal is in the background menu's View submenu and the palette.
  Ctrl+Shift+C (Go ▸ Computer) goes to the terminal while the terminal has focus.
- §2 Terminal drawer: the drawer sits above the path bar as well as the status bar (both are
  window-level bars at the bottom).
- §2 Terminal drawer: Restart starts a fresh shell in the focused pane's folder
  (`Session::spawn` on a worker) instead of `Session::restart`, which would reuse the folder the
  first shell started in.
- §2 Terminal drawer: pasting text with line breaks or control characters asks first
  ("Paste into Terminal?") when the shell has not enabled bracketed paste, because the shell would
  run it at once. OSC 52 clipboard writes from programs are ignored. Alt+drag makes a block
  selection. The bell is silent. Mouse reporting (vim `mouse=a`, htop) isn't forwarded (`term`).
- §2 Terminal drawer: Follow Folder follows the focused pane, so moving focus to the other pane of
  a split also `cd`s the shell there. The link toggle changes its own window and becomes the
  default for new windows; Settings ▸ General changes every window.
- §2 Terminal drawer: the `monospace` font is fontconfig's match read once with `fc-match` at
  start-up (fontdb's generic monospace differed from fontconfig's); without fontconfig the first
  installed of SF Mono, JetBrains Mono, Fira Code, DejaVu Sans Mono, Noto Sans Mono is used.
- §4 Disk Usage (2026-12-17): File ▸ Show Disk Usage is Ctrl+Alt+U (⌥⌘U with ⌘ = Ctrl). It
  collides with no binding; the keymap test `all_defaults_are_distinct` passes. There is no menu
  bar, so it is in the item context menu (one folder), the background menu and the palette.
- §4 Disk Usage: clicking the status bar's "N GB available" text scans the folder being shown,
  not the whole volume.
- §4 Disk Usage: sizes are allocated (on-disk) bytes, as `scan_tree` reports them. Segments
  narrower than about 3 px are left out instead of drawn as hairlines.
- §4 Disk Usage: deleting is Move to Trash only; there is no Delete Immediately in this window.
  Ctrl+Backspace/Delete trashes the selected list row. Undo is in the browser window (Ctrl+Z),
  because the Trash job belongs to the window that opened Disk Usage.
- §4 Folder sizes: the column-view preview never shows a folder (selecting a folder opens the
  next column), so only list view calculates sizes. List folder sizes are logical bytes, like
  the file sizes next to them; Disk Usage shows allocated bytes, so the two can differ.
- §3 Archive drag-out: drags to other apps get staged copies in this instance's private cache.
  The platform needs the dragged data (file URIs) when the drag starts, so the drag starts at once
  and the items are extracted in the background. A very fast drop on another app, or a drop of a
  large item, can therefore arrive before the copy is in place: that app then sees no file
  (never a partial one, because items are renamed into place). Staged copies for other apps are
  removed when the app quits. Encrypted items can't be staged for other apps (no password
  prompt during a drag); drops inside the app ask for the password through the extraction job.
- §7 Quick Actions (2026-12-17): inline actions go after Tags…, where Finder puts them, not
  after Open. `ext::CustomActionDef` has no `show_in_menu`, so the app keeps the user's
  inline choice itself; `ext` could take the field. Settings written before this release had no
  "Show in menu": the first three actions stay inline and the rest move to the submenu, and the
  choice is saved on the next write.
- §7: each extension and each other-file-manager source also has its own switch in Settings ▸
  Actions (off hides all its actions), next to the per-action checkboxes the spec asks for.
- §7: a `test` result that arrives while the menu is open updates the Quick Actions submenu in
  place. If inline rows change, the menu is reopened at the same spot, but only when the pointer
  hasn't used it yet. Popups can't be resized, and moving rows under the pointer would misfire.
- §7: `window_geometry` is not passed to actions; the platform layer doesn't expose a window's
  screen position. `in_git_repo` comes from the Git annotations, so it is false when Git badges
  are off.
- §5 Permission wording: fsx maps every EACCES to "…can’t be opened because you don’t have
  permission to see its contents." The app rewrites it by operation (`admin::error_text`).
  fsx should carry the operation in `FsError` or map by `JobKind` itself. A folder is named
  by its name, except top-level system folders, which are named by path (“/etc”).
- §5 Get Info padlock: a lock appears only for items the user doesn't own and only when the
  helper is installed. Items the user owns are edited directly, as before. Changing the owner
  offers the system's users and groups from /etc/passwd and /etc/group (no directory services).
- §8 Session restore (2026-12-17):
  - The windows open when the session file has been read on a worker, normally within 1 ms.
    A default window opens at 120 ms if the file is slower, for example on a hung network home.
    The window doesn't open at once and resize later because the platform takes a window's size
    only at creation; its one client-side resize (`request_size`) pins a fixed size.
  - Window position is not restored: Wayland doesn't let clients place windows, and the X11
    backend doesn't expose it. Size, maximized and full screen are restored.
  - The window has no Hide Sidebar command and no sidebar resizing yet, so only the sidebar width
    is saved (it is always the default).
  - Back/Forward history isn't saved.
  - Closing the last window quits, so it saves that window: the next launch reopens it.
  - The session is saved even while "Reopen windows when launching" is off. Only restoring is
    skipped, so turning the option back on reopens the last windows.
  - What counts as a change: keys, clicks, scrolling and resizing in a browser window, and
    windows opening or closing. The first change after a save arms one 30 s timer; an unchanged
    snapshot isn't written.
  - Degraded places:
    - Inside an archive → the folder holding it, with the archive selected.
    - Search results → the place the search started from.
    - AirDrop → home (no discovery at launch).
    - A missing folder → its nearest existing ancestor, without selection or scroll.
    - Column view → the active column's folder.
- §8 Per-folder views: a folder reopens in the view it was last shown in, as recorded in
  `folders.toml`. A folder gets an entry when its view, sort, columns or icon size change. A
  folder never seen opens in the default view. The parent's "Browse in" comes before the folder's
  own last view, and "Always open in" comes before both. The window's current view never carries
  into another folder.
- §8 Vim mode:
  - The keyboard cursor can leave the selection. `j`/`k`, `gg`/`G`, `Ctrl+d`/`u` and `n`/`N` move
    it, and normally the selection follows (one item).
  - `v` pins the selection. After that, motions move only the cursor, drawn as an accent focus
    ring, and `v` adds or removes the item under it. When the last marked item is removed, the
    selection follows the cursor again.
  - `V` starts a visual range at the cursor. The selection is whatever was marked before, plus
    every item from there to the cursor; the status bar shows VISUAL. `V`, `v` or Escape ends
    the range and keeps its selection; Escape again clears it. A click resets to the normal
    behaviour.
  - Rename is `cw` ("change word"): inline rename for one item, Rename N Items… for several.
    Return still opens, as the spec says.
  - `:` opens the command palette in command mode, pre-filled with ">". In that mode the app
    leaves out places and recent files; the `search` crate's ">" filter ranks every item it is
    given.
  - `dd` in the Trash is Delete Immediately…, with the usual confirmation sheet.
  - `Ctrl+d`/`Ctrl+u` are literal Ctrl, as in Vim, whatever the command key is.
- §8 Keyboard, ⌘ = `general.command_key`:
  - Every ⌘ chord outside the keymap table goes through `keymap::is_command`/`command_chord`
    or the keymap itself: Quick Look (close with the Quick Look or Close bindings, ⌘F full
    screen, Open binding or ⌥O to open), Get Info and Disk Usage (Close binding; Disk Usage also
    Enclosing Folder and Move to Trash), alerts (⌘.), ⌘-click to toggle selection, ⌘-double-click
    to open in a new tab.
  - These stay fixed and can't be remapped: arrows, Home/End, Escape, Space and Return in
    sheets, Tab, type-select letters, Vim keys, and Ctrl+` (spec). Text fields (`ui::TextEdit`)
    keep Ctrl+A/C/V/X/Z, the Linux convention, whatever the command key is.
- §8 Add to Sidebar is ⌃⌘T as in Finder. With ⌘ = Ctrl it is Ctrl+Super+T, and with ⌘ = Super it
  is the same chord. It collides with nothing (`keymap::all_defaults_are_distinct` covers both
  settings).
- §8 Keyboard editor:
  - Overrides in `shortcuts.toml` are stored modifier-neutral: `Cmd` is the command key and
    `Control` is the other of Ctrl/Super (the ⌃ role). A recorded shortcut therefore follows a
    later change of "Use Super as Command". Older literal overrides are converted on load,
    relative to the current setting.
  - A command with aliases shows its primary shortcut and a "+N" badge instead of a truncated
    "A / B" label.
