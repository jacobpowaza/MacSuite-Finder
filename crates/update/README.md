# Finder update engine

This crate implements Finder's GitHub Releases client and updater. `Updater::check`
selects a stable release (or, when requested, a prerelease) and returns installation
instructions or an installable offer. `Updater::download` verifies the signed SHA-256
manifest, downloads with progress and resumes interrupted transfers. `Updater::install`
uses a private transaction journal and retains the previous version. `Updater::recover`
repairs unfinished transactions at startup and `Updater::revert` restores the retained
version.

All methods are blocking and are called from Finder's background workers. User preferences,
files and desktop configurations are independent of the installed application payload.

## Installation channels

- A writable AppImage owned by the running user can update itself. Its predecessor is
  retained beside it as `<filename>.previous`.
- A writable user installation installed from the release tarball can update itself
  using the verified tarball and its installer. A private backup enables rollback.
- Operating-system package installations use the platform's package manager, with
  release-specific instructions provided by the same Software Update window.
- Source builds and unreadable or unknown installations provide a release page link.

The portable channels require no administrator privileges. The update engine uses system CA
certificates with rustls, restricts HTTPS download hosts to GitHub release infrastructure,
and verifies the checksum manifest using embedded Ed25519 public keys before any
installation. The release pipeline signs the exact bytes of `SHA256SUMS` and publishes
the detached base64 signature as `SHA256SUMS.sig`.

## Development checks

From the workspace root:

```sh
tools/dev/isolated cargo test -p update --locked
cargo clippy -p update --locked
cargo doc -p update --locked --no-deps
```

The `mock` feature supports local isolated update-lifecycle tests and must remain disabled
in release builds. The `release_sign` example can sign, inspect, and verify release
manifests. Its `verify --trusted` option uses the same embedded public keys as Finder.
