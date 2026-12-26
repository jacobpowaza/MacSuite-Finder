# MacSuite File Manager 0.1.2

## Fixed
- Dragging files onto a folder on the same drive now moves them instead of leaving a duplicate behind. Some compositors (seen on Hyprland) answered "copy" to Finder's own drags. Hold Alt (⌥) or Ctrl to copy.

## Install
- AppImage: `chmod +x` and run.
- `.deb` / `.rpm`: install with your package manager.
- Portable user install: extract the tarball and run `./install.sh` (user install, no root).
- Verify with `sha256sum -c SHA256SUMS --ignore-missing`.

Installing changes no settings; default-file-manager and portal integration are opt-in.

## Software Update

Finder checks GitHub Releases for newer versions and presents release notes in its own Software Update window. Writable AppImage and user installations support signed downloads, progress, retry, recovery and rollback; system and package-managed installations use their installation tools. Preferences and configuration survive updates.

## Known limitations
- X11 and headless Weston Wayland smoke tests passed; broader compositor testing remains open.
- The experimental Authenticate helper is omitted from official packages pending further security review.
- Left/Right in Quick Look do not move to the neighbouring file, and `.ts` files can be labelled "Message catalog" (a shared-mime-info ambiguity).
- x86_64 binaries only, with glibc 2.35 or later.
- This is an initial 0.x release; expect rough edges.
