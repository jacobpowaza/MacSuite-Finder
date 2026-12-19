#!/usr/bin/env bash
# Remove exactly what install.sh installed, using its manifest.
#
#   ~/.local/share/macsuite-finder-install/uninstall.sh            user install
#   sudo /usr/share/macsuite-finder-install/uninstall.sh --system  system install
#
# Options:
#   --system         the install was made with --system
#   --prefix DIR     the install was made with --prefix DIR
#   --manifest FILE  use this manifest (overrides the location implied above)
#   --dry-run        list what would be removed, change nothing
#   -h, --help
#
# Removes the files listed in the manifest, then the directories the installer created if they
# are empty, then the manifest itself. Never touches your settings and data
# ($XDG_CONFIG_HOME/macsuite-finder, $XDG_DATA_HOME/macsuite-finder, caches), mimeapps.list or
# portal configuration. If you made Finder the default file manager or the file chooser, switch
# back first (Settings > General > Restore, or `macsuite-portal-integration disable`).
#
# DESTDIR=<dir> works on a tree installed with DESTDIR.
set -euo pipefail

destdir="${DESTDIR:-}"; destdir="${destdir%/}"
mode=user prefix="" manifest="" dry=0
die() { printf 'uninstall.sh: %s\n' "$*" >&2; exit 1; }
usage() { sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'; }

while [ $# -gt 0 ]; do
  case "$1" in
    --system) mode=system ;;
    --prefix) [ $# -ge 2 ] || die "--prefix needs a directory"; prefix="$2"; shift ;;
    --prefix=*) prefix="${1#*=}" ;;
    --manifest) [ $# -ge 2 ] || die "--manifest needs a file"; manifest="$2"; shift ;;
    --manifest=*) manifest="${1#*=}" ;;
    --dry-run) dry=1 ;;
    -h|--help) usage; exit 0 ;;
    *) die "unknown option $1 (try --help)" ;;
  esac
  shift
done

if [ -z "$manifest" ]; then
  if [ "$mode" = system ]; then datadir="${prefix:-/usr}/share"
  elif [ -n "$prefix" ]; then datadir="$prefix/share"
  else [ -n "${HOME:-}" ] || die "HOME is not set"; datadir="${XDG_DATA_HOME:-$HOME/.local/share}"; fi
  manifest="$datadir/macsuite-finder-install/install-manifest"
fi
mf="$destdir$manifest"
[ -f "$mf" ] || die "no manifest at $manifest. Nothing to uninstall (wrong --system/--prefix?)"
head -n1 "$mf" | grep -q '^# macsuite-finder install manifest v1$' || die "$manifest is not a Finder install manifest"
if [ "$(stat -c %u "$mf")" != "$(id -u)" ] && [ "$(stat -c %u "$mf")" != 0 ]; then die "$manifest belongs to another user"; fi

roots=() files=() dirs=()
while IFS= read -r line; do
  case "$line" in
    "R "*) roots+=("${line#R }") ;;
    "F "*) files+=("${line#F }") ;;
    "D "*) dirs+=("${line#D }") ;;
  esac
done < "$mf"
[ ${#roots[@]} -gt 0 ] || die "manifest lists no install roots"

# Every path must be absolute, free of '..', and inside a root the installer recorded. A damaged
# or hand-edited manifest therefore cannot make this script delete anything elsewhere.
safe() {
  local p="$1" r
  case "$p" in /*) ;; *) return 1 ;; esac
  case "$p/" in */../*|*/./*|*//*) return 1 ;; esac
  [ "$p" != / ] || return 1
  for r in "${roots[@]}"; do case "$p" in "$r"/*) return 0 ;; esac; [ "${2:-}" = dir ] && [ "$p" = "$r" ] && return 0; done
  return 1
}
for p in ${files[@]+"${files[@]}"}; do
  safe "$p" || die "manifest entry outside the recorded install roots: $p. Nothing was removed."
done
for p in ${dirs[@]+"${dirs[@]}"}; do
  safe "$p" dir || die "manifest entry outside the recorded install roots: $p. Nothing was removed."
done

removed=0
for p in ${files[@]+"${files[@]}"}; do
  if [ -f "$destdir$p" ] || [ -L "$destdir$p" ]; then
    if [ "$dry" = 1 ]; then echo "would remove $p"; else rm -f -- "$destdir$p"; fi
    removed=$((removed + 1))
  fi
done
# Newly created directories, deepest first; only if empty.
if [ ${#dirs[@]} -gt 0 ]; then
  while IFS= read -r d; do
    if [ "$dry" = 1 ]; then [ -d "$destdir$d" ] && echo "would remove directory $d if empty"
    else rmdir -- "$destdir$d" 2>/dev/null || true; fi
  done < <(printf '%s\n' "${dirs[@]}" | awk '{ print length($0) "\t" $0 }' | sort -rn | cut -f2-)
fi

if [ "$dry" = 1 ]; then echo "dry run: nothing changed"; exit 0; fi
echo "Removed $removed files. Your settings and data were not touched."
[ ! -f "$HOME/.config/xdg-desktop-portal/.macsuite-portal-state" ] && [ ! -f "${XDG_CONFIG_HOME:-$HOME/.config}/xdg-desktop-portal/.macsuite-portal-state" ] \
  || echo "Note: the portal integration is still enabled in your configuration; run 'macsuite-portal-integration disable' (if it is still installed) or edit portals.conf."
if grep -qs 'dev\.macsuite\.Finder\.desktop' "${XDG_CONFIG_HOME:-$HOME/.config}/mimeapps.list"; then
  echo "Note: mimeapps.list still names Finder; a dangling default is harmless but you can reset it with xdg-mime."
fi
