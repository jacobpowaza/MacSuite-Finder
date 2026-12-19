#!/usr/bin/env bash
# Build the relocatable release tarball: macsuite-finder-<version>-linux-<arch>.tar.xz
#
#   packaging/make-tarball.sh        (after packaging/build-release.sh)
#
# Contents: payload/usr/... (a /usr-prefixed stage with @BINDIR@ placeholders kept),
# install.sh, uninstall.sh, LICENSE. Extract and run ./install.sh (user install to ~/.local).
# Environment: OUT_DIR (default packaging/out), TARGET_DIR/CARGO_TARGET_DIR, VERSION.
set -euo pipefail
# shellcheck source=packaging/lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

ver="$(pkg_version)"; arch="$(pkg_arch)"
top="macsuite-finder-$ver-linux-$arch"
out="$(out_dir)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

mkdir -p "$work/$top"
BINDIR_VALUE='@BINDIR@' "$root/packaging/stage.sh" "$work/$top/payload" /usr
install -m755 "$root/install.sh" "$root/uninstall.sh" "$work/$top/"
install -m644 "$root/LICENSE" "$work/$top/LICENSE"
printf '%s\n' "$ver" > "$work/$top/VERSION"
chmod 644 "$work/$top/VERSION"

tar_det -C "$work" -cf - "$top" | xz -9e -T1 > "$out/$top.tar.xz"
echo "$out/$top.tar.xz"
