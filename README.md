# Finder

A file manager for Linux desktops. It offers icon, list, column and gallery views, tabs, tags,
Quick Look, fast search, an undoable file-operation queue and the Trash. It runs on Wayland and
X11 and needs no particular desktop or window manager.

Binary: `macsuite-finder`. App id: `dev.macsuite.Finder`.

## Screenshots

| Icons | List |
| --- | --- |
| ![Icon view](docs/screenshots/icon-view.png) | ![List view](docs/screenshots/list-view.png) |

| Columns | Gallery |
| --- | --- |
| ![Column view](docs/screenshots/column-view.png) | ![Gallery view](docs/screenshots/gallery-view.png) |

| Dark appearance | Quick Look |
| --- | --- |
| ![Dark icon view](docs/screenshots/dark-icon-view.png) | ![Quick Look](docs/screenshots/quick-look.png) |

| Dark list | Settings |
| --- | --- |
| ![Dark list view](docs/screenshots/dark-list-view.png) | ![Settings](docs/screenshots/settings.png) |

The screenshots show generated demo files, captured from the app's own window on a private
virtual display.

## Features

- Icon, list, column and gallery views, with tabs and a split view.
- Sidebar with Favorites, Locations and colour Tags. Drop a folder between the Favorites rows to
  add it.
- Files follow the pointer while you drag them.
- Quick Look, fast search, an undoable file-operation queue and the Trash.
- Draws its own title bar and window controls, with no system title bar on top.
- Works as the system file manager and, optionally, as the Open/Save dialog for other apps.
- Wayland and X11. Window size, state and (on X11) position are restored on the next launch.

## Build

```sh
cargo build --release -p finder
./target/release/macsuite-finder [FOLDER…]
```

## Install on Arch Linux

```sh
cd dist/arch
makepkg -si
```

The package installs:

- the binary;
- the desktop entry (`dist/linux/dev.macsuite.Finder.desktop`);
- the AppStream metadata;
- the application icon (scalable plus 16–512 px PNGs in hicolor);
- the D-Bus activation file;
- the opt-in file chooser portal backend.

For another distribution, copy the same files to the paths listed in `dist/arch/PKGBUILD`.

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

## Custom context-menu actions

Add your own actions in **Settings ▸ Actions**, such as Open in VS Code, Open in Terminal or any
shell command. Each action has:

- an icon: a symbol, an installed app's icon, or an image file;
- the items it shows for;
- whether it runs in a terminal window.

Commands run with `sh -c`. They can use these placeholders:

| Placeholder | Expands to |
|---|---|
| `%F` | all selected paths |
| `%f` | the first selected path |
| `%d` | the current folder |
| `%n` | the first name |
| `%%` | a literal `%` |

## Fonts and symbols

The app does not ship any Apple assets. It uses SF Pro if you have installed it, and otherwise
falls back to Inter or your system sans-serif font. You can override the original symbol glyphs
by placing SVGs in `~/.local/share/macsuite-finder/symbols/`.

## Using macOS icons from your own Mac

The app ships its own original icons. If you own a Mac, you can make it use the real Finder
icons instead: copy Apple's `.icns` files from your Mac into
`~/.local/share/macsuite-finder/icons/` (`$XDG_DATA_HOME/macsuite-finder/icons/`). No renaming is
needed. Any icon without a file there keeps its original artwork.

**These files are Apple's copyrighted artwork. They are for your own use on your own machine:
don't redistribute them, and never commit them to this repository or add them to a package.**

1. On the Mac, in Terminal, collect the files. Names that your macOS version doesn't have are
   reported and skipped:

   ```sh
   mkdir -p ~/finder-icons
   CT=/System/Library/CoreServices/CoreTypes.bundle/Contents/Resources
   for f in \
     $CT/{GenericFolderIcon,DesktopFolderIcon,DocumentsFolderIcon,DownloadsFolder}.icns \
     $CT/{ApplicationsFolderIcon,HomeFolderIcon,MusicFolderIcon,PicturesFolderIcon}.icns \
     $CT/{MovieFolderIcon,PublicFolderIcon,GenericDocumentIcon,GenericApplicationIcon}.icns \
     $CT/{TrashIcon,FullTrashIcon,AlertCautionIcon,GenericNetworkIcon}.icns \
     $CT/{GenericFileServerIcon,ExecutableBinaryIcon,FinderIcon,CDAudioVolumeIcon}.icns \
     $CT/{public.generic-pc,AirDrop,iCloud,iCloudDrive,GenericFontIcon}.icns \
     /System/Library/CoreServices/Finder.app/Contents/Resources/Finder.icns \
     /System/Library/Extensions/IOStorageFamily.kext/Contents/Resources/{Internal,External,Removable}.icns \
     /System/Library/Extensions/IOCDStorageFamily.kext/Contents/Resources/CD.icns \
     /System/Library/CoreServices/DiskImageMounter.app/Contents/Resources/diskcopy-doc.icns \
     "/System/Library/CoreServices/Applications/Archive Utility.app/Contents/Resources/bah-zip.icns" \
     /System/Applications/TextEdit.app/Contents/Resources/txt.icns \
     /System/Applications/Preview.app/Contents/Resources/PDF.icns
   do
     if [ -f "$f" ]; then cp "$f" ~/finder-icons/; else echo "not on this Mac: $f"; fi
   done
   ```

2. Copy the folder to the Linux machine, for example with `scp -r ~/finder-icons you@linux-pc:`
   or on a USB stick.

3. On Linux, put the files in place and restart the app:

   ```sh
   mkdir -p ~/.local/share/macsuite-finder/icons
   cp ~/finder-icons/* ~/.local/share/macsuite-finder/icons/
   ```

To undo it, delete the files. The file names the app recognises, which of them are certain, and
how to add icons that have no `.icns` file (for example on macOS 26, where some icons only exist
inside `Assets.car`) are listed in
[crates/finder/assets/icons/README.md](crates/finder/assets/icons/README.md).

## License

MIT. See [LICENSE](LICENSE).
