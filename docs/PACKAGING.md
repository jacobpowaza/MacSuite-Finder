# Packaging Finder

Guide for distribution packagers. The Arch recipe in `dist/arch/PKGBUILD` is the reference.
Installing must not change user settings: the app becomes the default file manager only through
its in-app confirmation, and the file chooser portal only through `macsuite-portal-integration enable`.

## Build

```
cargo build --release --locked -p finder -p elevate
```

This produces `macsuite-finder` (the app) and `macsuite-finder-helper` (the experimental polkit helper). Official packages omit the helper.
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
Before a distribution opts into packaging the policy and helper in a local experimental build (which enables Authenticate), review it as described in `crates/elevate/README.md`: the helper must never be
installed setuid or setgid (it refuses to run if it is), and the policy must stay
`auth_admin` for all sessions. A package that omits
the helper and policy gets a fully working app without Authenticate.

## Licence

The project is MIT licensed; the PKGBUILD declares `MIT` and installs `LICENSE` under `/usr/share/licenses/$pkgname/`.

## Release artifacts (GitHub Releases)

Pushing a tag `vX.Y.Z` runs `.github/workflows/release.yml` on Ubuntu 22.04 (glibc 2.35) and
tests, packages and publishes a release with these files. The same scripts work locally; none installs anything:

| step | script | output (`packaging/out/`, or `OUT_DIR`) |
|------|--------|-----------------------------------------|
| build | `packaging/build-release.sh` (honours `CARGO_TARGET_DIR`) | binaries |
| stage | `packaging/stage.sh <destdir> <prefix>` | the full file set, same list as the PKGBUILD |
| tarball | `packaging/make-tarball.sh` | `macsuite-finder-<ver>-linux-<arch>.tar.xz` with `install.sh` and `uninstall.sh` |
| deb | `packaging/make-deb.sh` | `macsuite-finder_<ver>-1_<arch>.deb` (dpkg-deb, or tar+xz+ar if absent) |
| rpm | `packaging/make-rpm.sh` (needs rpmbuild; spec in `packaging/rpm/`) | `.rpm` |
| AppImage | `packaging/make-appimage.sh` (needs appimagetool) | `.AppImage` |
| checksums | `packaging/checksums.sh` | `SHA256SUMS` |
| sign | `packaging/sign.sh` | `SHA256SUMS.sig` (requires a prebuilt signing tool and `RELEASE_SIGNING_KEY`) |
| smoke tests | `packaging/test-release.sh` | isolated install, uninstall, package checks |
| validate | `packaging/validate.sh` | desktop-file-validate, appstreamcli validate --no-net, polkit DTD, bash -n, shellcheck (each if installed) |

`install.sh` (in the tarball) installs for the current user into `~/.local` (or `--system`
under `/usr`, run with sudo by you) and records a manifest; `uninstall.sh` removes exactly those
files. Neither sets a default (mimeapps.list, file manager, portal backend, services). The
portal backend files are only installed with `--with-portal`, and still need
`macsuite-portal-integration enable`.

### Polkit helper and relocated installs

The helper path is compiled into the app, and the app uses a helper only at exactly that path
with root-owned parents. `stage.sh` installs the helper and policy only with an explicit `WITH_HELPER=1` and when the
compiled path (`MACSUITE_FINDER_HELPER_PATH`, default `/usr/lib/macsuite-finder/...`) lies inside
the prefix. Official releases omit the helper and policy. A local experimental `/usr` tarball can include them using `WITH_HELPER=1` and `install.sh --system --with-helper`; other packages and portable installs omit the helper. The app hides Authenticate when the helper is unavailable. The AppImage is built with
`MACSUITE_FINDER_HELPER_PATH=/nonexistent/...` so it never runs a helper found on the host.

### Publishing a release

1. Update the workspace version, the Arch `pkgver`, the changelog and `RELEASE_NOTES.md` together. Update the lockfile and run workspace tests.
2. Configure the repository Actions secret `RELEASE_SIGNING_KEY` with the private Ed25519 PKCS#8 PEM corresponding to a public key in `crates/update/src/config.rs`. Keep the private file outside the checkout. Build the signing tool with `cargo build --locked -p update --example release_sign` before providing the secret. It can generate and verify keys and never prints a private key.
3. The workflow pins `appimagetool` and the x86_64 AppImage runtime by SHA-256. If upstream replaces the continuous runtime asset, independently inspect and update its recorded hash before retrying.
4. Create a version tag (`vX.Y.Z`) and push it. The workflow verifies the tag against the workspace version, builds on Ubuntu 22.04, runs tests and installation smoke checks, creates the checksums and verifies the signature against the updater's compiled trusted keys. It uploads all assets to a draft and publishes the release when uploads complete.
5. Download the published assets and `SHA256SUMS` to a clean directory. Run `sha256sum -c SHA256SUMS` and verify the signature with `cargo run --locked -p update --example release_sign -- verify --trusted --in SHA256SUMS --sig SHA256SUMS.sig` (paths relative to the current directory).

### MIME and desktop entry review

`MimeType=inode/directory;` is the only registration: the app opens folders and files given
on the command line (`Exec=macsuite-finder %F`). The app also understands a literal `trash:///`
argument, but it does not parse `file://` URIs when started directly (`%U`), and handling
`x-scheme-handler/trash` would claim a scheme other file managers use, so it is not registered.
The "New Window" action maps to `--new-window`. No default is set by the package.
