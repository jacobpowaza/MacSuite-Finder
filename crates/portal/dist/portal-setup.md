# Using MacSuite Finder as the system file chooser

MacSuite Finder ships an [XDG Desktop Portal](https://flatpak.github.io/xdg-desktop-portal/)
backend for the `FileChooser` portal. Applications that open file dialogs through the portal
(every Flatpak, Firefox and Chromium-based browsers when configured to, GTK and Qt applications
with portal support enabled) then show Finder's Open/Save panel.

Nothing changes until you opt in. Installing the package only puts the backend's files in place;
selecting it is a per-user choice you can undo at any time.

## What gets installed (by the package, not by you)

| file | installed to | purpose |
|------|--------------|---------|
| `macsuite.portal` | `$datadir/xdg-desktop-portal/portals/` | tells xdg-desktop-portal the backend exists and which interface it implements |
| `org.freedesktop.impl.portal.desktop.macsuite.service` | `$datadir/dbus-1/services/` | lets D-Bus start the backend on demand |
| `macsuite-portal.service` | `$prefix/lib/systemd/user/` | systemd user unit the D-Bus service file delegates to |
| `dev.macsuite.Finder.service` | `$datadir/dbus-1/services/` | D-Bus activation and single-instance forwarding for the app |
| `macsuite-portal-integration` | `$bindir/` | this opt-in helper |

Packagers replace `@BINDIR@` in the service files with the directory holding `macsuite-finder`.
The backend runs as `macsuite-finder --portal-backend`; D-Bus activation of the application runs
`macsuite-finder --dbus-activated`.

`macsuite.portal` lists common desktops in `UseIn`. xdg-desktop-portal 1.18 and later ignore
`UseIn` when a `portals.conf` applies (all major desktops ship one), so the backend is used only
when selected as below. Older xdg-desktop-portal releases choose backends by `UseIn` alone; there,
on a desktop whose own backend lacks a file chooser, Finder may become the file chooser without
further configuration.

## Opting in with the helper

```sh
macsuite-portal-integration status    # see what is configured now; changes nothing
macsuite-portal-integration enable
macsuite-portal-integration disable   # undo
```

`enable`:

1. refuses to do anything if `~/.config/xdg-desktop-portal/<desktop>-portals.conf` exists,
   because that file would override `portals.conf` (add the line below to it yourself instead);
2. backs up an existing `~/.config/xdg-desktop-portal/portals.conf` to
   `portals.conf.macsuite-backup` (it refuses to run if such a backup already exists);
3. writes `portals.conf` with your previous settings — or, if you had none, the system
   configuration your desktop currently uses — plus
   `org.freedesktop.impl.portal.FileChooser=macsuite` in the `[preferred]` section, so every other
   portal (screenshots, screen sharing, appearance settings) keeps its current backend;
4. restarts xdg-desktop-portal with `systemctl --user restart xdg-desktop-portal.service`.

`disable` restores the backup (or removes the file if there was none before, keeping a copy as
`portals.conf.macsuite-removed`) and restarts xdg-desktop-portal again. It only undoes what
`enable` recorded in `~/.config/xdg-desktop-portal/.macsuite-portal-state`.

`$XDG_CONFIG_HOME` is honoured in place of `~/.config`.

## Opting in by hand

Find the configuration your desktop uses: xdg-desktop-portal reads the first of
`<desktop>-portals.conf` (each name in `$XDG_CURRENT_DESKTOP`, lower-cased) and `portals.conf` that
exists in `~/.config/xdg-desktop-portal`, then `$XDG_CONFIG_DIRS/xdg-desktop-portal`,
`/etc/xdg-desktop-portal`, then the data directories (`/usr/share/xdg-desktop-portal`). Copy that
file to `~/.config/xdg-desktop-portal/portals.conf` (or edit your existing one) and add to its
`[preferred]` section:

```ini
org.freedesktop.impl.portal.FileChooser=macsuite
```

See `portals.conf.example`. Then restart the portal:

```sh
systemctl --user restart xdg-desktop-portal.service
```

To undo, remove the line (or restore your copy) and restart the portal again.

## Checking that it works

```sh
gdbus call --session --dest org.freedesktop.portal.Desktop \
  --object-path /org/freedesktop/portal/desktop \
  --method org.freedesktop.portal.FileChooser.OpenFile "" "Portal test" "{}"
```

The Finder panel should appear. The call returns a request handle; the result arrives as a
`Response` signal on it (watch with `gdbus monitor --session --dest org.freedesktop.portal.Desktop`).
See `../MANUAL-TESTING.md` for per-toolkit and per-browser instructions.

## Security notes

- The backend answers only calls from the xdg-desktop-portal frontend (the owner of
  `org.freedesktop.portal.Desktop`), which identifies the calling application and enforces
  sandbox rules. Other processes cannot use it to spoof an application id.
- It returns exactly the local `file://` items the user picked, re-encoded canonically. Results
  with remote URIs, relative paths or `..` components, or with more items than the request
  allows, are rejected. For "save several files" every result lies in the one folder the user
  chose, and file names from the application cannot contain `/`.
- Granting sandboxed applications access to the picked files is done by xdg-desktop-portal
  (through the document portal), not by the backend.
