#!/usr/bin/env bash
# Build macsuite-finder-<version>-<rel>.<arch>.rpm from the release binaries.
#
#   packaging/make-rpm.sh        (after packaging/build-release.sh)
#
# Needs rpmbuild (package "rpm" on Debian/Ubuntu, "rpm-build" on Fedora). Without it the script
# stops with exit status 3 after printing where the spec is: the release workflow installs
# rpmbuild on its Ubuntu runner, so the .rpm is produced in CI.
# Environment: OUT_DIR, TARGET_DIR/CARGO_TARGET_DIR, VERSION, RPM_RELEASE (default 1).
set -euo pipefail
# shellcheck source=packaging/lib.sh
. "$(dirname "${BASH_SOURCE[0]}")/lib.sh"

spec="$root/packaging/rpm/macsuite-finder.spec"
if ! command -v rpmbuild >/dev/null 2>&1; then
  echo "make-rpm: rpmbuild not found; spec is $spec (the release workflow builds the .rpm)" >&2
  exit 3
fi
ver="$(pkg_version)"; rel="${RPM_RELEASE:-1}"
out="$(out_dir)"
work="$(mktemp -d)"
trap 'rm -rf -- "$work"' EXIT

"$root/packaging/stage.sh" "$work/stage" /usr
# stage.sh puts the licence under /usr/share/licenses; the spec expects exactly that.
find "$work/stage" -type d -exec chmod 755 {} +
rpmbuild -bb \
  --define "_topdir $work/top" \
  --define "version $ver" --define "rpmrelease $rel" \
  --define "stagedir $work/stage" \
  --define "_rpmdir $work/rpms" \
  "$spec" >&2
rpm="$(find "$work/rpms" -name '*.rpm' -type f | head -n1)"
[ -n "$rpm" ] || die "rpmbuild produced no package"
cp "$rpm" "$out/"
echo "$out/$(basename "$rpm")"
