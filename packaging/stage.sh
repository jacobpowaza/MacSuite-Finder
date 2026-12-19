#!/usr/bin/env bash
# Install the full Finder file set into a staging directory.
#
#   packaging/stage.sh <destdir> <prefix>
#
# Example: packaging/stage.sh "$PWD/stage" /usr
#
# Environment:
#   TARGET_DIR     directory with the release binaries (default: ${CARGO_TARGET_DIR:-<repo>/target}/release)
#   BINDIR_VALUE   text substituted for @BINDIR@ in the D-Bus service files and the systemd unit
#                  (default: <prefix>/bin). Pass the literal string @BINDIR@ to keep the
#                  placeholder, as the relocatable release tarball does (install.sh fills it in).
#   NO_PORTAL=1    leave out the portal backend (macsuite.portal, its D-Bus service, the systemd
#                  unit, macsuite-portal-integration and the portal docs)
#   WITH_HELPER=1  explicitly include experimental polkit helper in locally built packages
#   MACSUITE_FINDER_HELPER_PATH
#                  must equal the value the binaries were built with, if any (see below).
#
# Polkit helper. The app has the helper path compiled in (default
# /usr/lib/macsuite-finder/macsuite-finder-helper) and refuses to use a helper that is not at that
# exact root-owned path. The helper and polkit policy are therefore installed only when that path
# lies inside <prefix>. For any other prefix (/usr/local, ~/.local, an AppDir) they are skipped:
# the app then hides "Authenticate" and is otherwise fully functional. To relocate the helper,
# build with MACSUITE_FINDER_HELPER_PATH=<prefix>/... and pass the same value here.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
[ $# -eq 2 ] || { echo "usage: $0 <destdir> <prefix>" >&2; exit 2; }
dest="$1"
prefix="${2%/}"
[ -n "$dest" ] || { echo "stage: empty destdir" >&2; exit 2; }
case "$prefix" in /*) ;; *) echo "stage: prefix must be absolute" >&2; exit 2 ;; esac
[ -n "$prefix" ] || prefix=/   # "/" is not a sensible prefix
[ "$prefix" != / ] || { echo "stage: prefix / is not supported" >&2; exit 2; }

target="${TARGET_DIR:-${CARGO_TARGET_DIR:-$root/target}/release}"
app="$target/macsuite-finder"
helper="$target/macsuite-finder-helper"
[ -x "$app" ] || { echo "stage: $app not found; run packaging/build-release.sh" >&2; exit 1; }

bindir_value="${BINDIR_VALUE:-$prefix/bin}"
helper_final="${MACSUITE_FINDER_HELPER_PATH:-/usr/lib/macsuite-finder/macsuite-finder-helper}"
name=macsuite-finder
appid=dev.macsuite.Finder
icon_src="$root/crates/finder/assets/icons/app-icon.svg"
pdist="$root/crates/portal/dist"

d() { printf '%s%s' "${dest%/}" "$1"; }   # destdir-relative path
subst() { sed "s|@BINDIR@|$bindir_value|g" "$1"; }
put_subst() { # <mode> <src> <dst path under prefix or absolute>
  subst "$2" | install -Dm"$1" /dev/stdin "$(d "$3")"
}

install -Dm755 "$app" "$(d "$prefix/bin/$name")"

with_helper=0
if [ "${WITH_HELPER:-0}" = 1 ]; then
  case "$helper_final" in "$prefix"/*) with_helper=1 ;; esac
fi
if [ "$with_helper" = 1 ] && [ -x "$helper" ]; then
  install -Dm755 "$helper" "$(d "$helper_final")"
  sed "s|>/usr/lib/macsuite-finder/macsuite-finder-helper<|>$helper_final<|" \
    "$root/crates/elevate/dist/$appid.policy" | install -Dm644 /dev/stdin "$(d "$prefix/share/polkit-1/actions/$appid.policy")"
  grep -q ">$helper_final<" "$(d "$prefix/share/polkit-1/actions/$appid.policy")" \
    || { echo "stage: polkit policy exec.path does not match $helper_final" >&2; exit 1; }
else
  echo "stage: optional polkit helper and policy skipped (Authenticate stays hidden)" >&2
fi

install -Dm644 "$root/dist/linux/$appid.desktop" "$(d "$prefix/share/applications/$appid.desktop")"
install -Dm644 "$root/dist/linux/$appid.metainfo.xml" "$(d "$prefix/share/metainfo/$appid.metainfo.xml")"

install -Dm644 "$icon_src" "$(d "$prefix/share/icons/hicolor/scalable/apps/$appid.svg")"
for s in 16 24 32 48 64 128 256 512; do
  install -dm755 "$(d "$prefix/share/icons/hicolor/${s}x${s}/apps")"
  rsvg-convert -w "$s" -h "$s" "$icon_src" -o "$(d "$prefix/share/icons/hicolor/${s}x${s}/apps/$appid.png")"
  chmod 644 "$(d "$prefix/share/icons/hicolor/${s}x${s}/apps/$appid.png")"
done

# D-Bus activation of the app (single instance).
put_subst 644 "$pdist/$appid.service" "$prefix/share/dbus-1/services/$appid.service"

if [ "${NO_PORTAL:-0}" != 1 ]; then
  put_subst 644 "$pdist/org.freedesktop.impl.portal.desktop.macsuite.service" "$prefix/share/dbus-1/services/org.freedesktop.impl.portal.desktop.macsuite.service"
  put_subst 644 "$pdist/macsuite-portal.service" "$prefix/lib/systemd/user/macsuite-portal.service"
  install -Dm644 "$pdist/macsuite.portal" "$(d "$prefix/share/xdg-desktop-portal/portals/macsuite.portal")"
  install -Dm755 "$pdist/macsuite-portal-integration" "$(d "$prefix/bin/macsuite-portal-integration")"
  install -Dm644 "$pdist/portal-setup.md" "$(d "$prefix/share/doc/$name/portal-setup.md")"
  install -Dm644 "$pdist/portals.conf.example" "$(d "$prefix/share/doc/$name/portals.conf.example")"
fi

install -Dm644 "$root/README.md" "$(d "$prefix/share/doc/$name/README.md")"
install -Dm644 "$root/LICENSE" "$(d "$prefix/share/licenses/$name/LICENSE")"
