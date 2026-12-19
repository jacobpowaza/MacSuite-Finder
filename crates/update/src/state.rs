//! What the updater remembers between runs: when it last checked, the ETag of the last answer,
//! the skipped version and "Remind Me Later". Stored as JSON (mode 0600) in the app's state
//! directory; unknown or missing keys fall back to defaults so older files keep loading.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::release::Release;

pub const AUTO_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// How long "Remind Me Later" stays quiet.
pub const REMIND_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Unix seconds of the first run that wrote this file. Automatic checks start 24 hours later,
    /// so nothing is contacted before the user has had the chance to see the setting.
    pub first_run: u64,
    /// Unix seconds of the last check that got an answer (shown as "Last checked").
    pub last_checked: u64,
    /// Unix seconds of the last attempt, successful or not (the 24-hour limit counts from here).
    pub last_attempt: u64,
    /// Version offered by the last check (the cached answer for a 304).
    pub cached: Option<Release>,
    /// ETag of the last answer, for the request kind named by `etag_key`.
    pub etag: Option<String>,
    pub etag_key: String,
    /// Version the user chose "Skip This Version" for.
    pub skipped: Option<String>,
    /// Do not announce an update again before this time (Remind Me Later).
    pub remind_after: u64,
    /// No requests before this time (GitHub rate limit).
    pub backoff_until: u64,
}

impl State {
    pub fn path(dir: &Path) -> PathBuf {
        dir.join("update.json")
    }

    pub fn load(dir: &Path) -> State {
        std::fs::read(State::path(dir)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        crate::fsutil::write_atomic(&State::path(dir), &data, 0o600)
    }

    /// Record the first run. Returns true when this call set it.
    pub fn note_first_run(&mut self, now: u64) -> bool {
        if self.first_run == 0 {
            self.first_run = now;
            true
        } else {
            false
        }
    }

    /// Whether an automatic check should run now: the setting is on, the first-run grace period
    /// has passed, 24 hours have passed since the last check, and no rate-limit back-off applies.
    pub fn auto_check_due(&self, enabled: bool, now: u64) -> bool {
        enabled && self.first_run != 0 && now >= self.first_run.saturating_add(AUTO_INTERVAL_SECS) && now >= self.last_attempt.saturating_add(AUTO_INTERVAL_SECS) && now >= self.backoff_until
    }

    /// An update found by an automatic check is announced unless the user skipped that version
    /// or asked to be reminded later.
    pub fn should_announce(&self, version: &str, now: u64) -> bool {
        self.skipped.as_deref() != Some(version) && now >= self.remind_after
    }

    pub fn skip(&mut self, version: &str) {
        self.skipped = Some(version.to_string());
    }

    pub fn remind_later(&mut self, now: u64) {
        self.remind_after = now + REMIND_SECS;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = AUTO_INTERVAL_SECS;

    #[test]
    fn first_run_sends_nothing_and_checks_start_a_day_later() {
        let mut s = State::default();
        assert!(!s.auto_check_due(true, 1_000_000), "no first_run recorded: not due");
        assert!(s.note_first_run(1_000_000));
        assert!(!s.note_first_run(2_000_000), "recorded once");
        assert!(!s.auto_check_due(true, 1_000_000 + 60));
        assert!(!s.auto_check_due(true, 1_000_000 + DAY - 1));
        assert!(s.auto_check_due(true, 1_000_000 + DAY));
        assert!(!s.auto_check_due(false, 1_000_000 + DAY), "the setting wins");
    }

    #[test]
    fn at_most_once_per_day_and_backoff() {
        let mut s = State { first_run: 1, ..Default::default() };
        let t = 10 * DAY;
        assert!(s.auto_check_due(true, t));
        s.last_attempt = t;
        assert!(!s.auto_check_due(true, t + DAY - 1));
        assert!(s.auto_check_due(true, t + DAY));
        s.backoff_until = t + 3 * DAY;
        assert!(!s.auto_check_due(true, t + 2 * DAY));
        assert!(s.auto_check_due(true, t + 3 * DAY));
    }

    #[test]
    fn skip_and_remind() {
        let mut s = State::default();
        assert!(s.should_announce("0.2.0", 100));
        s.skip("0.2.0");
        assert!(!s.should_announce("0.2.0", 100));
        assert!(s.should_announce("0.2.1", 100), "a newer version is announced again");
        s.remind_later(100);
        assert!(!s.should_announce("0.2.1", 100 + REMIND_SECS - 1));
        assert!(s.should_announce("0.2.1", 100 + REMIND_SECS));
    }

    #[test]
    fn old_or_partial_files_load_with_defaults() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(State::path(dir.path()), br#"{"first_run": 5, "future_key": true}"#).unwrap();
        let s = State::load(dir.path());
        assert_eq!(s.first_run, 5);
        assert_eq!(s.skipped, None);
        std::fs::write(State::path(dir.path()), b"not json").unwrap();
        assert_eq!(State::load(dir.path()), State::default());
    }

    #[test]
    fn save_roundtrip_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let mut s = State::default();
        s.note_first_run(42);
        s.skip("1.0.0");
        s.save(dir.path()).unwrap();
        assert_eq!(State::load(dir.path()), s);
        assert_eq!(std::fs::metadata(State::path(dir.path())).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
