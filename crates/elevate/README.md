# elevate

Backend for a single authenticated file operation. Official release packages omit the helper and
policy. Deploying the helper from source requires an opt-in polkit integration and a full security
review of its privileged filesystem operations, including concurrent mutation races.
Never install the helper setuid or setgid. No policy is installed or activated by the tests.

## Application API

* Call `available()` on a worker to check the installation. The client looks for trusted system
  executables and ignores runtime path overrides. The helper location is fixed at build time.
* Construct a `Request::new(Op::…)` with absolute paths. `prepare` checks syntax and protected
  locations without following links. The helper validates independently.
* `run(request, on_progress, on_done)` starts a worker. Forward its progress and completion to the
  event loop. Keep its `RunHandle` to request cancellation. Worker creation failure immediately
  calls the completion callback. `run_blocking` is for worker threads with a fresh handle.
* On success, `Completed.created` lists created paths in order. On failure, use the typed
  `ErrorCode`, the display-ready `message` and optional technical `detail`. A cancelled request
  differs from denied authorization. Refresh affected folders even after failure. Batches and
  recursive removal can partially complete. Delete is permanent and requires separate confirmation.
* The helper sends a version handshake before reading one newline-terminated JSON request.
  `protocol` defines the wire format, including a lossless representation of non-UTF-8 paths.

## Boundaries

Copies support regular files, directories and links. Only ordinary permissions and best-effort
user attributes and timestamps travel with copies. The destination folder supplies ownership.
Moves and renames require atomic no-replace support on one filesystem. The helper refuses to
emulate cross-volume moves with a recursive delete. Other operations include mkdir, chmod
(without setuid or setgid), chown and deletion. Directory traversal refuses symbolic links
and requires a verifiable mount boundary for recursion. Cleanup after failure is best effort.
Concurrent changes by other writers are possible. The helper provides no snapshot or rollback.

## Verification

Run `cargo test -p elevate` as an ordinary user with temporary HOME and XDG directories.
Tests use temporary files, unprivileged subprocesses and a private protocol stand-in.
They do not invoke pkexec, mount devices or change desktop configuration. Root execution,
real authentication agents, multi-user races and physical mount boundaries remain unverified.

## Distribution files (`dist/`)

`dist/dev.macsuite.Finder.policy` defines the polkit action `dev.macsuite.Finder.modify-system-files`
(`auth_admin` for all session types, requiring fresh administrator authorization for each request) with
`org.freedesktop.policykit.exec.path` = `/usr/lib/macsuite-finder/macsuite-finder-helper` and the
message “Finder wants to make changes to files owned by another user.” It validates
against polkit's DTD (`tests/policy.rs` runs `xmllint --dtdvalid` when available and checks that
the action id and path match `POLKIT_ACTION` / `DEFAULT_HELPER_PATH`). Nothing installs it.

For a reviewed, explicitly opt-in deployment from source, the intended installation is:

| file | path | owner / mode |
|------|------|--------------|
| `target/release/macsuite-finder-helper` | `/usr/lib/macsuite-finder/macsuite-finder-helper` | `root:root`, `0755` (never setuid/setgid; every parent directory root-owned and not group/world-writable, which `available()` checks) |
| `dist/dev.macsuite.Finder.policy` | `/usr/share/polkit-1/actions/dev.macsuite.Finder.policy` | `root:root`, `0644` |

A distribution that uses `/usr/libexec` builds with
`MACSUITE_FINDER_HELPER_PATH=/usr/libexec/macsuite-finder/macsuite-finder-helper` and edits the
policy's `exec.path` to match. `pkexec` must be one of `/usr/bin`, `/usr/local/bin` or `/bin`
(polkit's package).
