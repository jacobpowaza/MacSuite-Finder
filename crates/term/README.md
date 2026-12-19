# term — terminal engine for the terminal drawer

This crate is the engine behind the terminal drawer in `docs/DESIGN-POWER-FEATURES.md` §2. It runs the shell in a PTY and emulates the terminal. Emulation comes from `alacritty_terminal` 0.26 (VT parser, grid, reflow, 10,000-line scrollback).

The crate also handles:
- Key and paste encoding.
- Colour resolution.
- Directory following between the shell and the browser pane.

It contains no UI code.

## Dependencies
- `alacritty_terminal` 0.26 with `default-features = false`, so no serde. It also pulls in vte, polling, signal-hook and parking_lot 0.12, but only its `Term` and the parser are used. Its tty and event-loop code isn't used, because it registers a process-wide SIGCHLD handler and calls `exit()` on errors.
- `libc` from the workspace. `posix_openpt`, `pidfd_open`, `eventfd`, `poll`, `tcgetpgrp`, `kill`.
- `parking_lot` from the workspace.
- `percent-encoding` from the workspace.
- `log` from the workspace.

## Threads and cost
- **No session:** nothing runs and nothing is allocated.
- **After `Session::spawn`:** there is one thread, `term-io`. It blocks in `poll(2)` on the PTY master, a pidfd for the shell, and an eventfd waker. It has no timers. The only timeout is alacritty's 150 ms synchronized-update (DECSET 2026) deadline, and it is armed only while an application holds a sync update open.
- **Idle cost, measured:** 0 CPU ticks in 3 s; the thread sits in `poll_schedule_timeout`. Measured on an Intel Core Ultra 5 235 (14 threads), Linux 7.3.
- **Throughput, measured:**
  - `cat` of a 38.9 MB file at 120×40: 88–89 MB/s end to end, with the UI side taking a snapshot every 16 ms.
  - `snapshot()` of a 120×40 screen: 115–140 µs average in release, 230 µs in dev. These numbers came from one-off probe tests on the same machine, with the file warm in the page cache.

## API

```rust
let mut s = Session::spawn(SessionOptions::new(folder), move || waker.wake())?;
s.resize(cols, rows, cell_w, cell_h);           // grid reflow + TIOCSWINSZ (SIGWINCH)
let snap = s.snapshot();                        // or snapshot_into(&mut reused)
for ev in s.take_events() { /* TitleChanged, CwdChanged{path,by_user}, Bell, CopyToClipboard, Exited */ }
s.send_key(Key::Up, Mods::NONE);               // or write_input(&[u8])
s.paste(text); s.insert_paths(&paths);         // bracketed when the app enabled it
s.scroll(lines);                               // + = towards history; arrows in alt screen
s.select_start(x, y, SelectionKind::Word); s.select_extend(x, y); s.selection_text(); s.select_clear();
s.cd(&path)?;                                  // Sent | Deferred | AlreadyThere
s.foreground_is_shell(); s.shell_cwd(); s.exited(); s.restart()?;
```

### `Session`
| method | notes |
|---|---|
| `spawn(opts, notify: impl Fn() + Send + Sync + 'static) -> Result<Session, TermError>` | Starts `opts.program`, else `$SHELL`, else `/bin/sh`. If `$SHELL` fails to start, it retries with `/bin/sh`. |
| `restart(&mut self) -> Result<(), TermError>` | Hangs up the old shell and starts a new one with the same options, current size and current palette. Scrollback is cleared. |
| `pid() -> i32` | The shell's pid, which is also its pgid and sid. |
| `exited() -> Option<i32>` | The exit code, or 128 + the signal number if the shell was killed. |
| `foreground_is_shell() -> bool` | `tcgetpgrp(master) == shell pid` |
| `shell_cwd() -> Option<PathBuf>` | The last OSC 7 path if one was seen, else `readlink /proc/<pid>/cwd`. One syscall. |
| `cd(&Path) -> Result<CdStatus, TermError>` | See "Directory following". |
| `pending_cd()`, `cancel_pending_cd()` | Inspect or drop a deferred `cd`, for example when Follow Folder is turned off. |
| `resize(cols: u16, rows: u16, cell_w: f32, cell_h: f32)` | Clamped to at least 2×1. Unchanged sizes are a no-op. |
| `size() -> GridSize` | |
| `set_palette(Palette)` | Takes effect on the next snapshot. |
| `write_input(&[u8])` | Raw input. Scrolls the view to the bottom. Never blocks; input the PTY can't take yet is queued for the I/O thread. |
| `send_key(Key, Mods) -> bool`, `key_mode() -> KeyMode` | Encodes with the current DECCKM state. |
| `paste(&str)`, `insert_paths(&[P])` | Bracketed paste when DECSET 2004 is on. Paths are shell-quoted, joined with spaces, and followed by a trailing space. |
| `focus_changed(bool)` | Sends `CSI I` / `CSI O` when DECSET 1004 is on. |
| `scroll(i32)`, `scroll_to_bottom()` | In the alternate screen, the wheel sends ↑/↓ instead, as Terminal.app does. |
| `select_start(x, y, SelectionKind)`, `select_extend(x, y)`, `select_clear()`, `selection_text() -> Option<String>` | `x`/`y` are pixels from the grid's top-left. `SelectionKind` is `Simple`, `Word`, `Line` or `Block`. Line selections end with `\n`. |
| `title() -> Option<String>` | |
| `is_dirty() -> bool` | |
| `take_events() -> Vec<TermEvent>` | |
| `snapshot() -> Snapshot`, `snapshot_into(&mut Snapshot)` | |

