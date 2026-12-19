# Finder development log · 2026-12-17

The live requirements are in [DESIGN-POWER-FEATURES.md](DESIGN-POWER-FEATURES.md). The December 16 handoff predates some uncommitted work. Four earlier workflows live in .codex/agents alongside seven area-specific roles. Use AGENTS.md and the private tools/dev/isolated and tools/dev/headless runners.

## Baseline before feature edits

Rust 1.100.1, Linux. Private HOME, XDG homes and session bus, cargo test --workspace --locked --offline --no-fail-fast passed **391** including doctests. Only live_udisks_snapshot was ignored. This is a broader count than the prior 223 backend tests. Cargo warned about colliding bench examples. Xvfb split/filter screenshot reproduced the first-character bold bug.

| Spec | Starting implementation and verification still needed |
| --- | --- |
| §1 | Preserve default chrome. Check reduced motion, optional tools, safety, theme, focus, shortcuts, causal sound and async work throughout. |
| §2, §6 | Split, per-pane history, transfer commands, drag targets and fuzzy filter already present. Verify all views, search, focus, text spans, stale generations and drops. Integrate term engine and follow behavior. |
| §3 | fsx has regex/sequence preview, undo and archive APIs. Connect batch sheet, virtual tree, safe extraction, drag, cache, passwords and preference. |
| §4 | Git UI already wired. Verify refresh, badges and settings. Wire list sizes, size sort, usage utility and sunburst. |
| §5 | Verify helper boundary separately before release. Wire permissions, device and server UI, favorites, private credentials and optional Secret Service. |
| §7 | Replace legacy execution path with ext discovery, conditions, compatibility, settings and errors. (Done 2026-12-17, see below.) |
| §8 | FolderViews and favorite reorder/removal exist. Verify persistence. Complete bookmarks, live remapping, Vim navigation and multi-window session recovery. |
| Icons | Existing runtime icns loading. Check alerts, aliases, transparent fallback and trash state. |
| Wider handoff | Gallery, Settings, places, packaging and default file manager exist. Reconcile old gaps in portal, DnD, search, CI, regression tests and parity. Keep private reference images out of git. |

Record only verified outcomes below. Do not infer real hardware or desktop compatibility from mock tests.

## §2 Terminal drawer · 2026-12-17

Verified on private Xvfb (`tools/dev/headless`), light/dark, scale 1 and 1.25: lazy start, attributes and wide characters, Follow Folder both ways with the deferred `cd`, split view, grabber drag with rubber band, detent and flick-to-close, scrollback kept across hide/show, wheel, selection, Ctrl+Shift+C/V, external file drop, exit and Restart, window close ending the shell's job. Fixed the filter's first-character bold bug in `gfx` (unit test) and took the monospace family from fontconfig. Unverified: Wayland on-screen look, an item dragged from the file view, IME composition, zsh/fish. Details in HANDOFF.md and §9.

## §4 Disk Usage and folder sizes, §3 archive drag-out · 2026-12-17

Verified on private Xvfb (`tools/dev/headless`, isolated HOME/XDG). Fixtures were generated under the session scratchpad. `tools/dev/cb test -p finder`: 46 passed. The new tests are `usage::*` (Smaller Items merging, mount-point tiles, pruning sizes and counts), `model::size_sort_uses_calculated_folder_sizes` and `keymap::all_defaults_are_distinct` with Ctrl+Alt+U. No new compiler warnings.

**Disk Usage**
- Opens from Ctrl+Alt+U, the background menu, the palette (on a selected folder) and a click on the status bar's free-space text.
- Sunburst checked in light and dark: one tag hue per top-level branch, lighter rings, desaturated files.
- Hover lights the segment and its list row, with the footer showing name, size and percent.
- A click zooms with the spring, captured mid-flight interpolating angle and radius. Reduced motion cross-fades instead (also captured mid-fade).
- The centre shows the focused folder and its total.
- The list context menu works:
  - Show in Enclosing Folder navigated the browser to the parent folder and selected the item.
  - Move to Trash moved `Movies` into the fixture Trash. The chart dropped to 524.2 MB and 14 folders, 80 files.
  - Ctrl+Z in the browser restored it on disk and in the chart.
