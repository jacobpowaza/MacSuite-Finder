# portal

D-Bus integration for MacSuite Finder:

- an **XDG Desktop Portal FileChooser backend** (`org.freedesktop.impl.portal.FileChooser`,
  interface version 4: `OpenFile`, `SaveFile`, `SaveFiles`, plus `org.freedesktop.impl.portal.Request`),
- the **`org.freedesktop.FileManager1`** service ("Show in folder"),
- **single-instance activation** through `org.freedesktop.Application` on `dev.macsuite.Finder`.

The crate has no UI. The application implements small traits and gets typed requests. It uses the
workspace `zbus` 6; synchronous entry points wrap `zbus::block_on` and must not be called from a
D-Bus worker thread (for example from inside a callback of this crate). Each has an async twin.

## FileChooser backend

```rust
use portal::{ChooserUi, ChooserRequest, ChooserReply, Picked, RequestId};

struct Ui { /* handle to the UI thread */ }

impl ChooserUi for Ui {
    fn open(&self, request: ChooserRequest, reply: ChooserReply) {
        // Called on a D-Bus worker thread: hand off to the UI thread and return.
        // Later, from any thread:
        //   reply.picked(Picked::paths([path])?.with_choice("encoding", "utf8"));
        //   reply.cancelled();   // response 1
        //   reply.failed();      // response 2 (dropping the reply does the same)
    }
    fn cancel(&self, id: &RequestId) {
        // The application closed the request or quit: close that panel without answering.
    }
}

let handle = portal::run_portal_backend(Ui { /* ... */ })?; // claims the name on the session bus
handle.wait();                                                // dedicated backend process
```

`run_portal_backend` claims `org.freedesktop.impl.portal.desktop.macsuite` (fails with
`PortalError::NameTaken` if another process has it) and serves `/org/freedesktop/portal/desktop`.
`run_portal_backend_with(ui, BackendOptions { bus, bus_name, require_frontend_caller })` and the
async `serve_portal_backend` take options. `PortalHandle` gives `connection()`, `bus_name()`,
`wait()`, `shutdown()` / `close().await`; dropping it disconnects.

Applications that prefer polling use `ChannelUi::new(waker)`, which yields
`ChooserEvent::Open(Box<ChooserRequest>, ChooserReply)` and `ChooserEvent::Cancel(RequestId)` on an
`std::sync::mpsc::Receiver` and calls `waker` after each event.

### Request

| field | type | notes |
|-------|------|-------|
| `id` | `RequestId` | the request handle path; `cancel` refers to it |
| `kind` | `ChooserKind::{Open, Save, SaveFiles}` | |
| `app_id` | `String` | from xdg-desktop-portal; may be empty. Use for per-app last-folder memory, never for access decisions |
| `parent` | `ParentWindow` | `None`, `Wayland { handle }`, `X11 { xid: u32 }`, `Unknown(String)` |
| `title` | `String` | |
| `options` | `ChooserOptions` | below |

`ChooserOptions` (options not applicable to the kind keep their defaults; mistyped options are
ignored and logged):

| field | type | kinds |
|-------|------|-------|
| `handle_token` | `Option<String>` | all |
| `accept_label` | `Option<String>` (may contain `_` mnemonic) | all |
| `modal` | `bool`, default `true` | all |
| `multiple` | `bool` | Open |
| `directory` | `bool` | Open |
| `filters` | `Vec<FileFilter>` | Open, Save |
| `current_filter` | `Option<FileFilter>` | Open, Save |
| `choices` | `Vec<Choice>` | all |
| `current_name` | `Option<String>` | Save |
| `current_folder` | `Option<PathBuf>` (absolute, NUL stripped, bytes preserved) | all |
| `current_file` | `Option<PathBuf>` | Save |
| `files` | `Vec<OsString>` | SaveFiles |

- `FileFilter { name, patterns: Vec<FilterPattern> }`, `FilterPattern::{Glob(String), MimeType(String)}`.
  `FileFilter::matches(file_name, mime_types)` applies GTK semantics: case-insensitive globs,
  exact or `type/*` MIME types; pass the file's MIME type followed by its parent types.
- `Choice { id, label, options: Vec<(id, label)>, initial }`; `is_checkbox()` when `options` is
  empty; `initial_value()`; `accepts(value)`.
- `ChooserOptions::save_files_uris(folder)` builds the SaveFiles result for a chosen folder and
  rejects file names that are not a single path component.

### Reply and what the backend enforces

`Picked { uris, choices, current_filter }` with constructors `Picked::uris(..)`,
`Picked::paths(..)` and builders `with_choice`, `with_current_filter`. Before answering the
application the backend:

- accepts only local `file://` URIs with absolute paths and no `..` components, and re-encodes
  them canonically (`file:///…`, percent-encoded bytes);
