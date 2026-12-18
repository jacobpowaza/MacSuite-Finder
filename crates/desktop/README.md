# desktop — desktop integration for MacSuite Finder

Applications and default handlers, the icon theme, thumbnails, recently used files and
volumes, implemented against the freedesktop.org specifications so that it works the same on
GNOME, KDE Plasma, Hyprland, sway, Xfce and plain X11 sessions. Nothing here edits desktop
configuration except where the user explicitly asks (changing a default application writes
`$XDG_CONFIG_HOME/mimeapps.list`; recents are written to the shared `recently-used.xbel`).

## Threading and I/O

The UI thread must never block. Each API below is marked:

* **no I/O**: in-memory, safe on the UI thread.
* **blocking**: does filesystem, process or D-Bus I/O; call it from a worker thread, or use the
  `*_async` variant / the service type that runs it on its own threads.

D-Bus calls use the workspace `zbus` (6, async) through `zbus::block_on` on worker threads. Do
not call blocking functions from inside a zbus task.

Errors are [`desktop::Error`](src/error.rs) values: `kind` (an `ErrorKind`), `message` (a
complete Finder-style sentence that can be shown as is), `detail` (technical cause) and
`busy_processes` (for "disk in use" errors). `Error` converts into `fsx::FsError`.

## Modules

### `xdg`, `uri`, `keyfile`, `process`

