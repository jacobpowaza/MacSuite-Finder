# Contributing to Finder

Thanks for helping. Finder is a file manager, so the bar is: it must never lose or silently
overwrite a user's data.

## Getting set up

You need a recent stable Rust toolchain (edition 2024), `libxkbcommon`, `libxcb` and
`librsvg` (for icons). Then:

```sh
cargo build -p finder
cargo test --workspace --locked
```

The tree is a Cargo workspace; each crate under `crates/` has its own README. Read
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) first.

## Test against private data, never your own

Run the app and the tests with throw-away `HOME`, `XDG_*`, D-Bus and Trash directories.
`tools/dev/isolated` does this, and `tools/dev/headless` adds a private virtual X display:

```sh
tools/dev/isolated cargo test --workspace --locked
```

Never test destructive operations on real files, mount real devices, or use real credentials.

## Pull requests

- Keep changes focused; one topic per PR.
- `cargo clippy --workspace --all-targets --locked` and the tests must pass. The code base is not rustfmt-formatted; match the surrounding style and do not reformat whole files.
- Add a test for new behaviour, particularly for file operations, parsing and anything that
  handles paths or untrusted input.
- For UI changes include a screenshot or short clip taken from the real app, with synthetic files.
- Do not add Apple fonts, symbols, icons or other third-party assets. Only original or
  clearly redistributable assets (state the licence in the PR) may be added.
- Update [CHANGELOG.md](CHANGELOG.md) for user-visible changes.
- Finder must stay usable without MacShell, Hyprland, or any one desktop environment.
  Desktop integrations are optional, detected at run time and reversible.

## Reporting bugs

Use the issue templates. Include your distribution, desktop/compositor, Wayland or X11, and
the output of `macsuite-finder --version`. Report security problems privately, see
[SECURITY.md](SECURITY.md).

By contributing you agree that your contribution is licensed under the MIT licence.
