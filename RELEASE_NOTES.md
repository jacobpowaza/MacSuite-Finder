# MacSuite File Manager 0.1.1 — first public release

A file manager for Linux with icon, list, column and gallery views, tabs and split view, tags,
Quick Look, search, an undoable operation queue and the Trash. Wayland and X11. Best with
MacShell, fully usable without it.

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
