# Packaging Finder

Guide for distribution packagers. The Arch recipe in `dist/arch/PKGBUILD` is the reference.
Installing must not change user settings: the app becomes the default file manager only through
its in-app confirmation, and the file chooser portal only through `macsuite-portal-integration enable`.

## Build

```
cargo build --release --locked -p finder -p elevate
```

This produces `macsuite-finder` (the app) and `macsuite-finder-helper` (the polkit helper).
All crates are pure Rust. The release binary links only libxkbcommon(-x11), libxcb (default `x11`
feature; disable it for a Wayland-only build), liblzma, libgcc and glibc. The helper links only
libgcc and glibc.

## Files

| file | install path | mode |
|------|--------------|------|
| `target/release/macsuite-finder` | `/usr/bin/macsuite-finder` | 0755 |
| `target/release/macsuite-finder-helper` | `/usr/lib/macsuite-finder/macsuite-finder-helper` | root:root 0755, never setuid/setgid |
| `crates/elevate/dist/dev.macsuite.Finder.policy` | `/usr/share/polkit-1/actions/dev.macsuite.Finder.policy` | 0644 |
| `dist/linux/dev.macsuite.Finder.desktop` | `/usr/share/applications/` | 0644 |
| `dist/linux/dev.macsuite.Finder.metainfo.xml` | `/usr/share/metainfo/` | 0644 |
| `crates/finder/assets/icons/app-icon.svg` | `/usr/share/icons/hicolor/scalable/apps/dev.macsuite.Finder.svg`, plus PNGs 16 to 512 px (rsvg-convert) | 0644 |
| `crates/portal/dist/*` | D-Bus services (substitute `@BINDIR@`), systemd user unit, `macsuite.portal`, `macsuite-portal-integration`; see the PKGBUILD | |

### Helper location

Every directory above the helper must be owned by root and not writable by group or others;
the app checks this and hides Authenticate otherwise. The path is compiled in and cannot be
overridden at run time. To use `/usr/libexec`, set it when building the app and helper:

```
MACSUITE_FINDER_HELPER_PATH=/usr/libexec/macsuite-finder/macsuite-finder-helper \
    cargo build --release --locked -p finder -p elevate
```

then change the policy's `org.freedesktop.policykit.exec.path` annotation to the same path.
`pkexec` is only looked up in `/usr/bin`, `/usr/local/bin` and `/bin`. Validate the policy with
`xmllint --noout --dtdvalid /usr/share/polkit-1/policyconfig-1.dtd dev.macsuite.Finder.policy`.

## Optional runtime tools

Each is optional; the feature simply stays hidden or inactive without it.

| package | enables |
|---------|---------|
| git | Git status badges and the branch/changes status-bar segment |
| polkit | Authenticate (pkexec plus the helper above) |
| gvfs, gvfs-smb | Connect to Server, network shares, SMB |
| gvfs-mtp, gvfs-gphoto2 | phones (MTP) and cameras (PTP) in the sidebar |
| gnome-keyring, kwallet or another Secret Service provider | "Remember this password" for servers |
| udisks2 | drives: mount, unmount, eject |
| poppler (`pdftoppm`), ffmpegthumbnailer, bubblewrap | PDF/video previews, sandboxed thumbnailers |
| libpulse, vulkan-icd-loader, libglvnd | sounds, GPU rendering |
| xdg-desktop-portal, xdg-utils | Open/Save panels for other apps, Share by email, xdg-open |

## Security note

The helper runs as root through polkit. Its code has not had an independent security review.
Before a distribution ships the policy and helper in a release build (which enables
Authenticate), review it as described in `crates/elevate/README.md`: the helper must never be
installed setuid or setgid (it refuses to run if it is), and the policy must stay
`auth_admin_keep` for active local sessions and `auth_admin` otherwise. A package that omits
the helper and policy gets a fully working app without Authenticate.

## Licence

The project is MIT licensed; the PKGBUILD declares `MIT` and installs `LICENSE` under `/usr/share/licenses/$pkgname/`.