**`notify` contract:**
- It is called on the I/O thread with no lock held.
- It fires when the screen goes from clean to dirty, or when the event queue goes from empty to non-empty.
- It doesn't fire again until the UI calls `snapshot*()` (screen) or `take_events()` (events). A drawer that is hidden and never snapshots gets one notification for the screen, however much output arrives. The `notify_is_coalesced_until_snapshot` test shows at most 2 notifications for 3,000 lines of output.
- On each notification, a hidden drawer should still call `take_events()` so it sees `Exited` and `CwdChanged`.

**Drop:**
- Sends SIGHUP to the shell's process group and to the foreground job's group. It doesn't block.
- The I/O thread then reaps the shell. If the shell is still alive after 1 s, the thread sends SIGKILL to its group and reaps it.
- Tests check that `/proc/<pid>` disappears (zombies would remain) for both the shell and a foreground `sleep 100`.

### `Snapshot`
- **Sizes:** `cols` and `rows`.
- **`lines: Vec<Row>`:** each `Row` has `cells: Vec<Cell>` (always `cols` cells) and `wrapped`.
- **`Cell`:**
  - `ch`
  - `fg` and `bg`: final `Rgb` values, with bold-as-bright, dim, inverse and hidden already applied.
  - `flags: CellFlags`:
    - Font and decoration: `BOLD`, `ITALIC`, `UNDERLINE`, `DOUBLE_UNDERLINE`, `UNDERCURL`, `STRIKEOUT`.
    - Already reflected in the colours (informational): `INVERSE`, `DIM`, `HIDDEN`.
    - Wide characters: `WIDE` and `WIDE_SPACER`.
    - `SELECTED`: the renderer paints the selection colour itself.
    - `DEFAULT_BG`: the renderer may skip the fill.
  - `combining`: an optional slice of combining characters.
- **`cursor`:**
  - `row` and `col` in viewport coordinates.
  - `shape`: Block, Underline, Beam or HollowBlock.
  - `visible`: false when hidden by DECTCEM or scrolled out of view.
  - `wide`, `color` and `text_color`.
- **Colours:** `background` and `foreground`, after any OSC 10/11 changes.
- **`title`**
- **Scrolling:** `display_offset` and `history_size`.
- **Modes:** `alt_screen`, `has_selection`, `app_cursor`, `bracketed_paste` and `mouse_reporting`.

### Keys (`keys` module)
- **Types:**
  - `Key`: `Char(char)`, Enter, Tab, Backspace, Escape, the arrows, Home, End, PageUp, PageDown, Insert, Delete, and `F(1..=12)`.
  - `Mods { shift, alt, ctrl }`.
  - `KeyMode { app_cursor }`.
- **`encode_key`** follows xterm:
  - Cursor keys send SS3 in application-cursor mode and CSI otherwise.
  - Modified keys send `CSI 1;m X` or `CSI n;m ~`.
  - F1–F4 send SS3 P–S.
  - Shift+Tab sends `CSI Z`.
  - Ctrl+letter, Ctrl+Space/@, and Ctrl+`[ \ ] ^ _ ?` send C0 codes.
  - Alt adds an ESC prefix.
  - Backspace sends DEL; Ctrl+Backspace sends BS.

  The full table is in the `key_table` test.
- **`encode_paste`:** wraps text in brackets and strips ESC inside it, or converts LF to CR when brackets are off.
- **`shell_quote`:** POSIX single quotes, with `'` written as `'\''`.
- **`cd_command`:** returns the exact bytes sent, ` cd -- '<path>'\r`.

### Palettes
- `Palette::light()` is macOS Terminal's Basic-profile ANSI set: black on white with a grey block cursor. Green, yellow, cyan and their bright variants are darkened enough to reach at least 3:1 contrast on white.
- `Palette::dark()` is the same set on #1E1E1E with #F2F2F2 text. Blue and bright blue are lifted to reach at least 3:1 contrast.
- `bold_is_bright` (on by default) matches Terminal's "Use bright colors for bold text".
- Colour sources: indices 16–231 use the xterm cube and 232–255 the grey ramp. Truecolor (`38;2`) values pass through unchanged. OSC 4/10/11/12 overrides are honoured.
- OSC 4/10/11 queries are answered from the palette in effect.