- Scanning /usr (276k files, 10.5 GB) worked.
- Idle cost: 0 CPU ticks and 0 frames over 4 s after the scan.

**Folder sizes** (View Options ▸ Calculate all sizes, per folder, with Use as Defaults)
- The "—" placeholder shows, then values arrive. Rows on screen go first, and rows scrolled into view jump the queue once scrolling stops (with an artificial 60 ms/result delay).
- Size sort re-sorted as values landed and kept the selected row at the same screen position.
- An atime-only watch event no longer re-measures, which had caused an endless loop of walks.

**Archive drag-out**
- A drag from `test.zip` starts at once with staged paths. Dropping on the sidebar's Documents ran an "Extracting 2 items" job and logged the ExtractEntries branch.
- The files matched the zip byte for byte and had the archive's modes, not the read-only cache modes.
- A drop onto an existing `top.txt` showed the replace/keep-both conflict sheet and did not overwrite.
- Ctrl+Z moved the extracted items to the Trash.
- The staging folder was removed after the drop. On quit the `archive/` cache folder was removed.
- The status bar reads "2 of 3 selected, read-only archive".

**Unverified**
- A real XDND drag to another app (the drop was simulated with `dnddrop`) and the race described in §9.
- Cancelling a scan that is still running when the window closes: scans of the fixtures and /usr finished within about 1 s.
- Network and MTP folders being skipped.
- The Wayland look.

## §7 Quick Actions, §5 Get Info padlock and permission wording · 2026-12-17

Verified on private Xvfb (`tools/dev/headless`, isolated HOME/XDG/D-Bus, fixtures under the session scratchpad). `tools/dev/cb test -p finder`: 51 passed. The new tests are `quick::menu_block_inline_submenu_and_switches`, `quick::hostile_names_are_passed_as_data`, `prefs::quick_action_switches_roundtrip`, `prefs::old_actions_keep_inline_placement_up_to_three`, `actions::presets_convert`, `admin::permission_sentences_follow_the_operation`, `admin::get_info_requests_are_exact_and_validated` and `getinfo::privilege_cycle`. Cargo no longer warns that `ext` is unused, and there are no new warnings.

**Quick Actions** (the legacy `sh -c` runner is gone; everything runs through `ext`)
- One right-click on `it's a "$(touch PWNED)" file.txt` and its submenu entries ran seven sources. Each wrote its marker next to the file on disk, and no `PWNED` file was created anywhere:
  - an own action (`touch %f.own-marker`);
  - the fourth own action, migrated into the submenu;
  - an `extension.toml` argv action;
  - a test-conditioned extension action (`Demo ▸ Checks`);
  - a Nautilus script;
  - a Nautilus script in a subfolder, which became the nested `Sub Folder` submenu;
  - a Thunar `uca.xml` action;
  - an executable Dolphin service menu (`Dolphin Things` submenu).
- An own background action wrote `background-own-marker` into the folder.
- Menu: the first three own actions sit inline after Tags…, and the rest are in a Quick Actions submenu with nested submenus.
- Conditions:
  - On a folder, files-only actions (own, extension `kinds = ["files"]`, Thunar) are hidden.
  - On `image.png`, the `test` action (accepts only `*.txt`) is absent. On the `.txt` file it is present.
- An unknown `when` field in `extension.toml` skips only that action. Settings shows the problem as quiet secondary text.
- Migration: an old `settings.toml` without `show_in_menu` kept the first three inline. The fourth was written back as `show_in_menu = false`.
- Failure: an action that writes to stderr and exits 2 shows the sheet "The action “Own Fail” couldn’t be completed." Show Details expands to the stderr text in a monospaced box.
- Settings ▸ Actions shows the My Actions, Extensions and From Other File Managers sections, with per-source switches, per-action checkboxes and the "Show in menu" option. Turning off Nautilus scripts persisted `"source:nautilus" = false` and removed both Nautilus entries from the next menu.

**Get Info padlock**
- On `/etc` (root-owned) with the helper not installed, the padlock is hidden.
- With the display-only test hook `MACSUITE_SCRIPT_ADMIN=1`:
  - The padlock shows "Click the lock to make changes." Clicking it shows owner/group pop-ups and the unlocked lock.
  - A privilege change gives "The operation can’t be completed because the Finder helper isn’t installed." without starting pkexec. /etc is unchanged.
