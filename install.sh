#!/usr/bin/env bash
# Install Finder from the release tarball (run from the extracted macsuite-finder-* directory).
#
#   ./install.sh                  user install: binary in ~/.local/bin, data in ~/.local/share
#   sudo ./install.sh --system    system install under /usr (you run sudo yourself)
#
# Options:
#   --system         install system-wide (needs root; this script never calls sudo)
#   --prefix DIR     install under DIR instead (bin/ and share/ below it)
#   --with-helper    include the experimental helper, only with --system under /usr and a locally
#                    built tarball containing it. Public releases omit this helper.
#   --with-portal    also install the file chooser portal backend files. Without it they are
#                    left out. Installing them still does not select Finder as the file chooser:
#                    that is `macsuite-portal-integration enable`, run by you.
#   --force          overwrite existing files that this installer did not put there
#   --no-check       skip the check that the binary starts on this system
#   --dry-run        print what would be installed, change nothing
#   -h, --help
#
# What it never does: set the default file manager or any MIME default, edit mimeapps.list,
# select a portal backend, enable a service, or run update-desktop-database/xdg-mime. Everything
# it installs is listed in a manifest, which ./uninstall.sh (also installed) uses to remove
# exactly those files.
#
# The polkit helper behind "Authenticate" is installed only by --system into /usr, because the
# app runs a helper only from the root-owned path /usr/lib/macsuite-finder/. A user install has no
# helper: the app works normally and hides Authenticate.
#
# DESTDIR=<dir> installs below <dir> (for testing and packaging); paths in the manifest stay real.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
payload="$here/payload/usr"
destdir="${DESTDIR:-}"; destdir="${destdir%/}"

mode=user prefix="" with_portal=0 with_helper=0 force=0 check=1 dry=0
die() { printf 'install.sh: %s\n' "$*" >&2; exit 1; }
usage() { sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --system) mode=system ;;
    --user) mode=user ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
    --prefix=*) prefix="${1#*=}" ;;
    --with-portal) with_portal=1 ;;
    --with-helper) with_helper=1 ;;
    --force) force=1 ;;
    --no-check) check=0 ;;
    --dry-run) dry=1 ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option $1 (try --help)" ;;
  esac
  shift
done

[ -d "$payload" ] || die "no payload/ next to this script. Run it from the extracted release tarball (macsuite-finder-<version>-linux-<arch>/), not from a source checkout."
[ -r "$here/VERSION" ] && version="$(<"$here/VERSION")" || version=unknown

if [ "$mode" = system ]; then
  prefix="${prefix:-/usr}"
  if [ -z "$destdir" ] && [ "$(id -u)" -ne 0 ]; then
    die "--system writes below $prefix and needs root. Re-run it yourself as: sudo ./install.sh --system"
  fi
  bindir="$prefix/bin"; datadir="$prefix/share"; systemd_dir="$prefix/lib/systemd/user"
else
  [ "$(id -u)" -ne 0 ] || [ -n "$destdir" ] || die "refusing a user install as root; use --system, or run as your own user"
  [ -n "${HOME:-}" ] || die "HOME is not set"
  if [ -n "$prefix" ]; then
    bindir="$prefix/bin"; datadir="$prefix/share"; systemd_dir="$prefix/lib/systemd/user"
  else
    prefix="$HOME/.local"
    bindir="$prefix/bin"; datadir="${XDG_DATA_HOME:-$HOME/.local/share}"
    systemd_dir="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
  fi
