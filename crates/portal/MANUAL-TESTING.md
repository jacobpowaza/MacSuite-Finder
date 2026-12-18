# Manual testing of the portal integration

The automated tests (`cargo test -p portal`) exercise the D-Bus interfaces on a private bus with a
fake UI. They do not cover real applications. This document lists how to try the backend with
them. **None of these combinations is claimed to be verified**; record results (application,
version, distribution, desktop, xdg-desktop-portal version) when you test them.

## Preparation

1. Build and install (or run from the build tree) `macsuite-finder` with the portal files from
   `dist/` installed as described in `dist/portal-setup.md`, with `@BINDIR@` substituted.
2. Select the backend: `macsuite-portal-integration enable` (or edit `portals.conf` by hand).
3. Confirm with `macsuite-portal-integration status`.

To watch what happens, run the frontend in the foreground with verbose logging (the binary
lives in `/usr/libexec` or `/usr/lib` depending on the distribution):

```sh
systemctl --user stop xdg-desktop-portal.service
/usr/libexec/xdg-desktop-portal --replace --verbose
```

and the backend in another terminal with logging enabled:

```sh
systemctl --user stop macsuite-portal.service
RUST_LOG=portal=debug macsuite-finder --portal-backend
```

`dbus-monitor --session "interface='org.freedesktop.impl.portal.FileChooser'"` shows the calls
the frontend makes to the backend, including all options.

## Things to check for every client

- Open one file; open several (`multiple`); open a folder (`directory`).
- Save with a suggested name (`current_name`) and folder (`current_folder`); "Save As" of an
  existing file (`current_file`), including names with spaces, `#`, `%` and non-UTF-8 bytes.
- Filters: the initial filter (`current_filter`), switching filters, and that the selected filter
  is returned.
- Choices: combo boxes and check boxes appear, start with their initial values, and the chosen
  values reach the application.
- The panel is transient for (stays above, centred on) the application window: `wayland:` handles
  need compositor support for xdg-foreign; `x11:` handles work for X11 choosers.
- Cancelling returns no files; closing the application while the panel is open closes the panel.
- Per-application last folder: open a dialog in two different applications.

## Clients

### Flatpak applications

Sandboxed applications always use the portal; nothing to configure on their side. Good test
clients: *ASHPD Demo* (`com.belmoussaoui.ashpd.demo` on Flathub, exposes every FileChooser option
including filters and choices), a GTK 4 editor such as `org.gnome.TextEditor`, and a Qt
application such as `org.kde.kate`. After a successful pick the application should be able to
read the file through the document portal (`/run/user/$UID/doc/...`).

### Firefox

Set `widget.use-xdg-desktop-portal.file-picker` to `1` in `about:config` (0 = never, 2 = auto),
then use *File → Open File…* and *Save Page As…*. The Flatpak and Snap builds use the portal by
default.

### Chrome / Chromium

Recent Chromium releases use the portal file chooser directly when the portal's FileChooser
version is at least the one given by `--xdg-portal-required-version` (default 3). Try:

```sh
chromium --xdg-portal-required-version=4
google-chrome --xdg-portal-required-version=4
```

Older releases go through GTK 3; start them with `GTK_USE_PORTAL=1`. Test *Open File* (Ctrl+O),
downloads with "Ask where to save", and `<input type="file" multiple>` / `webkitdirectory` on a
test page.

### Electron applications

Electron follows Chromium: `--xdg-portal-required-version=4` on the command line of the
application (e.g. `code --xdg-portal-required-version=4`), or `GTK_USE_PORTAL=1` for releases that
still use the GTK dialog.

### GTK applications

- GTK 3: `GTK_USE_PORTAL=1 gedit` (any GTK 3 application).
- GTK 4: `GDK_DEBUG=portals gnome-text-editor` forces portal use outside Flatpak (newer GTK 4
  releases use the portal by default when one is available).

### Qt applications

`QT_QPA_PLATFORMTHEME=xdgdesktopportal kate` (Qt 5 and 6, needs the xdgdesktopportal platform
theme plugin). KDE Plasma's own platform theme can also be told to use portals with
`PLASMA_INTEGRATION_USE_PORTAL=1`.

### Calling the portal directly

```sh
gdbus call --session --dest org.freedesktop.portal.Desktop \
  --object-path /org/freedesktop/portal/desktop \
  --method org.freedesktop.portal.FileChooser.SaveFile "" "Save Test" \
  "{'current_name': <'Report.txt'>, 'current_folder': <b'/tmp'>,
    'choices': <[('enc', 'Encoding', [('utf8', 'UTF-8'), ('latin1', 'Latin-1')], 'utf8'),
                 ('ro', 'Read only', @a(ss) [], 'false')]>,
    'filters': <[('Text', [(uint32 0, '*.txt'), (uint32 1, 'text/plain')])]>}"
```

The reply is a request handle; watch the `org.freedesktop.portal.Request.Response` signal with
`gdbus monitor --session --dest org.freedesktop.portal.Desktop`.

## FileManager1 and single instance

```sh
# "Show in folder" as browsers and download managers do it:
gdbus call --session --dest org.freedesktop.FileManager1 \
  --object-path /org/freedesktop/FileManager1 \
  --method org.freedesktop.FileManager1.ShowItems "['file:///etc/hostname']" ""

# Second launch forwards to the running instance and exits:
macsuite-finder ~/Downloads
```

`busctl --user status org.freedesktop.FileManager1` shows which process owns the name; Finder
claims it only when the user opted in or when no other file manager owns it.
