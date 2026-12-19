//! The install journal. Every install writes its intent and each completed step to
//! `<data>/journal.json` (atomically, fsynced) *before* it changes anything that matters, so that
//! a crash, power loss or failed step can always be undone or finished by [`crate::install::recover`]
//! on the next start. Only one transaction exists at a time; a lock file stops two Finder
//! processes from updating at once.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::fsutil;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    AppImage,
    Tarball,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JState {
    /// Changes may be half done: undo them.
    Running,
    /// The new version is in place: only bookkeeping is left.
    Committed,
    Done,
    RolledBack,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    pub id: String,
    pub kind: Kind,
    pub from: String,
    pub to: String,
    pub state: JState,
    /// The AppImage path, or the install's executable.
    pub target: PathBuf,
    /// AppImage: the staged new file and the temporary link to the old file.
    /// Hex SHA-256 the new file must have.
    pub digest: Option<String>,
    pub staged: Option<PathBuf>,
    pub prev_tmp: Option<PathBuf>,
    /// Tarball: where the backup lives (only set once it is complete) and the staging directory.
    pub backup: Option<PathBuf>,
    pub stage_dir: Option<PathBuf>,
    /// Completed steps, for diagnosis.
    pub steps: Vec<String>,
}

impl Journal {
    pub fn path(data: &Path) -> PathBuf {
        data.join("journal.json")
    }

    pub fn begin(data: &Path, kind: Kind, from: &str, to: &str, target: &Path) -> Result<Journal> {
        if Self::load(data).is_some_and(|j| matches!(j.state, JState::Running | JState::Committed)) {
            return Err(Error::new(crate::error::ErrorKind::Install, "An interrupted update must be recovered before installing another version. Restart Finder to try recovery again.", "unfinished update journal"));
        }
        let j = Journal { id: fsutil::unique(), kind, from: from.into(), to: to.into(), state: JState::Running, target: target.to_path_buf(), digest: None, staged: None, prev_tmp: None, backup: None, stage_dir: None, steps: vec![] };
        j.save(data)?;
        Ok(j)
    }

    pub fn load(data: &Path) -> Option<Journal> {
        serde_json::from_slice(&std::fs::read(Journal::path(data)).ok()?).ok()
    }

    pub fn save(&self, data: &Path) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        fsutil::write_atomic(&Journal::path(data), &bytes, 0o600).map_err(|e| Error::io("The update’s progress can’t be recorded", &e))
    }

    pub fn step(&mut self, data: &Path, name: &str) -> Result<()> {
        self.steps.push(name.to_string());
        self.save(data)
    }

    pub fn finish(&mut self, data: &Path, state: JState) -> Result<()> {
        self.state = state;
        self.save(data)
    }
}

/// An exclusive advisory lock held while a transaction runs.
pub struct Lock(std::fs::File);

impl Lock {
    pub fn acquire(data: &Path) -> Result<Lock> {
        use std::os::fd::AsRawFd;
        fsutil::create_private_dir(data).map_err(|e| Error::io("The update can’t be prepared", &e))?;
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(data.join("lock")).map_err(|e| Error::io("The update can’t be prepared", &e))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(Error::new(crate::error::ErrorKind::Install, "Another update is already in progress.", "update lock is held"));
        }
        Ok(Lock(f))
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        use std::os::fd::AsRawFd;
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_steps() {
        let dir = tempfile::tempdir().unwrap();
        let mut j = Journal::begin(dir.path(), Kind::AppImage, "0.1.0", "0.2.0", Path::new("/x/F.AppImage")).unwrap();
        j.step(dir.path(), "staged").unwrap();
        j.finish(dir.path(), JState::Committed).unwrap();
        let back = Journal::load(dir.path()).unwrap();
        assert_eq!(back, j);
        assert_eq!(back.steps, ["staged"]);
        assert_eq!(back.state, JState::Committed);
    }

    #[test]
    fn corrupt_journal_is_ignored_not_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(Journal::path(dir.path()), b"{ truncated").unwrap();
        assert!(Journal::load(dir.path()).is_none());
    }

    #[test]
    fn lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let a = Lock::acquire(dir.path()).unwrap();
        assert!(Lock::acquire(dir.path()).is_err());
        drop(a);
        assert!(Lock::acquire(dir.path()).is_ok());
    }
}