| item | notes |
|------|-------|
| `XdgDirs::from_env()`, `XdgDirs::rooted_at(dir)` | base directories plus `$XDG_CURRENT_DESKTOP`; Flatpak/Snap export dirs in `extra_data_dirs`. Every lookup takes an `XdgDirs`, so tests point it at a temp dir. |
| `xdg::atomic_write(path, data, mode)` | blocking; temp sibling + fsync + rename, keeps existing permissions |
| `xdg::find_executable`, `home_dir`, `user_name`, `absolute_normalized` | |
| `uri::path_to_uri` / `uri_to_path` / `scheme` | GLib-compatible `file://` escaping (thumbnail hashes match GNOME's) |
| `keyfile::{KeyFile, Group, Locale}` | desktop-entry key file parser: localized keys (`Name[de_DE@euro]` lookup order), escapes, lists |
| `process::run(cmd, timeout, cancel, stdin)`, `process::capture` | blocking; helpers run in their own process group, killed on timeout/cancel |

### `apps` — applications and default handlers

`AppDatabase` (cheap to clone; shared data):

| method | I/O |
|--------|-----|
| `AppDatabase::load(&xdg, &locale)`, `load_default()`, `load_async(xdg, locale, done)`, `reload()` | blocking (scans `applications/` dirs incl. Flatpak exports; `mimeapps.list` files) |
| `all_apps()`, `app(id)`, `applications_folder()` (the "Applications" virtual folder: visible apps with name, icon, categories, desktop-file path) | no I/O |
| `default_app(mime)`, `apps_for_mime(mime)` (Open With, default first), `other_apps(mime)` | no I/O |
| `set_default_app(mime, app_id)`, `add_association`, `remove_association` | blocking (atomic, line-preserving edit of `$XDG_CONFIG_HOME/mimeapps.list`; a desktop-specific override for that type is updated too) |
| `plan_open(paths) -> Vec<OpenPlan>` | blocking (stat + MIME sniffing) |
| `open_with_default(paths, &opts)`, `open_with_default_async` | blocking; returns the plans that need the UI: `ConfirmExecutable`, `ConfirmDesktopEntry`, `NoApplication`, `Failed` |
| `launch(&app, paths, &opts)`, `launch_uris`, `launch_async`, `open_uri(uri)` | blocking |
| `run_executable(path, in_terminal, &opts)`, `launch_desktop_file(path, &opts)` | blocking; only after the user confirmed |

Behaviour:

* Desktop entries: `Type`, localized `Name`/`GenericName`/`Comment`/`Keywords`, `Icon`,
  `Exec`, `TryExec`, `Path`, `Terminal`, `DBusActivatable`, `NoDisplay`, `Hidden` (masks
  lower-priority entries with the same ID), `OnlyShowIn`/`NotShowIn`, `MimeType`, `Categories`,
  `Actions`, `StartupWMClass`, `URL`, `X-Flatpak`. Entries whose `TryExec`/`Exec` program is
  missing are ignored, as GLib does. (`AppInfo`, `AppAction`, `EntryType`.)
* `mimeapps.list` in specification order (`mimeapps::mimeapps_locations`): config home,
  config dirs, data home and data dirs `applications/`, each with `$desktop-mimeapps.list`
  first; legacy `defaults.list` last. Default / Added / Removed associations with correct
  precedence; then the `MimeType` keys of desktop files; then parent types via
  `fsx::mime` (subclass-of, `text/plain` for text).
* Launching (`apps::launch`): `Exec` quoting rules, field codes `%f %F %u %U %i %c %k %%`
  (deprecated codes dropped); several files and no `%F`/`%U` start one process per file;
  `Terminal=true` uses `detect_terminal()` (`xdg-terminal-exec`, `$TERMINAL`, the desktop's
  terminal, then common terminals); `DBusActivatable` apps get
  `org.freedesktop.Application.Open/Activate/ActivateAction` (falls back to `Exec`);
  processes are double-forked into their own session (no zombies, no waiting thread) and
  `exec` failures are reported as `ErrorKind::Launch`. `LaunchOptions` carries an
  XDG activation token, working directory, extra environment and an action ID.
* Executables and `.desktop` files are never run implicitly.

### `icons` — icon theme lookup

| item | I/O |
|------|-----|
| `IconTheme::from_env()` | blocking (theme from kdeglobals / gsettings / GTK `settings.ini` / xfconf, by desktop; falls back to Adwaita, then hicolor) |
| `IconTheme::new(&xdg, name)` | no I/O |
| `lookup(name, size, scale)`, `lookup_first`, `lookup_with_fallbacks`, `lookup_mime`, `lookup_app` | blocking on first use per directory, then cached |
| `IconTheme::mime_icon_names(mime)`, `detect_theme_name(&xdg)` | no I/O / blocking |

Implements the Icon Theme Specification lookup (`DirectoryMatchesSize`, closest-size
fallback, `Inherits` chain, `hicolor`, then `pixmaps`), with `Scale` support. Returns PNG or SVG
paths.

### `thumbs` — thumbnails

| item | I/O |
|------|-----|
| `ThumbnailConfig::new(&xdg)` (cache dir, size limit, workers, timeout, sandbox, ...) | no I/O |
| `Thumbnailer::generate(path, ThumbSize, cancel)` | blocking pipeline |
| `Thumbnailer::cached(path, size)`, `can_thumbnail(mime)` | blocking (small) |
| `ThumbnailService::new(Arc<Thumbnailer>, on_result)` | starts workers |
| `request(path, size, priority) -> RequestId`, `set_priority`, `cancel`, `cancel_all`, `pending` | no I/O |
| `cache::{thumbnail_path, fail_path, uri_hash, is_valid, read_meta, write_thumbnail, remove_thumbnails, ...}` | blocking |

* Cache: `$XDG_CACHE_HOME/thumbnails/{normal,large,x-large,xx-large}/<md5(uri)>.png`,
  validated by `Thumb::URI`, `Thumb::MTime` (and `Thumb::Size`); failures recorded under
  `fail/macsuite-finder-<version>/`. Writes are atomic 0600 PNGs in 0700 directories with
  `Thumb::URI`, `Thumb::MTime`, `Thumb::Size`, `Thumb::Mimetype` and `Software` text chunks.
* Built-in: raster images through `image` (EXIF orientation applied, decode limits) and SVG
  through `resvg` (external file references are not loaded).
* External: `thumbnailers/*.thumbnailer` from every data dir (`%i %u %o %s`), run with a
  timeout in a private temp dir; inside `bwrap` (no network, read-only system, only the input
  and output visible) when bubblewrap works.
* Files inside the thumbnail cache and files above `max_file_size` are skipped.
* Results (`ThumbResult`) carry straight RGBA8 buffers (`Arc<Vec<u8>>`); cancelled requests
  produce no callback; running external thumbnailers are killed on cancel.

### `recents` — recently used files

| item | I/O |
|------|-----|
| `RecentFiles::new(&xdg)` / `RecentFiles::at(path)` | no I/O |
| `recent_files(limit)` (existing local files, newest first, no private entries), `load()` | blocking |
| `add_file(path, mime, &RecentApp)`, `add_uri`, `remove(uri)`, `clear()`, `prune(days, max)` | blocking; re-reads before writing and writes atomically, keeping other programs' entries and foreign metadata |
| `parse_xbel`, `write_xbel`, `parse_timestamp`, `format_timestamp` | no I/O |

### `volumes` — disks and network volumes

`VolumeMonitor::start(MonitorConfig, on_change)` returns at once. Worker threads talk to
UDisks2 on the system bus (`InterfacesAdded/Removed`, `PropertiesChanged`, service restarts),
watch `/proc/self/mountinfo` (`poll` on `POLLPRI`), coalesce bursts and call `on_change(&[Volume])`
on a worker thread with the full, sorted list. Without UDisks2 the mount table alone is used
(`MonitorBackend::MountInfo`).

| method | I/O |
|--------|-----|
| `volumes()`, `volume(id)`, `volume_for_path(path)`, `backend()` | no I/O |
| `refresh()` | no I/O (schedules a rebuild, e.g. for free space) |
| `mount(id, done)`, `unmount`, `eject`, `rename(id, label, done)`, `unlock(id, passphrase, done)`, `lock`, `connect_to_server(uri, creds, done)` | run on their own thread, `done` gets the `Result` |
| `mount_volume(&bus, &v)`, `unmount_volume`, `eject_volume`, `rename_volume`, `unlock_volume`, `lock_volume` | blocking equivalents |
| `model::volumes_from_objects(&ObjectMap, &ctx)`, `mountinfo::parse_mountinfo`, `mountinfo::volumes_from_mounts`, `busy::scan_proc` | pure / testable |
| `gio::mount_location(uri, &Credentials, timeout)`, `gio::unmount_location`, `gio::local_path` | blocking |

`Volume` has `id`, `name` (label, else partition name, else "Untitled" for removable media,
else "<size> Volume"; "<size> Encrypted" for locked LUKS; "Audio CD"), `kind`
(`Internal`/`External`/`Removable`/`Optical`/`DiskImage`/`Network`), freedesktop `icon`,
`device`, `mount_points`, `fs_type`, `label`, `uuid`, `size`, `free` (statvfs, with a timeout
for network mounts), `read_only`, `removable`, `ejectable`, `can_mount`, `can_unmount`,
`can_power_off`, `encrypted`, `locked`, `connection_bus`, `drive_model`, UDisks2 object paths,
and `uri` for GVfs mounts.

* Hidden like GNOME Files: `HintIgnore`, swap/RAID/LVM members, EFI/BIOS-boot/recovery/
  reserved partition types, extended partitions, filesystems mounted only at system places
  (`/`, `/boot`, `/home`, ...), snap and other users' loop devices.
* Eject = unmount every filesystem of the drive, lock its LUKS containers, then
  `Loop.Delete`, `Drive.Eject` (removable media) or `Drive.PowerOff` (USB disks and sticks).
  Polkit authentication is allowed (`auth.no_user_interaction = false`) and handled by the
  session's agent.
* Busy devices give "The disk “X” wasn’t ejected because one or more programs may be using
  it." with `busy_processes` from `/proc/*/{cwd,root,exe,fd,maps}`.
* Network volumes: cifs/smb3/nfs/sshfs/rclone/davfs mounts and each GVfs mount under
  `$XDG_RUNTIME_DIR/gvfs` (`smb-share:server=…,share=…` → "share", with its URI). Mount-table
  volumes unmount with `umount` / `fusermount3 -u`, GVfs ones with `gio mount -u`.
* "Connect to Server": `gio mount` for `smb://`, `sftp://`, `ftp://`, `dav(s)://`, `afp://`,
  ...; credentials go to gio's stdin; `ErrorKind::AuthRequired` asks the UI for a password.
* Phones and cameras (`VolumeKind::Phone` / `VolumeKind::Camera`, icons `phone` /
  `camera-photo` …) appear as soon as GVfs sees them, before mounting: a `gvfs-monitor` thread
  talks to GVfs's remote volume monitors (`org.gtk.Private.RemoteVolumeMonitor` of
  `org.gtk.vfs.{MTP,GPhoto2,AFC}VolumeMonitor` on the session bus, found through
  `$XDG_DATA_DIRS/gvfs/remote-volume-monitors/*.monitor`), calls `List` and re-lists on any of
  their signals or a restart. Unmounted devices have ids `gvfs-volume:<monitor>:<gvfs id>`,
  `can_mount = true` and the activation URI in `uri`; `mount` uses the monitor's `VolumeMount`
  (falling back to `gio mount <activation URI>` if the monitor lacks it) and returns the FUSE
  path. Once mounted, the GVfs FUSE volume takes the device's name, kind and icon (one entry,
  ejectable). Locked or busy phones fail with "Unlock “Pixel 8” and allow access to its files."
  (`PermissionDenied` / `Busy`). Without GVfs nothing changes (`MonitorConfig::gvfs_monitors =
  None` disables it).
