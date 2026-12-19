#!/usr/bin/env bash
# Build the public release binary macsuite-finder. WITH_HELPER=1 additionally builds
# the experimental macsuite-finder-helper for a local opt-in build.
#
#   packaging/build-release.sh
#
# Honours CARGO_TARGET_DIR (default: <repo>/target). Prints the directory holding the binaries.
# MACSUITE_FINDER_HELPER_PATH, if set, is passed through to the compiler: it is compiled into the
# app and fixes where the app looks for the helper (see docs/PACKAGING.md). For public
# builds, this script disables host helper discovery.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$root"

packages=(-p finder)
bins=(macsuite-finder)
if [ "${WITH_HELPER:-0}" = 1 ]; then
  packages+=(-p elevate)
  bins+=(macsuite-finder-helper)
else
  export MACSUITE_FINDER_HELPER_PATH=/nonexistent/macsuite-finder-helper
fi
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$PWD=/build/finder --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/build/cargo --remap-path-prefix=$HOME=/build/home" cargo build --release --locked "${packages[@]}"

out="${CARGO_TARGET_DIR:-$root/target}/release"
for b in "${bins[@]}"; do
  [ -x "$out/$b" ] || { echo "build-release: missing $out/$b" >&2; exit 1; }
done
echo "$out"
