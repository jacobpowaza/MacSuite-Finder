# Finder development

Start with docs/PROGRESS.md for current evidence and open work. Read docs/HANDOFF.md (historical), docs/ARCHITECTURE.md, docs/DESIGN-POWER-FEATURES.md (requirements and deviations), reference/SPEC.md (measured macOS 26 geometry and wording), and relevant crate READMEs. Check git status including untracked files before edits. Preserve concurrent work. Never reset, clean or stage the whole tree.

## Team
Use the project roles in .codex/agents. The four original workflows are retained there, including testing lessons. The lead assigns one owner per feature module and per shared function or match arm. Agree on the interfaces before concurrent edits to browser.rs, app.rs, commands.rs, prefs.rs, settings_ui.rs, palette.rs, manifests and lockfile. Re-read the live hunk before each patch, avoid whole-file formatting on shared files and report outstanding integration needs. Delegate implementation to specialists and independent checks to a fresh finder-verifier. Keep docs/PROGRESS.md current with tests, limits and next steps. Record spec deviations in §9.

- finder-crate-engineer owns one backend crate, compatible APIs, benchmarks and docs.
- finder-ui-engineer owns immediate-mode UI, worker routing and visual inspection.
- finder-release-engineer owns packaging, staging and CI. The project is MIT licensed.
- finder-verifier tests independently without editing sources. Report pass, fail or unverified with evidence, including filesystem results and D-Bus responses.
- Reconstruct features by area using finder-git, finder-terminal, finder-storage, finder-actions, finder-connectivity, finder-panes and finder-icons. Cover §8 keyboard, Vim mode, folder views, bookmarks and session restore across them.

## Boundaries
- Protect personal data. Use private temp fixtures for HOME, all XDG homes, D-Bus and Trash. Never mount/eject real hardware, use real credentials, change defaults, install a portal/helper, elevate, or modify desktop config. Stop only your processes. Check real Desktop, mimeapps.list, service and state timestamps after integration tests.
- Capture only the matching app window, preferably on private Xvfb. Never capture a whole screen. Keep reference/captures private. Never store or enter PINs. No Apple files, fonts, symbols or icons in source, tests, packages or downloads. Use generated fixtures and the owner's optional runtime overrides only.
- Keep Linux desktop integrations optional, reversible and detected at runtime. Use the public name Finder. No shell interpolation of paths, automatic execution of untrusted content, plaintext credential storage or implicit privilege escalation. Never silently overwrite data. Use fsx jobs, undo, conflicts and atomic writes.
- Use workers for blocking operations, cancellation and generation checks on navigation, targeted redraws and no idle polling. Respect focused text fields, pane salts, modal hit order, reduced motion, theme and native keyboard, sound and menu conventions. Verify symbol names. Keep advanced controls contextual.

## Verification
Use tools/dev/isolated cargo test --workspace --locked and cargo build -p finder. For changed backends run the crate tests three times, clippy and API documentation checks. Investigate timing flakes across 5–8 runs. Measure performance before making claims. Inspect scripted screenshots and on-disk results for UI changes. Test portal calls on a private bus, including rejection of unauthorized callers. Stage packages only in temporary paths. Report any untested platform, dependency or real-device behavior.