* `gio::connect(uri, creds, remember, keychain, timeout)` / `VolumeMonitor::connect_server(uri,
  creds, remember, done)`: with `creds = None`, the keychain's password for the address (or
  server) is tried silently, then a password-less attempt; when the server wants credentials
  the result is `ConnectOutcome::NeedsCredentials(AuthPrompt)` with the sheet's message, the
  name/domain to prefill, `asks_domain` (SMB or asked), `guest_allowed` (SMB/FTP),
  `can_remember` (Secret Service present) and `rejected` (the last password was wrong). Call
  again with the answers; with `remember` the password is saved after a successful mount
  (never for guests; a failed save is reported in `Connected::keychain_error`).

### `servers` — favorite and recent servers

| item | I/O |
|------|-----|
| `servers::servers_path(&xdg)` → `$XDG_CONFIG_HOME/macsuite-finder/servers.toml` | no I/O |
| `ServerList::load(&xdg)`, `load_from`, `save`, `save_to`, `ServerList::update(&xdg, f)` | blocking (atomic writes, mode 0600; `update` re-reads first and keeps a malformed file as `servers.toml.broken`) |
| `add_favorite(uri, name)`, `remove_favorite`, `move_favorite(from, to)`, `is_favorite`, `add_recent` (front, deduplicated, at most `MAX_RECENTS` = 10), `remove_recent`, `clear_recents` | no I/O |
| `servers::sanitize_uri(uri)` | no I/O |

