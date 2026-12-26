# Changelog

## 0.1.2

- Dragging files onto a folder on the same drive now moves them instead of leaving a duplicate behind. Some compositors (seen on Hyprland) answered "copy" to Finder's own drags. Hold Alt (⌥) or Ctrl to copy.

## 0.1.1

First public release.

- Native Software Update window with automatic and manual GitHub Releases checks, release notes, signed downloads and progress, recovery and rollback for writable AppImages and user tarball installations.
- Automated release packaging and publication on version tags, including signed checksums.
- Experimental privileged helper excluded from public downloads.

## 0.1.0

Initial development version.

- Icon, list, column and gallery views; tabs; split view; Quick Look; search; tags; Trash.
- Undoable file-operation queue.
- Session restore: windows, tabs, panes and window size. Window position is restored on X11.
- Folders can be dropped onto the Favorites section of the sidebar.
- Dragged files follow the pointer with a picture of the items.
- Context menus close when you click outside them or focus leaves them.
- `macsuite-finder trash:///` opens the Trash, so launchers can open it in this app.
- Sidebar sections (Favorites, Locations, Tags) collapse and expand with an animation.
- A File / Edit / View / Go / Window / Help bar floats above each window when the desktop has no application menu of its own (Settings is under Finder). Settings ▸ General ▸ Menu bar above windows: Automatic (off when MacShell is running), Always or Never.
- Licensed under the MIT licence.
- `--version` option; a panic inside a file-operation job now ends that job as failed instead of leaving it running.
- Release packaging: tarball with `install.sh`/`uninstall.sh`, .deb, .rpm spec, AppImage, SHA-256 checksums and GitHub Actions workflows.
- Traffic-light glyphs stay on while the pointer is over any of the three buttons, and Minimize works on Hyprland.
- Own title bar; no compositor title bar is needed.
- Optional integrations: default file manager, Open/Save portal, Hyprland window rules.