## Directory following
- **Idle:** the shell is idle when `foreground_is_shell()` is true and the input line looks empty. The line counts as empty when nothing has been typed since Return, ^C or ^U, or a foreground job has just ended. Typing is tracked only while the shell owns the foreground, through `write_input`, `send_key`, `paste` and `insert_paths`.
- **`cd(path)`:**
  - The path must be absolute and free of control characters; otherwise it returns `TermError::InvalidPath`. After the shell has exited it returns `TermError::Exited`.
  - When the shell is idle, it types ` cd -- '<escaped>'` + Return and returns `Sent`.
  - Otherwise it stores the path and returns `Deferred`. A newer `cd` replaces a stored one.
  - If the shell is already in that folder, it returns `AlreadyThere` and drops any stored `cd`.
- **Deferred `cd`:** each time output arrives, the I/O thread checks the foreground group. Once the shell owns the foreground again and the line is empty, the stored `cd` is sent. Usually that output is the next prompt. There are no timers.
- **cwd tracking:**
  - Runs on every chunk of output while the shell owns the foreground: one `tcgetpgrp` plus one `readlink` of `/proc`. It costs nothing while a job runs or while the terminal is silent.
  - OSC 7 (`file://host/path`) is preferred once seen. It is accepted only from this host (empty host, `localhost`, the hostname or its FQDN) and only while the shell owns the foreground, so a nested `ssh` or sub-shell can't take over the reported path.
  - A change emits `TermEvent::CwdChanged { path, by_user }`. `by_user` is false when the new path matches the last `cd` sent, as typed or after resolving symlinks. The app should follow only `by_user == true`.

## Errors
`TermError` has these variants: `Pty`, `Spawn { program, source }`, `Thread`, `InvalidPath`, `Exited`. `user_message()` returns a Finder-style sentence, for example "The terminal can’t be opened because the shell “/bin/zsh” couldn’t be started." `Display` gives the technical detail.

## Tests
Run them with `tools/dev/cb test -p term`. They passed on 9 consecutive runs, each in about 1 s.

**22 tests in total.** Integration tests default to `/bin/sh` (bash in POSIX mode on Arch, dash on Ubuntu); set `MACSUITE_TEST_SHELL` to an executable path to exercise another shell. `HOME` and `HISTFILE` point into temp dirs, and every working folder is a temp dir.
- **7 unit tests:**
  - The key-encoding table.
  - Paste encoding.
  - Quoting and `cd_command`.
  - OSC 7 scanning across chunk boundaries, plus host matching.
  - The xterm cube and grey ramp.
  - Palette contrast.
- **15 session tests:**
  - Echo and the environment (`TERM`, `COLORTERM`, `MACSUITE_FINDER`).
  - Resize, checked with `stty size`, plus clamping.
  - `cd` when idle, with the `by_user: false` event and `AlreadyThere`.
  - `cd` deferred during `sleep 1`, checking that nothing is typed while the job runs.
  - `cd` deferred while a line is partly typed.
  - A user-typed `cd`, giving `by_user: true`.
  - OSC 7 taking precedence: the logical symlink path wins over `/proc`.
  - `cd` into folders whose names contain spaces, quotes, `$`, backticks, a backslash, a leading space, a leading dash or non-ASCII characters.
  - Exit code 3 detected and reaped, then restart.
  - Drop hanging up and reaping both the shell and a foreground job.
  - 300 lines of scrollback and scrolling, with the cursor hidden while scrolled up.
  - Colours and attributes: named, bold-bright, 256-colour, truecolor, inverse, underline/italic, and a palette switch.
  - Title, DECCKM, bracketed-paste mode, and character and line selection.
  - Paste and dropped paths.
  - Notify coalescing.

## Gaps and limits
- **Idle detection is heuristic.**
  - It relies on the shell using job control. bash, zsh, fish and dash do when interactive. A shell started without job control (`set +m`) keeps the foreground while running commands, so a `cd` could be typed into a running program's input.
  - There is a window of about 1 ms between the user pressing Return and the shell handing the foreground to the new job. A `cd()` that arrives in that window goes to the job.
  - Line editing that empties the line (Backspace to empty, history navigation) isn't modelled. The line counts as non-empty until Return, ^C or ^U, so the `cd` waits. That is the safe direction.
- **No mouse reporting.** Wheel and clicks are never forwarded to applications that request them (vim `mouse=a`, htop). `Snapshot::mouse_reporting` exposes the request so the UI can decide what to do. The wheel sends arrow keys in the alternate screen.
- **No kitty keyboard protocol or modifyOtherKeys.** Ctrl+Shift+letter encodes the same as Ctrl+letter. Keypad application mode isn't distinguished, because `Key` has no keypad keys.
- **Not drawn in the snapshot:** underline colour (SGR 58), hyperlinks (OSC 8) and blinking.
- **OSC 52:** copy produces a `CopyToClipboard` event that the app may ignore. Reading the clipboard is always refused.
- **Exit detection** needs pidfd (Linux 5.3 or later). On older kernels, the exit is noticed when the PTY hangs up or on the next wake-up.
- **Shell choice:** `$SHELL` is run as a non-login interactive shell, as Linux terminal emulators usually do (Terminal.app starts login shells).
- **Not verified with zsh or fish.** The integration tests were exercised using bash and dash, including the canonical-mode interrupt behaviour in Arch’s libedit-enabled dash build.