Passwords in addresses (`smb://bob:secret@nas/`) are stripped before storing, also from
hand-edited files; addresses compare case-insensitively on scheme and host, ignoring a trailing
`/`.

### `secrets` — passwords in the keychain

`SecretStore::session()` (or `SecretStore::on(bus)`) talks to the freedesktop Secret Service
(`org.freedesktop.secrets`: GNOME Keyring, KWallet, KeePassXC). All calls are blocking and may
show the keychain's unlock prompt.

| method | notes |
|--------|-------|
| `available()` | the service runs or is D-Bus activatable |
| `store(uri, user, domain, password)` | creates or replaces the item in the default collection |
| `lookup(uri, user) -> Option<SavedCredentials { user, domain, password }>` | exact address first, then any address on the same server and protocol |
| `delete(uri, user) -> usize` | |

Sessions use `dh-ietf1024-sha256-aes128-cbc-pkcs7` (RFC 2409 1024-bit MODP group, HKDF-SHA256
over the shared secret padded to 128 bytes, AES-128-CBC/PKCS#7, as libsecret); `plain` only if
the service rejects DH with `NotSupported`. Items: schema `dev.macsuite.Finder.Server`,
attributes `uri` (no user/password, lower-case scheme and host), `protocol`, `server`, `user`,
`domain`. `Password` wipes its memory on drop and never prints. Without a service, calls fail
with `ErrorKind::Unsupported` ("Passwords can’t be saved because no keychain service is
available."). The `oo7` crate was not used: it depends on zbus 5 (a second copy next to the
workspace's zbus 6) and its own crypto stack; this module needs only `aes`, `sha2` and
`num-bigint` (HMAC/HKDF and CBC are implemented here, checked against RFC 5869 and NIST
SP 800-38A vectors).

## Tests

`cargo test -p desktop` uses only temporary directories, fake `/proc` and mount tables,
hand-written UDisks2 property maps, a mock UDisks2 service, a mock GVfs MTP volume monitor and
a mock Secret Service on a private `dbus-daemon`, and a stand-in `gio` script for the connect
flow
(skipped if `dbus-daemon` is missing). Tests never mount, unmount or eject anything real and
never touch user configuration. `cargo test -p desktop -- --ignored live_udisks` prints the
classification of the running system's UDisks2 objects (read-only).