- Unit tests cover the exact SetMode/SetOwner requests and the 0o1777 cap.

**Permission wording**
- New Folder in a read-only folder now reads "The folder “untitled folder” can’t be created because you don’t have permission to access “ro”." It was "…can’t be opened because you don’t have permission to see its contents."
- Per-operation sentences (move, copy, duplicate, rename, trash, delete, extract, compress, alias, permissions) are unit-tested. The Authenticate offer uses the same sentence as its title, with [Cancel] [Authenticate…].

**Unverified**
- The installed-helper path: polkit prompt, a real SetMode/SetOwner, and the Authenticate offer reaching pkexec. The helper isn't installed, and pkexec was never run.
- Wayland.
- An action run in a terminal window: terminal detection is code-reviewed only.
- A running `test` condition arriving while a menu stays open: the in-place update and reopen paths are code-reviewed, not captured mid-flight.
- Remote and removable conditions on real mounts.

## §8 Session restore, per-folder views, Vim mode, keymap · 2026-12-17

Verified on private Xvfb (`tools/dev/headless` runner with isolated HOME/XDG/D-Bus; several captures per run). The fixtures were generated in the session scratchpad. `tools/dev/cb test -p finder`: 61 passed, with no new compiler or clippy warnings in the changed code. The new tests are:
- `session::*`: a split tab round trip, the nearest-ancestor fallback with selection checks, damaged and future files, and a restore waiting for the listing.
- `vim::*`: marking, visual ranges, visual from follow.
- `browser::tests::folders_reopen_in_their_own_view`.
- `keymap::overrides_follow_the_command_key` and `keymap::chords_render_in_lookup_order`.

`session.rs` was an orphan that never compiled. It was rewritten and wired in.