fi
if [ "$prefix" = / ] || [ -z "$prefix" ]; then die "refusing prefix /"; fi
for p in "$prefix" "$bindir" "$datadir" "$systemd_dir"; do
  case "$p" in *[![:alnum:]_./+-]*) die "unsupported character in path: $p" ;; esac
  case "$p" in /*) ;; *) die "paths must be absolute: $p" ;; esac
  case "$p/" in */../*|*/./*|*//*) die "paths must be normalized: $p" ;; esac
done

state_dir="$datadir/macsuite-finder-install"
manifest="$state_dir/install-manifest"

# --- plan: "src<TAB>dst<TAB>mode" lines ---------------------------------------------------------
plan=()
add() { plan+=("$1"$'\t'"$2"$'\t'"$3"); }
helper_ok=0
if [ "$with_helper" = 1 ]; then
  if [ "$mode" != system ] || [ "$prefix" != /usr ]; then die "--with-helper requires --system under /usr"; fi
  [ -x "$payload/lib/macsuite-finder/macsuite-finder-helper" ] || die "the release tarball does not contain the experimental helper"
  helper_ok=1
fi

while IFS= read -r -d '' f; do
  rel="${f#"$payload"/}"
  m=644; [ -x "$f" ] && m=755
  case "$rel" in
    bin/macsuite-finder) add "$f" "$bindir/macsuite-finder" 755 ;;
    bin/macsuite-portal-integration)
      if [ "$with_portal" = 1 ]; then add "$f" "$bindir/macsuite-portal-integration" 755; fi ;;
    lib/macsuite-finder/*|share/polkit-1/*)
      if [ "$helper_ok" = 1 ]; then add "$f" "$prefix/$rel" "$m"; fi ;;
    lib/systemd/user/*)
      if [ "$with_portal" = 1 ]; then add "$f" "$systemd_dir/$(basename "$rel")" 644; fi ;;
    share/xdg-desktop-portal/*|share/dbus-1/services/org.freedesktop.impl.portal.*|share/doc/macsuite-finder/portal*)
      if [ "$with_portal" = 1 ]; then add "$f" "$datadir/${rel#share/}" "$m"; fi ;;
    share/*) add "$f" "$datadir/${rel#share/}" "$m" ;;
    *) die "unexpected file in payload: $rel" ;;
  esac
done < <(find "$payload" -type f -print0 | sort -z)
add "$here/uninstall.sh" "$state_dir/uninstall.sh" 755

[ ${#plan[@]} -gt 0 ] || die "nothing to install"
for l in "${plan[@]}"; do
  case "$l" in *$'\n'*) die "newline in path" ;; esac
done

# --- preflight ----------------------------------------------------------------------------------
if [ "$check" = 1 ] && [ -z "$destdir" ]; then
  if ! out="$("$payload/bin/macsuite-finder" --help 2>&1 >/dev/null)"; then
    printf '%s\n' "$out" >&2
    die "the binary does not start on this system (missing library or wrong CPU architecture?). It needs libxkbcommon, libxkbcommon-x11 and libxcb. Use --no-check to install anyway."
  fi
fi

# Files from a previous install of this installer are ours to replace; anything else is not.
declare -A ours=()
olddirs=()
if [ -f "$destdir$manifest" ]; then
  while IFS= read -r line; do
    case "$line" in
      "F "*) ours["${line#F }"]=1 ;;
      "D "*) olddirs+=("${line#D }") ;;
    esac
  done < "$destdir$manifest"
fi
conflicts=()
for l in "${plan[@]}"; do
  dst="${l#*$'\t'}"; dst="${dst%%$'\t'*}"
  if { [ -e "$destdir$dst" ] || [ -L "$destdir$dst" ]; } && [ -z "${ours[$dst]:-}" ]; then conflicts+=("$dst"); fi
done
if [ ${#conflicts[@]} -gt 0 ] && [ "$force" != 1 ]; then
  printf 'install.sh: these files exist and were not installed by this script:\n' >&2
  printf '  %s\n' "${conflicts[@]}" >&2
  die "nothing was changed. Move them away or use --force."
fi

# --- install ------------------------------------------------------------------------------------
newdirs=()
mkdirs() { # create $1 (below destdir), recording each directory that did not exist
  local d="$1" missing=()
  while [ ! -d "$destdir$d" ] && [ "$d" != / ]; do missing=("$d" "${missing[@]}"); d="$(dirname "$d")"; done
  local m
  for m in "${missing[@]}"; do
    if [ "$dry" != 1 ]; then mkdir -m 755 "$destdir$m"; fi
    for r in "$prefix" "$bindir" "$datadir" "$systemd_dir"; do
      case "$m" in "$r"|"$r"/*) newdirs+=("$m"); break ;; esac
    done
  done
}

installed=()
for l in "${plan[@]}"; do
  rest="${l#*$'\t'}"; dst="${rest%%$'\t'*}"
  mkdirs "$(dirname "$dst")"
  if [ "$dry" = 1 ]; then printf 'would install %s\n' "$dst"; fi
  installed+=("$dst")
done

if [ "$dry" = 1 ]; then echo "dry run: nothing changed"; exit 0; fi

# Record the entire install plan before replacing any file. An interrupted install can be
# safely uninstalled, and the update manager can discover newly added files when rolling back.
mkdirs "$state_dir"
{
  echo "# macsuite-finder install manifest v1"
  echo "version $version"
  echo "mode $mode"
  for r in "$prefix" "$bindir" "$datadir" "$systemd_dir"; do echo "R $r"; done
  for d in ${olddirs[@]+"${olddirs[@]}"} ${newdirs[@]+"${newdirs[@]}"}; do echo "D $d"; done | awk '!seen[$0]++'
  # Retain ownership records for files omitted from the new payload, e.g. a previously installed
  # optional portal. The installer must never lose track of files it owns.
  { for f in "${!ours[@]}"; do echo "F $f"; done; for f in "${installed[@]}"; do echo "F $f"; done; echo "F $manifest"; } | awk '!seen[$0]++'
} > "$destdir$manifest.tmp"
chmod 644 "$destdir$manifest.tmp"; mv -f -- "$destdir$manifest.tmp" "$destdir$manifest"

for l in "${plan[@]}"; do
  src="${l%%$'\t'*}"; rest="${l#*$'\t'}"; dst="${rest%%$'\t'*}"; m="${rest#*$'\t'}"
  tmp="$(mktemp "$destdir$dst.macsuite-tmp.XXXXXX")"
  # Only service files contain the textual @BINDIR@ placeholder. Never rewrite binary payloads.
  case "$src" in
    "$payload"/share/applications/dev.macsuite.Finder.desktop)
      sed "s|^Exec=macsuite-finder |Exec=$bindir/macsuite-finder |" "$src" > "$tmp" ;;
    "$payload"/share/dbus-1/services/*.service|"$payload"/lib/systemd/user/*.service)
      content="$(<"$src")"; printf '%s\n' "${content//@BINDIR@/$bindir}" > "$tmp" ;;
    *) cp -- "$src" "$tmp" ;;
  esac
  chmod "$m" "$tmp"
  mv -f -- "$tmp" "$destdir$dst"
done

echo "Finder $version installed (${#installed[@]} files). Manifest: $manifest"
echo "Uninstall: $state_dir/uninstall.sh$([ "$mode" = system ] && echo ' --system')"
echo "No defaults were changed: Finder is not your default file manager and no portal was selected."
case ":$PATH:" in *":$bindir:"*) ;; *) echo "Note: $bindir is not in your PATH." ;; esac
[ "$helper_ok" = 1 ] || echo "Authenticate (polkit helper) is not installed by this kind of install; the app hides it."
