#!/usr/bin/env bash
# Sign checksums with the private Ed25519 key supplied as RELEASE_SIGNING_KEY.
# Verify against the public keys compiled into the updater before publishing.
set -euo pipefail
root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
files="$(cd "${1:-$root/packaging/out}" && pwd)"
[ -n "${RELEASE_SIGNING_KEY:-}" ] || { echo 'RELEASE_SIGNING_KEY is required' >&2; exit 1; }
cd "$root"
signer="${CARGO_TARGET_DIR:-$root/target}/debug/examples/release_sign"
[ -x "$signer" ] || { echo "Build signer without the private key: cargo build --locked -p update --example release_sign" >&2; exit 1; }
"$signer" sign \
  --key-env RELEASE_SIGNING_KEY --in "$files/SHA256SUMS" --out "$files/SHA256SUMS.sig"
"$signer" verify \
  --trusted --in "$files/SHA256SUMS" --sig "$files/SHA256SUMS.sig"
(cd "$files" && sha256sum -c SHA256SUMS)
