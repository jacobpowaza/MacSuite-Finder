#!/usr/bin/env bash
# Build macsuite-finder_<version>_<debarch>.deb from the release binaries.
#
#   packaging/make-deb.sh        (after packaging/build-release.sh)
#
# Uses dpkg-deb when installed. Otherwise the same package is assembled with tar, xz and ar,
# which is all a .deb is (debian-binary, control.tar.xz, data.tar.xz in an ar archive).
# Build on the oldest distribution you want to support (CI uses Ubuntu 22.04, glibc 2.35).
# Environment: OUT_DIR, TARGET_DIR/CARGO_TARGET_DIR, VERSION, MAINTAINER, DEB_REVISION (default 1).
set -euo pipefail
# shellcheck source=packaging/lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

ver="$(pkg_version)"; rev="${DEB_REVISION:-1}"
case "$(pkg_arch)" in
  x86_64) darch=amd64 ;; aarch64) darch=arm64 ;;
  *) die "unsupported architecture $(pkg_arch)" ;;
esac
maint="${MAINTAINER:-MacSuite-Finder maintainers <noreply@users.noreply.github.com>}"
out="$(out_dir)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT
pkgroot="$work/root"

"$root/packaging/stage.sh" "$pkgroot" /usr
# Debian keeps the licence text in /usr/share/doc/<pkg>/copyright.
install -Dm644 "$root/LICENSE" "$pkgroot/usr/share/doc/macsuite-finder/copyright"
rm -rf "$pkgroot/usr/share/licenses"
find "$pkgroot" -type d -exec chmod 755 {} +

size_kib="$(du -sk --apparent-size "$pkgroot" | cut -f1)"
mkdir -p "$pkgroot/DEBIAN"
cat > "$pkgroot/DEBIAN/control" <<CTL
Package: macsuite-finder
Version: $ver-$rev
Section: utils
Priority: optional
Architecture: $darch
Maintainer: $maint
Installed-Size: $size_kib
Depends: libc6 (>= 2.35), libgcc-s1, libxkbcommon0, libxkbcommon-x11-0, libxcb1, liblzma5, hicolor-icon-theme, ca-certificates
Recommends: libvulkan1 | libegl1
Suggests: git, gvfs, gvfs-backends, gvfs-fuse, udisks2, poppler-utils, ffmpegthumbnailer, bubblewrap, gnome-keyring, xdg-desktop-portal, xdg-utils, libpulse0
Homepage: https://github.com/jacobpowaza/MacSuite-Finder
Description: File manager with icon, list, column and gallery views
 Finder is a file manager for Linux desktops (Wayland and X11) with tabs, tags,
 Quick Look, fast search, an undoable file-operation queue and the Trash.
 .
 Installing changes no settings: becoming the default file manager and the
 file chooser portal are opt-in and reversible.
CTL
(cd "$pkgroot" && find usr -type f -print0 | sort -z | xargs -0 md5sum) > "$pkgroot/DEBIAN/md5sums"
chmod 644 "$pkgroot/DEBIAN/control" "$pkgroot/DEBIAN/md5sums"
chmod 755 "$pkgroot/DEBIAN"

deb="$out/macsuite-finder_${ver}-${rev}_${darch}.deb"
if command -v dpkg-deb >/dev/null 2>&1; then
  dpkg-deb --root-owner-group -Zxz --build "$pkgroot" "$deb" >/dev/null
else
  echo "make-deb: dpkg-deb not found, assembling the archive by hand" >&2
  mkdir "$work/ctl"
  cp "$pkgroot/DEBIAN/control" "$pkgroot/DEBIAN/md5sums" "$work/ctl/"
  tar_det -C "$work/ctl" -cf - . | xz -9e -T1 > "$work/control.tar.xz"
  tar_det -C "$pkgroot" --exclude=./DEBIAN -cf - . | xz -9e -T1 > "$work/data.tar.xz"
  printf '2.0\n' > "$work/debian-binary"
  rm -f "$deb"
  (cd "$work" && ar rc "$deb" debian-binary control.tar.xz data.tar.xz)
fi
echo "$deb"