**Session restore**
- **Round trip.** Set up a split (left: work in List sorted by Size, doc10 selected; right: alpha with a08 selected, right focused), a second tab (gamma) and the terminal drawer, then quit. The relaunch with no paths matched the pre-quit capture except Back (history isn't saved) and the drawer's hover ✕. The drawer's shell started again. `session.toml` stayed byte-identical after the second quit.
- **Read time.** The file was read on the worker in 0.3–0.96 ms (logged).
- **Slow file.** With `session.toml` replaced by a FIFO, a default home window opened at 120 ms. When the data was written 4 s later, the restored window replaced it and only one window remained.
- **Geometry and scroll.** A session edited to 860×480 with the status bar on reopened at 860×480 with the status bar. A List pane saved at scroll 300 with a20/a21 selected reopened scrolled to a16 with both rows selected.
- **Fallback.** Deleting `deep/inner` after saving `deep/inner/leaf` reopened `deep`. The new `session.toml` has `folder = …/deep` and an empty selection.
- **When it doesn't restore.** With `reopen_windows = false` it opened home and logged no restore. Launching with a path opened that folder only.
- **Coalesced save.** One change, then no quit: `session.toml` was written once, about 31 s after launch, and not again during the remaining 10 s.

**Per-folder views**
- alpha was set to List. beta, never visited, then opened in Icons. Back in alpha it was List again.
- After a restart (restored into beta, Icons), alpha still opened in List. `folders.toml` holds only alpha (`view = "List"`).

**Vim mode**
- `j v j j v j V j j` in a 40-item list selected a01, a03, a04, a05 and a06, with the focus ring on a06 and the VISUAL label. Escape removed the label and kept the selection and the ring.
- `G` started scrolling with no further input: mid-scroll at 0.3 s, a40 at the bottom with its ring at 0.7 s. `End` without Vim and `Ctrl+d` ×2 (to a27) also scrolled without further input.
- `:` opened the palette with ">" and commands only. ">hid" listed the Show or Hide commands.
- `cw` started an inline rename of a01.
- `dd` in the Trash showed "Are you sure you want to delete “old1.txt” immediately?". Delete removed `old1.txt` and its `.trashinfo` from the fixture Trash.

**Keymap (`command_key = "super"`)**
- Ctrl+2 did nothing and Super+2 switched to List. Super+, opened Settings.
- Get Info stayed open after Ctrl+W and closed after Super+W.
- Settings ▸ Keyboard showed "Super+…" labels and "+1" badges (Open; Move to Trash; Empty Trash… shows "Ctrl+Shift+Backspace" plus "+1", no longer truncated).
- New Folder recorded as Super+Shift+Y was written to `shortcuts.toml` as `new-folder = "Cmd+Shift+Y"`. Turning "Use Super as Command" off relabelled it Ctrl+Shift+Y, and `settings.toml` got `command_key = "ctrl"`.

**Real home.** `~/.config/macsuite-finder` (absent), `~/.local/state/macsuite-finder` (only the 2026-12-16 `panel-folders.toml`), `~/Desktop`, `~/.config/mimeapps.list` and `~/.local/share/dbus-1/services` were unchanged after all runs.

**Unverified**
- Maximized and full-screen restore: Xvfb has no window manager. Only the size path was exercised.
- Wayland.
- Multi-window sessions: the code orders windows by id, but every run had one window.
- ⌘-click and ⌘-double-click with Super: the script can't hold a modifier during a click. This is code-reviewed (`keymap::is_command`).
- Quick Look keys with Super: the script can't send keys to the Quick Look window.
- `n`/`N` over a filter.
- Restoring a pane that was inside an archive or showing search results: that fallback is code-reviewed only.

**Small audit fixes (headless Xvfb, isolated fixture)**
- **Alert icons.** With generated `caution.png` (orange) and `app-icon.png` (blue) in the fixture's `$XDG_DATA_HOME/macsuite-finder/icons/`, the Empty Trash sheet showed the orange square with the blue badge.
- **Colour icons.** In the path bar, a generated `drive-internal.png` replaced the root and `/tmp` (a mount point) crumbs, and a generated `trash-full.png` replaced the Trash `files` crumb while the fixture Trash held an item. The sidebar kept its monochrome symbols. Unused `icons::*` constants removed. `by_name` has no `dead_code` allow now.
- **Rename N Items.** Typed "xyz" in Find, Tab, typed "abc", Shift+Tab (Find selected), Tab: the Replace field showed the selection and Find showed none.
- **Connect to Server without a volume monitor.** Now answers with the "The connection couldn’t be completed." sheet. Unverified on screen: the monitor always exists in the app, so the branch can't be reached in a run.
- **Unverified.** Real external drives, network mounts, discs and GVfs hosts (no such mounts in the sandbox); only the mount-table path was exercised through `/` and `/tmp`. Trash full/empty switching is cached for 2 s. Get Info and the list view use the same function but weren't captured.

## Idle CPU with unknown-type files, Trash state off the UI thread · 2026-12-17

Verified on private Xvfb (`tools/dev/isolated` + `xvfb-run`, isolated HOME/XDG/D-Bus). Idle cost was measured as `/proc/<pid>/stat` utime+stime over 5 s, starting 7 s after launch (100 ticks/s = one core).

**Runaway redraw (fixed).** Any folder with a file whose type needs content sniffing (`x.bin`, `z.dat`, files with no extension, executables, symlinks to such files, huge files) redrew forever, at about 670–780 ticks per 5 s in every view and with Quick Look open. Cause: notify 9's default watch mask includes `IN_OPEN`. The `fsx::dir` watcher's own sniff (`Entry::sniff_mime`) opened the file, which came back as a change, so the folder sent an `Upsert`, sniffed again and so on. Fix in `crates/fsx/src/dir.rs`: the watcher uses `EventKindMask::CORE | ACCESS_CLOSE`, and `changes_content` drops open, read and close-nowrite events. Tests: `dir::tests::sniffing_does_not_loop` (fails without the fix) and `read_access_is_not_a_change`.

Idle ticks per 5 s, before → after. Views: icons, list, columns, columns with the item selected (preview column), gallery, Quick Look.

| Folder contents | icons | list | columns | col+sel | gallery | Quick Look |
| --- | --- | --- | --- | --- | --- | --- |
| generic `x.bin` (1 KB random) | 671 → 0 | 740 → 2 | 671 → 0 | 685 → 0 | 744 → 1 | 697 → 2 |
| executables (ELF, `#!` script, no ext) | 674 → 1 | 718 → 0 | 689 → 0 | 685 → 0 | 732 → 0 | 674 → 1 |
| symlink to unknown-type file | 679 → 1 | 735 → 0 | 679 → 1 | 677 → 0 | 782 → 1 | 673 → 1 |
| broken symlink | 0 → 0 | 0 → 0 | 0 → 1 | 0 → 0 | 1 → 0 | 1 → 1 |
| fifo | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 0 | 0 → 1 | 0 → 1 |
| socket | 0 → 0 | 1 → 0 | 1 → 0 | 0 → 1 | 0 → 0 | 1 → 0 |
| unreadable (mode 000) | 0 → 1 | 0 → 0 | 0 → 1 | 1 → 1 | 0 → 2 | 1 → 0 |
| no extension (binary + text README) | 727 → 0 | 720 → 1 | 693 → 0 | 674 → 0 | 733 → 0 | 683 → 1 |
| huge sparse 5 GB `.dat` | 697 → 0 | 728 → 2 | 673 → 1 | 681 → 1 | 724 → 0 | 717 → 0 |
| `.desktop` file | 1 → 1 | 0 → 0 | 2 → 1 | 1 → 1 | 0 → 0 | 1 → 0 |
| PDF content as `doc.xyz` | 684 → 1 | 747 → 1 | 678 → 1 | 686 → 0 | 732 → 1 | 682 → 0 |
| PNG content with no extension (thumbnail) | 697 → 1 | 730 → 0 | 673 → 1 | 714 → 1 | 757 → 0 | 675 → 2 |

Also after the fix: generic folder with `MACSUITE_REDUCE_MOTION=1`, 5 ticks in 30 s; the verifier's `docs` folder (with `big.bin`), 3 ticks in 30 s.

**Trash count and mount table off the UI thread.** New `crates/finder/src/trashstate.rs` caches the Trash count and the mount table app-wide. One worker (`trash-state`) recounts at startup. It also recounts on inotify changes to every trash `files/` folder (the nearest existing ancestor while the home Trash doesn't exist yet), after Trash, Empty Trash, Put Back and Delete Immediately jobs, and on volume events. Changes arriving together are folded into one recount (120 ms, at most 1 s). When the Trash goes full↔empty or the mounts change, the worker posts `AppMsg::TrashState`. The app then rebuilds every sidebar and redraws browser and Get Info windows. With nothing happening the worker sleeps in a blocking receive. These callers now read the cache: `icons::special_icon` (no more 2 s Trash recount and 5 s mountinfo parse while drawing), `sidebar::build_sections_with`, the Trash context menu and `Cmd::EmptyTrash`.

Empty Trash uses the cached count only when it is current: counted, no change reported since, and every trash folder watched (otherwise counted under 2 s ago). If not, the window asks the worker to recount (`AppAction::CountTrashThenEmpty`), and `BrowserWindow::empty_trash` runs with the true count when the result arrives. Tests: `trashstate::tests::*`.

On screen (fresh isolated home):
- The sidebar symbol went empty → full after ⌘⌫ on a file.
- It went full after an external write into `Trash/files`, while the Trash folder didn't exist at launch.
- It went empty after Empty Trash ▸ "Empty Trash", full again on an external add, and empty on an external remove.
- Empty Trash pressed during a burst of 25 external additions went through the recount path, then showed the sheet, and the Trash was emptied on disk.
- The colour Trash crumb in the path bar changed full↔empty with the state.
- Idle after all of this: 0 ticks over 5 s.

`tools/dev/cb test -p finder`: 63 passed. `tools/dev/cb test -p fsx`: passed three times. No new compiler warnings, and clippy and rustdoc found nothing in the changed code. No DBG lines are left.

Unverified or left as is:
- A trash folder created on another volume by another app isn't seen until the next recount (job, volume event or other trash change). Only existing volume trash folders are watched.
- `sidebar::mounted_volumes` still reads `/proc/self/mounts` on the UI thread. It runs only until the volume monitor's first list arrives, and procfs reads don't block.
- No real network mounts were tested.

## Final polish · 2026-12-17

Resumed after the idle-CPU fix. All app runs used isolated HOME, XDG directories and D-Bus,
with private Xvfb displays and app-window-only captures.

- **Archive Extract.** With no selection, a multi-root `x.tar.gz` now produces `x/` containing
  the archived files. A repeat with `x/` present produced `x 2/`; Undo moved only `x 2/` to the
  fixture Trash. Explicitly selecting `a.txt` extracted only that file beside the archive. The
  password-capable `fsx::JobSpec::ExtractAll` reuses the existing Expand layout. Backend tests
  also covered ZIP, tar.gz, tar.zst and 7z, single-root layout, cancellation and encrypted retries.
  With Xfwm4 on a private Xvfb display, an XTest pointer drag from an archive onto the Documents
  sidebar item highlighted and spring-loaded the target, then extracted `a.txt` with the exact
  source bytes. This exercised the X11 drag protocol through the app's normal pointer path.
- **Search.** After typing a query and pressing Escape, Ctrl+K, Ctrl+J and Ctrl+, opened their
  respective palette, view options and Settings without requiring a click in the file view.
- **Error and rename sheets.** A failed New Folder in a read-only directory shows Try Again and
  OK (OK is the default); restoring directory write access and choosing Try Again created the
  folder. Multi-item Duplicate shows Stop, Skip and Try Again with Apply to All and names the
  original item if creating its temporary copy fails. Escape left both originals intact.
  Replacing a complete regex stem with an empty string, while retaining its extension, shows
  Empty name and disables Rename even when the proposed extensions collide.
- **Optional shortcuts.** Searching Keyboard for AirDrop produced no rows without a picker and
  both Go and Share rows with a fixture executable on PATH. With no picker, recording Ctrl+Shift+R
  for New Folder saved `new-folder = "Cmd+Shift+R"`. A relaunch with the fixture executable
  present kept that explicit shortcut and created `untitled folder` on disk. The real picker was
  never invoked.
- **Build cleanup.** Removed unused Finder functions, fields and an action; removed unused
  workspace dependencies `sound` and `anyhow` (the direct Finder sound dependency is still used)
  and `fsx`'s unused `url` dependency. The VCS and extension benchmark examples now have distinct
  names (`vcs_bench`, `ext_bench`) with updated invocation instructions.
- **Session window geometry (X11).** A maximized or fullscreen window used to save the
  maximized dimensions as its normal size. With Xfwm4 on a private Xvfb display: a window
  resized to 910×510 then maximized saved `width = 910, height = 510, maximized = true`,
  reopened maximized, and returned to 910×510 when un-maximized; the same held for fullscreen
  at 940×520. An ordinary 860×480 resize was restored as 860×480. Window position is not
  restored. Wayland was not verified: no compositor could start without the real GPU devices.
- **Flaky `elevate` test.** `malformed_oversized_and_wrong_version_input` failed once in a
  full workspace run with a broken pipe: the helper correctly stops reading an over-limit
  request and exits, so the test's write of the remaining bytes can race that exit. The test's
  `invoke` now treats a broken pipe on stdin as expected. Helper code unchanged.

Final checks (2026-12-18): `tools/dev/isolated cargo test --workspace --locked --offline`:
441 passed, 0 failed, 1 ignored. `cargo build -p finder` has no warnings. Clippy reports only
style warnings that predate this pass, such as `large_enum_variant` on `app::Msg`.

## Optional standalone AirDrop integration

AirDrop is developed alongside Finder as its own Linux application and Rust session service. Finder discovers the installed CLI, provides the virtual AirDrop destination, routes multi-selection and recipient-specific drop requests to the shared picker, and opens discoverability settings through the standalone app. The Share submenu and toolbar menu include a noninteractive filename/count preview with available actions. Device names are unverified. The context menu and standalone application work independently of Finder's installation through the supported desktop adapters.

Isolated workspace builds and scripted private Xvfb checks covered the four folder layouts, search and split selection, sidebar navigation, shortcut handling, recipient drops, and exact CLI path handoff. The revised toolbar popover also handed off the exact fixture filename. See the sibling AirDrop project's verification and protocol documentation for networking and hardware results. Contacts Only, AirDrop codes, native Apple device transfers and broader desktop/compositor verification remain outstanding.

## First public release verification · 2026-12-19

Release version: 0.1.1 (the existing 0.1.0 tag is retained as local development history).

- Initial locked, offline isolated workspace run on Arch Linux: 535 passed, 0 failed, 1 ignored; Finder built and reported 0.1.1.
- Private Xvfb, software Vulkan, isolated XDG directories and D-Bus: checked light and dark appearance, icon/list/column/gallery views, name search, Quick Look and New Folder. The folder was present on disk and only the requested synthetic search result was displayed. A generic binary file remained idle at 1 CPU tick over 5 seconds after startup.
- The existing synthetic search benchmark (100,000 in-memory records, 10,000 real temporary records, 16 MB text, 10 iterations) measured a 42.3 ms normal-priority crawl, a 0.87 ms p95 indexed filename query, and a 0.40 ms p50 rare indexed content query. These are local fixture measurements.
- History and candidate files passed Gitleaks. Cargo Audit found no vulnerability advisories and one unmaintained dependency (`ttf-parser`). Cargo Deny passed. Review of screenshots, GIF samples and prior media found synthetic fixture content. The experimental privileged helper and policy are excluded from official packages pending deeper review; source policy authorization now requires fresh admin authentication per request.
- Independent native Wayland smoke test: Weston 15.0.1, headless Pixman kiosk, private runtime directory and D-Bus; no X11 display. Finder created the fixture `Wayland Smoke` folder and exited successfully. Wayland tracing recorded an xdg-toplevel and surface/frame callbacks. This exercises a non-Hyprland compositor; the full GNOME/KDE/other compositor matrix remains unverified.
- Final isolated workspace run after the updater recovery and layout fixes: 537 passed, 0 failed, 1 ignored (42 test groups). Dependency-lock validation and production build checks also passed.
- Update engine: 88 backend tests passed, including signed download, rejection of bad signatures/digests, resumed and cancelled downloads, package-specific instructions, interruption recovery, and rollback retry. Strict updater Clippy and API documentation checks passed. Native update UI was exercised with a signed simulated release and a real AppImage: download, install, restart, restore the previous image byte-for-byte, restart again, and verify three preseeded settings survived. The simulated successor used the same app binary with a test marker, advertised as a newer version. A live update between two independent public stable releases remains to be exercised when the second one exists.
- Optimized production build completed with the release script, reported 0.1.1, and contained no account-home path strings. Locally built tarball, DEB, RPM and AppImage all passed extracted executable checks. Private fresh user and relocated installs, portal opt-in/reinstall, conflict rejection, preferences retention, uninstallation and service-file paths passed. Ed25519 signature and each SHA-256 verified. The local Arch-linked artifacts are kept private; public binaries are built on Ubuntu 22.04 by the tag workflow.
- GitHub Ubuntu CI exposed terminal marker ordering and interrupt-following differences with Dash, so the test marker now runs on the same shell line and waits for the next prompt; deferred directory following waits for an interrupt acknowledgment, with a guarded canonical-mode fallback. All 22 terminal tests passed three consecutive runs each on Arch Bash, Arch Dash, Ubuntu 22.04 Dash and Ubuntu 24.04 Dash. Terminal Clippy and API docs passed. The release pipeline now gates publication on parallel Ubuntu 22.04 tests, package smoke/signing and reusable security checks.

### Published release verification

- [Finder 0.1.1](https://github.com/jacobpowaza/MacSuite-Finder/releases/tag/v0.1.1) was published as a stable release by the [tag workflow](https://github.com/jacobpowaza/MacSuite-Finder/actions/runs/50517252893). Ubuntu 22.04 workspace tests, package build/smoke/signing, Gitleaks, Cargo Audit, Cargo Deny and the publication job all passed. The tag points to commit `045b483`; the subsequent README-only change uses an Apple-hosted Finder icon for the repository header.
- Every public download was fetched without authentication. All four package SHA-256 digests and the detached Ed25519 signature verified. The public binaries report 0.1.1, require at most GLIBC_2.35, and contain no developer or CI workspace path strings. The downloaded tarball, DEB, RPM and AppImage passed the package smoke tests. The fresh public tarball installation also launched on a private Xvfb display, created a folder that was verified on disk, and uninstalled successfully.
- A separate isolated harness used the production GitHub updater against the actual published assets with a simulated older installation version. Both the AppImage and the user tarball were discovered, downloaded, signature-verified, installed, launched and reverted to the exact previous binary bytes with the fixture settings preserved. A two-version public stable-to-stable update will be exercised when a second stable release exists.
