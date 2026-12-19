#!/usr/bin/env bash
# Smoke-test built packages with a private HOME and XDG directories; installs no system files.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
files="$(cd "${1:-$root/packaging/out}" && pwd)"
# shellcheck source=packaging/lib.sh
. "$root/packaging/lib.sh"
ver="$(pkg_version)"
arch="$(pkg_arch)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
export HOME="$work/home" XDG_CONFIG_HOME="$work/config" XDG_DATA_HOME="$work/data" XDG_STATE_HOME="$work/state" XDG_CACHE_HOME="$work/cache"
mkdir -p "$HOME" "$XDG_CONFIG_HOME/macsuite-finder" "$XDG_DATA_HOME" "$XDG_STATE_HOME" "$XDG_CACHE_HOME"
printf 'keep my settings\n' > "$XDG_CONFIG_HOME/macsuite-finder/settings.toml"
mkdir "$work/unpacked"
tar -xf "$files/macsuite-finder-$ver-linux-$arch.tar.xz" -C "$work/unpacked"
release="$work/unpacked/macsuite-finder-$ver-linux-$arch"
"$release/install.sh" --dry-run
[ ! -e "$HOME/.local/bin/macsuite-finder" ]
"$release/install.sh"
app="$HOME/.local/bin/macsuite-finder"
"$app" --version | grep -F "$ver"
cmp "$app" "$release/payload/usr/bin/macsuite-finder"
grep -Fx "version $ver" "$XDG_DATA_HOME/macsuite-finder-install/install-manifest"
grep -F "Exec=$app" "$XDG_DATA_HOME/dbus-1/services/dev.macsuite.Finder.service"
grep -Fx "Exec=$app %F" "$XDG_DATA_HOME/applications/dev.macsuite.Finder.desktop"
[ ! -e "$XDG_DATA_HOME/xdg-desktop-portal/portals/macsuite.portal" ]
[ ! -e "$release/payload/usr/lib/macsuite-finder/macsuite-finder-helper" ]
"$release/install.sh" --with-portal
[ -f "$XDG_DATA_HOME/xdg-desktop-portal/portals/macsuite.portal" ]
"$release/install.sh" # reinstall preserves settings and retains portal file ownership
"$XDG_DATA_HOME/macsuite-finder-install/uninstall.sh"
[ ! -e "$app" ]
[ ! -e "$XDG_DATA_HOME/xdg-desktop-portal/portals/macsuite.portal" ]
grep -Fx 'keep my settings' "$XDG_CONFIG_HOME/macsuite-finder/settings.toml"

# Check a relocated install and the conflict guard.
prefix="$work/other/nested/prefix"
mkdir -p "$prefix/bin"
printf 'existing\n' > "$prefix/bin/macsuite-finder"
if "$release/install.sh" --prefix "$prefix"; then
  echo 'install silently replaced an unrelated file' >&2; exit 1
fi
grep -Fx existing "$prefix/bin/macsuite-finder"
rm "$prefix/bin/macsuite-finder"
"$release/install.sh" --prefix "$prefix"
"$prefix/bin/macsuite-finder" --version | grep -F "$ver"
"$prefix/share/macsuite-finder-install/uninstall.sh" --prefix "$prefix"
[ ! -e "$prefix/bin/macsuite-finder" ]

if compgen -G "$files/*.deb" >/dev/null && command -v dpkg-deb >/dev/null; then
  dpkg-deb -x "$files"/*.deb "$work/deb"
  "$work/deb/usr/bin/macsuite-finder" --version | grep -F "$ver"
  [ ! -e "$work/deb/usr/lib/macsuite-finder/macsuite-finder-helper" ]
fi
if compgen -G "$files/*.rpm" >/dev/null && command -v rpm >/dev/null; then
  rpm -qlp "$files"/*.rpm > "$work/rpm-list"
  grep -Fx /usr/bin/macsuite-finder "$work/rpm-list"
  if grep -Fx /usr/lib/macsuite-finder/macsuite-finder-helper "$work/rpm-list"; then exit 1; fi
  if command -v rpm2cpio >/dev/null && command -v cpio >/dev/null; then
    mkdir "$work/rpm"
    (cd "$work/rpm" && rpm2cpio "$files"/*.rpm | cpio -id --quiet)
    "$work/rpm/usr/bin/macsuite-finder" --version | grep -F "$ver"
  fi
fi
if [ -f "$files/macsuite-finder-$ver-$arch.AppImage" ]; then
  appimage="$files/macsuite-finder-$ver-$arch.AppImage"
  (cd "$work" && "$appimage" --appimage-extract >/dev/null)
  "$work/squashfs-root/AppRun" --version | grep -F "$ver"
fi
printf 'Package smoke tests passed.\n'
