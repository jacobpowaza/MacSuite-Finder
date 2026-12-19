#!/usr/bin/env bash
# Write SHA256SUMS for the release artifacts in a directory (default: OUT_DIR / packaging/out).
#
#   packaging/checksums.sh [dir]
# Verify later with: sha256sum -c SHA256SUMS
set -euo pipefail
# shellcheck source=packaging/lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
dir="${1:-$(out_dir)}"
cd "$dir"
files=()
for f in *; do
  case "$f" in SHA256SUMS|SHA256SUMS.sig) ;; *) [ -f "$f" ] && files+=("$f") ;; esac
done
[ ${#files[@]} -gt 0 ] || die "no files in $dir"
sha256sum -- "${files[@]}" > SHA256SUMS
cat SHA256SUMS
