#!/usr/bin/env bash
# Build macsuite-finder-<version>-<arch>.AppImage.
#
#   packaging/make-appimage.sh
#
# The AppImage never uses the polkit helper. The app has the helper path compiled in and only
# runs a helper that sits at that exact root-owned path. For the AppImage the app is therefore
# built with MACSUITE_FINDER_HELPER_PATH=/nonexistent/...: the path check fails, the app reports
# "Authentication needs polkit and the Finder helper" and hides Authenticate. (With the default
# path an AppImage would pick up a helper from a separately installed distro package; that is a
# trusted root-owned file, but the AppImage should not depend on or exercise it.) No polkit
# policy, D-Bus service files, systemd unit or portal backend are included: they would point
# into a mount that disappears when the AppImage exits. Everything else works the same.
#
# The AppImage does not bundle libraries: the host needs libxkbcommon(-x11) and libxcb, which
# every desktop distribution has. Running it needs FUSE 2 (or use --appimage-extract-and-run).
#
# This compiles a second, separate release build into $CARGO_TARGET_DIR/appimage. To reuse a
# binary you built the same way, pass APPIMAGE_BINARY=/path/to/macsuite-finder.
#
# Tools: appimagetool on PATH or APPIMAGETOOL=/path/to/appimagetool (exit 3 if missing).
# Environment: OUT_DIR, VERSION, CARGO_TARGET_DIR, APPIMAGETOOL, APPIMAGE_BINARY.
set -euo pipefail
# shellcheck source=packaging/lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

tool="${APPIMAGETOOL:-$(command -v appimagetool || true)}"
if [ -z "$tool" ] || [ ! -x "$tool" ]; then
  echo "make-appimage: appimagetool not found (set APPIMAGETOOL); built in CI only" >&2; exit 3
fi

ver="$(pkg_version)"; arch="$(pkg_arch)"
out="$(out_dir)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

bin="${APPIMAGE_BINARY:-}"
if [ -z "$bin" ]; then
  tdir="${CARGO_TARGET_DIR:-$root/target}/appimage"
  (cd "$root" && CARGO_TARGET_DIR="$tdir" MACSUITE_FINDER_HELPER_PATH=/nonexistent/macsuite-finder-helper \
    RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=/build/finder --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/build/cargo --remap-path-prefix=$HOME=/build/home" cargo build --release --locked -p finder)
  bin="$tdir/release/macsuite-finder"
fi
[ -x "$bin" ] || die "binary $bin not found"

# Stage only the app: the helper path is outside /usr, so stage.sh skips helper and policy.
mkdir "$work/bin"; cp "$bin" "$work/bin/macsuite-finder"
appdir="$work/AppDir"
TARGET_DIR="$work/bin" NO_PORTAL=1 MACSUITE_FINDER_HELPER_PATH=/nonexistent/macsuite-finder-helper \
  "$root/packaging/stage.sh" "$appdir" /usr
rm -rf "$appdir/usr/share/dbus-1" "$appdir/usr/share/polkit-1" "$appdir/usr/lib"

mv "$appdir/usr/share/metainfo/dev.macsuite.Finder.metainfo.xml" "$appdir/usr/share/metainfo/dev.macsuite.Finder.appdata.xml"
cp "$root/dist/linux/dev.macsuite.Finder.desktop" "$appdir/"
cp "$root/crates/finder/assets/icons/app-icon.svg" "$appdir/dev.macsuite.Finder.svg"
ln -s dev.macsuite.Finder.svg "$appdir/.DirIcon"
cat > "$appdir/AppRun" <<'RUN'
#!/bin/sh
here="$(dirname "$(readlink -f "$0")")"
exec "$here/usr/bin/macsuite-finder" "$@"
RUN
chmod 755 "$appdir/AppRun"

dst="$out/macsuite-finder-$ver-$arch.AppImage"
args=()
if [ -n "${APPIMAGE_RUNTIME:-}" ]; then args+=(--runtime-file "$APPIMAGE_RUNTIME"); fi
ARCH="$arch" APPIMAGE_EXTRACT_AND_RUN=1 "$tool" "${args[@]}" "$appdir" "$dst" >&2
chmod 755 "$dst"
echo "$dst"
