# Security policy

## Supported versions

Only the latest released version receives security fixes.

## Reporting a vulnerability

Please do not open a public issue. Use GitHub's private vulnerability reporting
(Security tab → "Report a vulnerability") on this repository. Include the version, steps to
reproduce and the impact. You should get an answer within a week.

## Scope notes

- Official release packages omit the experimental privileged helper and its polkit policy. The
  corresponding Authenticate action is unavailable in those builds. Source deployments of the
  helper require a full security review, including concurrent filesystem mutation races.
  The helper refuses to run as a setuid or setgid executable.
- The app stores no passwords itself; "Remember this password" uses the Secret Service
  (GNOME Keyring, KWallet, KeePassXC) when available.
- Installing Finder changes no system settings. Becoming the default file manager or the
  Open/Save portal is opt-in and reversible.
