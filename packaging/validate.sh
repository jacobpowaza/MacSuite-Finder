#!/usr/bin/env bash
# Validate the desktop integration files and the packaging scripts. Each check runs only if its
# tool is installed; the summary says which were skipped. Changes nothing.
#
#   packaging/validate.sh [<stage-root>]     (optional: also validate the staged copies)
set -uo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
stage="${1:-}"
fail=0; skipped=()
run() { # <tool> <description> <cmd...>
  local tool="$1" what="$2"; shift 2
  if ! command -v "$tool" >/dev/null 2>&1; then skipped+=("$tool"); return; fi
  if "$@"; then echo "ok   $what"; else echo "FAIL $what" >&2; fail=1; fi
}

files=("$root/dist/linux/dev.macsuite.Finder.desktop")
metas=("$root/dist/linux/dev.macsuite.Finder.metainfo.xml")
if [ -n "$stage" ]; then
  while IFS= read -r f; do files+=("$f"); done < <(find "$stage" -name '*.desktop' -type f)
  while IFS= read -r f; do metas+=("$f"); done < <(find "$stage" -name '*.metainfo.xml' -type f)
fi
for f in "${files[@]}"; do run desktop-file-validate "desktop-file-validate $f" desktop-file-validate "$f"; done
for f in "${metas[@]}"; do run appstreamcli "appstreamcli validate --no-net $f" appstreamcli validate --no-net "$f"; done

policy="$root/crates/elevate/dist/dev.macsuite.Finder.policy"
dtd=/usr/share/polkit-1/policyconfig-1.dtd
if [ -r "$dtd" ]; then
  run xmllint "polkit policy against DTD" xmllint --noout --nonet --dtdvalid "$dtd" "$policy"
else
  run xmllint "polkit policy is well-formed XML (polkit DTD not installed)" xmllint --noout "$policy"
fi

scripts=("$root"/packaging/*.sh "$root/install.sh" "$root/uninstall.sh" "$root/crates/portal/dist/macsuite-portal-integration")
for s in "${scripts[@]}"; do
  [ -f "$s" ] || continue
  run bash "bash -n $s" bash -n "$s"
  run shellcheck "shellcheck $s" shellcheck -x "$s"
done

# The Exec lines must name the installed binary (resolved through PATH), and the app must
# understand the options and arguments the desktop file passes.
if grep -q '^Exec=macsuite-finder %F$' "$root/dist/linux/dev.macsuite.Finder.desktop"; then
  echo "ok   desktop Exec= uses macsuite-finder %F"
else
  echo "FAIL desktop Exec=" >&2; fail=1
fi

[ ${#skipped[@]} -eq 0 ] || echo "skipped (tool not installed): $(printf '%s\n' "${skipped[@]}" | sort -u | tr '\n' ' ')"
exit $fail