- requires at least one URI for Open (only one unless `multiple`), exactly one for Save, one per
  requested file, all in one folder, for SaveFiles; anything else becomes response 2;
- reports every requested choice: the UI's value if valid, otherwise the initial value; unknown
  ids are dropped;
- returns `current_filter` only if it was one of the offered filters (never for SaveFiles).

Responses: `RESPONSE_SUCCESS` (0), `RESPONSE_CANCELLED` (1, also when the application calls
`Request.Close`), `RESPONSE_OTHER` (2: failure, invalid answer, dropped reply, or the caller left
the bus). Only the caller that opened a request may close it. With
`require_frontend_caller` (default) only the owner of `org.freedesktop.portal.Desktop` may call
the backend at all, so `app_id` cannot be spoofed by other session processes.

### Parent windows

`ParentWindow::parse` handles `wayland:<xdg-foreign handle>` and `x11:<hex xid>`. On Wayland the UI
imports the handle with `zxdg_importer_v2.import_toplevel` and calls `set_parent_of` on its
toplevel (falling back to an ordinary window if the compositor lacks xdg-foreign or the import is
destroyed); on X11 it sets `WM_TRANSIENT_FOR` to `x11_window()`. Use `modal` to decide whether to
mark the panel modal.

## FileManager1

```rust
impl portal::FileManagerHandler for App {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) { /* open windows */ }
    fn show_items(&self, uris: Vec<String>, startup_id: String) { /* reveal + select */ }
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) { /* Get Info */ }
}
let fm = portal::run_file_manager_service(app, claim, portal::Bus::Session)?;
```

`FileManagerClaim::OptedIn` (user made Finder the default file manager): replace an owner that
allows it, otherwise queue and take over when it exits. `FileManagerClaim::IfUnowned`: claim only
if free (`DO_NOT_QUEUE`) and let a real file manager replace us. `fm.status()` is `Owner`, `Queued`
or `OwnedElsewhere` (then nothing is served). `startup_id` is the activation token / startup id
to activate the window with.

## Single instance

```rust
use portal::{Instance, LaunchRequest, PlatformData, SingleInstance, args_to_uris};

let uris = args_to_uris(&args, &std::env::current_dir()?);
let request = if uris.is_empty() { LaunchRequest::Activate } else { LaunchRequest::Open(uris) };
match SingleInstance::new().acquire(handler, request, PlatformData::from_env()) {
    Instance::Primary(handle) => { /* keep `handle`; run the app and handle the arguments itself */ }
    Instance::Forwarded => std::process::exit(0),
    Instance::Standalone(err) => { /* no session bus or the running instance is stuck: just run */ }
}
```

The primary serves `org.freedesktop.Application` (`Activate`, `Open`, `ActivateAction`) at
`/dev/macsuite/Finder`; forwarded launches reach `ApplicationHandler::launch(LaunchRequest,
PlatformData)`. `PlatformData` carries `activation_token` (Wayland xdg-activation) and
`desktop_startup_id` (X11); `token()` picks one. `args_to_uris` makes relative paths absolute
against the *launching* process's directory, which the primary does not share. Forwarding times
out after 10 seconds, after which the second process runs standalone.

## Utilities

`path_to_file_uri`, `file_uri_to_path`, `normalize_absolute`, `decode_byte_path` /
`encode_byte_path` (portal `ay` paths), `encode_file_names` (SaveFiles `files` option) and
`glob_match_ci`.

## Packaging files (`dist/`)

Templates only; nothing is installed by the build. `@BINDIR@` is the directory of
`macsuite-finder`.

- `macsuite.portal` — portal description (`Interfaces=org.freedesktop.impl.portal.FileChooser`).
- `org.freedesktop.impl.portal.desktop.macsuite.service` — D-Bus activation of
  `macsuite-finder --portal-backend` (via `SystemdService=macsuite-portal.service`).
- `macsuite-portal.service` — systemd user unit (`Type=dbus`).
- `dev.macsuite.Finder.service` — D-Bus activation of `macsuite-finder --dbus-activated`.
- `portals.conf.example` — how to select the backend.
- `macsuite-portal-integration` + `portal-setup.md` — opt-in helper (`enable` / `disable` /
  `status`) that edits only `~/.config/xdg-desktop-portal/portals.conf`, with backup and restore.

The application binary must implement `--portal-backend` (call `run_portal_backend` and keep
running) and `--dbus-activated` (start without opening a window; `SingleInstance` then receives
`Activate`/`Open` from D-Bus).

## Tests

`cargo test -p portal` runs unit tests and integration tests on a private `dbus-daemon` (with a
minimal configuration without service directories, so nothing can be auto-started and the user's
session bus is never touched). The D-Bus tests are skipped when `dbus-daemon` is not installed.
Real-application checks are described in `MANUAL-TESTING.md`.
