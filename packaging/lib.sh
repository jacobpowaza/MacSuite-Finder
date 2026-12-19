# shellcheck shell=bash
# Shared helpers for the packaging scripts (sourced, not executed).

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export root

# Workspace version from Cargo.toml unless VERSION is set.
pkg_version() {
  if [ -n "${VERSION:-}" ]; then printf '%s\n' "$VERSION"; return; fi
  sed -n '/^\[workspace.package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p}' "$root/Cargo.toml" | head -n1
}

# Machine architecture in the kernel's naming (x86_64, aarch64).
pkg_arch() { uname -m; }

# Directory for finished artifacts.
out_dir() {
  local o="${OUT_DIR:-$root/packaging/out}"
  mkdir -p "$o"
  (cd "$o" && pwd)
}

# Fixed timestamp for reproducible archives.
epoch() {
  if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then printf '%s\n' "$SOURCE_DATE_EPOCH"
  else stat -c %Y "$root/Cargo.lock" 2>/dev/null || date +%s; fi
}

# Normalised tar: sorted, root-owned, fixed mtime.
tar_det() { tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$(epoch)" "$@"; }

die() { printf '%s: %s\n' "$(basename "$0")" "$*" >&2; exit 1; }
