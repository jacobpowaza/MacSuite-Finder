# Desktop integration

## Make it the default file manager

Installing changes no settings. The first time the app runs after it is installed, it asks once
whether to become the default file manager. You can choose **Make Default** or **Not Now**, and tick
"Don't ask again" to stop the question. You can make the same choice any time in
**Settings ▸ General ▸ Default file manager**.

When you confirm, it writes only per-user files:

- `~/.config/mimeapps.list`: sets `inode/directory=dev.macsuite.Finder.desktop`. A
  `<desktop>-mimeapps.list` that overrides it is updated too. Folders then open here from
  `xdg-open`, desktop launchers and the portal.
- `~/.local/share/dbus-1/services/org.freedesktop.FileManager1.service`: "Show in Folder" in
  browsers and other apps starts this app. It is written only if you don't already have one.
- `~/.local/state/macsuite-finder/default-file-manager.toml`: the previous default, so it can be
  restored.

While it is the default, the running app also serves `org.freedesktop.FileManager1`. It takes the
name over from another file manager that allows it, or else waits in line for it.

**Restore** in the same place switches back to the previous file manager, or to the system's choice
if there was none. It also removes the service file it wrote.

## Use it for Open/Save dialogs (optional)

See [crates/portal/dist/portal-setup.md](crates/portal/dist/portal-setup.md), or run
`macsuite-portal-integration enable` (or `disable`).
