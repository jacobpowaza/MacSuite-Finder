<div align="center">

<a href="https://support.apple.com/guide/mac-help/organize-your-files-in-the-finder-mchle9f0a1b2/mac"><img src="https://ipcdn-web.apple.com/assets/v2/web/26b08bf9-9c7d-4015-90a3-0c6a4afc88a8" width="96" height="96" alt="macOS Finder icon"></a>

# MacSuite Finder

<sub>A native file manager for Linux, Wayland and X11.</sub>

[![Release](https://img.shields.io/github/v/release/jacobpowaza/MacSuite-Finder?style=flat-square&label=release)](https://github.com/jacobpowaza/MacSuite-Finder/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue?style=flat-square)](LICENSE)
[![CI](https://img.shields.io/github/actions/workflow/status/jacobpowaza/MacSuite-Finder/ci.yml?style=flat-square&label=build)](https://github.com/jacobpowaza/MacSuite-Finder/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/rust-2024%20edition-orange?style=flat-square&logo=rust)](https://www.rust-lang.org)
[![Platforms](https://img.shields.io/badge/platform-Linux%20%C2%B7%20Wayland%20%C2%B7%20X11-lightgrey?style=flat-square)](#supported-platforms)
[![Downloads](https://img.shields.io/github/downloads/jacobpowaza/MacSuite-Finder/total?style=flat-square)](https://github.com/jacobpowaza/MacSuite-Finder/releases)

**[Download](https://github.com/jacobpowaza/MacSuite-Finder/releases/latest)** ·
**[Install](#download-and-installation)** ·
**[Build from source](#building-from-source)** ·
**[Changelog](CHANGELOG.md)**

<br>

<img src="docs/media/hero.png" width="900" alt="Finder in gallery view with the inspector open">

</div>

## Introduction

Finder is a fast, native file manager for Linux with a calm, Apple-inspired interface. It has
icon, list, column and gallery views, tabs and split view, colour tags, Quick Look, fast search,
an undoable file-operation queue and a real Trash. It draws its own title bar, runs on Wayland
and X11, and needs no particular desktop or window manager. It is written in Rust.

It is designed to be a daily-use file manager first. [MacShell](https://github.com/jacobpowaza/MacShell-LinuxMint-Cinnamon)
gives the most integrated experience, but Finder does not depend on MacShell or Hyprland.

> **Status: 0.1.1, first public release.** See [Known limitations](#known-limitations).

## Download and installation

Prebuilt binaries are attached to every [release](https://github.com/jacobpowaza/MacSuite-Finder/releases/latest).
You do not need Rust. Check downloads against `SHA256SUMS`:

```sh
sha256sum -c SHA256SUMS --ignore-missing
```

| Format | How |
| --- | --- |
| **AppImage** | `chmod +x macsuite-finder-*.AppImage && ./macsuite-finder-*.AppImage` |
| **Debian / Ubuntu** | `sudo apt install ./macsuite-finder_*_amd64.deb` |
| **Fedora** | `sudo dnf install ./macsuite-finder-*.x86_64.rpm` |
| **openSUSE** | `sudo zypper install ./macsuite-finder-*.x86_64.rpm` |
| **Arch Linux (from source)** | `cd dist/arch && makepkg -si` |
| **Portable user install (tarball)** | extract, then `./install.sh` (installs to `~/.local`, no root) |

Uninstall with `./uninstall.sh` (tarball), or your package manager. Installing changes no
settings: Finder becomes your default file manager, or the Open/Save dialog for other apps,
only if you opt in. See [docs/INTEGRATION.md](docs/INTEGRATION.md).

## Features and capabilities

### Four views
Icons, list, columns and gallery, switched from the toolbar or the keyboard.

| Icons | List |
| --- | --- |
| ![Icon view](docs/media/view-icon.png) | ![List view](docs/media/view-list.png) |

| Columns | Gallery |
| --- | --- |
| ![Column view](docs/media/view-column.png) | ![Gallery view](docs/media/view-gallery.png) |

<img src="docs/media/view-switch.gif" width="720" alt="Switching between views">

### Search
Search by name or contents, narrow it with tokens such as `kind:pdf`, scope it to this computer or the current folder, and save a search.

| Name and kind | File contents |
| --- | --- |
| ![Search for kind:pdf](docs/media/search.png) | ![Contents search](docs/media/search-contents.png) |

<img src="docs/media/search-typing.gif" width="720" alt="Results updating while typing a search">

### Quick Look
Preview a file without opening another app.

<img src="docs/media/quicklook.gif" width="640" alt="Opening and closing Quick Look">

### Context menus, drag and drop, and navigation
Right-click for the actions that apply to the selection. Drag files between folders, the sidebar and panes.

| Context menu | Drag and drop |
| --- | --- |
| ![Context menu](docs/media/context-menu.gif) | ![Drag and drop](docs/media/drag-and-drop.gif) |

<img src="docs/media/sidebar-navigation.gif" width="720" alt="Sidebar navigation and animated sidebar sections">

### Split view, terminal drawer, disk usage
| Split view | Disk usage |
| --- | --- |
| ![Split view](docs/media/split-view.png) | ![Disk usage](docs/media/disk-usage.png) |

<img src="docs/media/terminal.gif" width="720" alt="Terminal drawer following the folder">

### Light and dark appearance
Finder follows your theme.

| Light | Dark |
| --- | --- |
| ![Light](docs/media/view-icon.png) | ![Dark](docs/media/view-icon-dark.png) |

### And more
- Batch rename, a command palette and Get Info.
- Tabs, split view, per-folder views, session restore and bookmarks.
- Fast search, colour tags and an undoable file-operation queue with conflict sheets (files are never silently overwritten).
- Trash following the freedesktop specification.
- Optional Git badges, a terminal drawer, a disk-usage view and custom Quick Actions.
- Optional Vim-style keys, and a configurable shortcut map.

Settings are under **Finder ▸ Settings**:

<img src="docs/media/settings.png" width="640" alt="Settings window">

## Software Update

Open **Finder ▸ Settings ▸ General ▸ Software Update** to enable automatic checks, choose whether to include pre-releases or check manually. Finder displays the available version, release notes and download progress, and verifies downloads against the digitally signed release checksums before installing.

<img src="docs/media/software-update.png" width="640" alt="Software Update shown with a simulated release">

<sub>Software Update, shown with a simulated release.</sub>

- **AppImage and user tarball:** updates install within Finder. A transaction keeps the previous release available for rollback and recovers an interrupted installation.
- **Distribution packages and system installs:** Finder checks for releases and provides the appropriate manual installation instructions. Install and revert using your package manager or system installer.
- Your existing preferences, saved searches, bookmarks and configuration remain in their XDG directories when updating.

## Desktop integration

- **Standalone:** works on GNOME, KDE Plasma, Hyprland, other wlroots compositors and X11.
- **MacShell:** when MacShell is running, Finder hides its own menu bar and uses MacShell's.
- **Default file manager:** opt-in from Settings, restorable. Adds `inode/directory` handling and `org.freedesktop.FileManager1`.
- **Open/Save dialogs:** optional XDG portal backend (`macsuite-portal-integration enable`).
- Desktop entry, AppStream metadata, hicolor icons and D-Bus activation are included in distribution packages.

Details: [docs/INTEGRATION.md](docs/INTEGRATION.md) · [Packaging guide](docs/PACKAGING.md)

## Supported platforms

| | Status |
| --- | --- |
| Linux x86_64, X11 | Tested (private Xvfb, software Vulkan) |
| Linux x86_64, Wayland | Tested (private Weston headless smoke test) |
| Linux aarch64 | Source builds only; no prebuilt binaries |

Prebuilt binaries require x86_64 Linux with glibc 2.35 or later, libxkbcommon, libxkbcommon-x11, libxcb, liblzma and system CA certificates; a Vulkan or OpenGL ES driver is recommended. Optional:
git, gvfs, udisks2, poppler, ffmpegthumbnailer, a Secret Service provider
(see [docs/PACKAGING.md](docs/PACKAGING.md)).

## Building from source

```sh
git clone https://github.com/jacobpowaza/MacSuite-Finder.git
cd MacSuite-Finder
cargo build --release --locked -p finder
./target/release/macsuite-finder [FOLDER…]
```

Needs a current stable Rust (edition 2024), libxkbcommon and libxcb development packages, pkg-config and librsvg (`rsvg-convert` for packaging). Run tests in isolation with
`tools/dev/isolated cargo test --workspace --locked`. Package builds: `packaging/` (see [docs/PACKAGING.md](docs/PACKAGING.md)).

## Known limitations

- Native Wayland smoke-tested with Weston. Wider compositor and desktop-environment verification remains open.
- The experimental Authenticate helper is omitted from all official downloads pending further security review.
- Left/Right in Quick Look do not move to the neighbouring file, and `.ts` files can be labelled "Message catalog" (a shared-mime-info ambiguity).
- Window position is restored on X11 only (Wayland compositors place windows).
- Optional icon overrides from a Mac are local-only, see [docs/CUSTOMIZING.md](docs/CUSTOMIZING.md).

## Contributing

Bug reports and pull requests are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and
[SECURITY.md](SECURITY.md). Developer notes: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [AGENTS.md](AGENTS.md).

## License

MIT, see [LICENSE](LICENSE). Dependency licences are checked with `cargo deny` (`deny.toml`).
Finder ships original icons, symbols and sounds. The README header references the macOS Finder icon hosted by Apple. MacSuite Finder is an independent Linux project.
