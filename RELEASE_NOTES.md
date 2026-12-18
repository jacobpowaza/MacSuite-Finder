# Finder 0.1.0

A file manager for Linux desktops with icon, list, column and gallery views, tabs, tags, Quick Look,
search, an undoable operation queue and the Trash. It runs on Wayland and X11.

## Install (Arch Linux)

```sh
sudo pacman -U macsuite-finder-0.1.0-1-x86_64.pkg.tar.zst
```

Installing changes no settings. See the README for making it the default file manager and for the
Open/Save dialog integration.

## Notes

- Licensed under the MIT licence.
- The automated screenshot runs used X11; Wayland was not covered by them.
- Window position is restored on X11 only, because Wayland compositors place windows themselves.

## Checksums

See `SHA256SUMS`.
