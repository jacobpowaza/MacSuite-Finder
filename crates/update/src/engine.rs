//! The pieces put together: check for a release, download and verify it, install it, revert it.
//! Everything here blocks; the app runs it on worker threads and shows [`Progress`] messages.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use crate::channel::{self, Channel, Instructions};
use crate::config::Config;
use crate::download::{self, Progress, Verified};
use crate::error::{Error, ErrorKind, Result};
use crate::http::{ApiReply, Client};
use crate::install::{self, Hooks, InstallReport, Recovered};
use crate::release::{self, Asset, FilePlan, Release};
use crate::state::State;
use crate::version::Version;

/// Where the updater keeps its files.
#[derive(Clone, Debug)]
pub struct Dirs {
    /// `$XDG_STATE_HOME/macsuite-finder`: `update.json` (when it last checked, skipped version).
    pub state: PathBuf,
    /// `$XDG_CACHE_HOME/macsuite-finder/update`: downloads (private, safe to delete).
    pub cache: PathBuf,
    /// `$XDG_DATA_HOME/macsuite-finder-update`: the install journal and the backup of the previous
    /// version.
    pub data: PathBuf,
}

fn base(var: &str, fallback: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| std::env::var_os("HOME").map(PathBuf::from).filter(|p| p.is_absolute()).map(|h| h.join(fallback)))
}

impl Dirs {
    pub fn from_env() -> Option<Dirs> {
        Some(Dirs { state: base("XDG_STATE_HOME", ".local/state")?.join("macsuite-finder"), cache: base("XDG_CACHE_HOME", ".cache")?.join("macsuite-finder/update"), data: base("XDG_DATA_HOME", ".local/share")?.join("macsuite-finder-update") })
    }

    pub fn under(root: &Path) -> Dirs {
        Dirs { state: root.join("state"), cache: root.join("cache"), data: root.join("data") }
    }
}

/// What to do about an available release.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Finder can download and install this asset itself.
    Install { asset: Asset },
    /// It can’t: show these instructions.
    Manual(Instructions),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub release: Release,
    pub current: String,
    pub channel: Channel,
    pub plan: Option<FilePlan>,
    pub action: Action,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Checked {
    UpToDate {
        /// The newest version the server offered (equal to or older than the installed one).
        latest: Option<String>,
    },
    Available(Box<Offer>),
}

pub struct Updater {
    pub cfg: Arc<Config>,
    pub dirs: Dirs,
    pub current: Version,
    pub channel: Channel,
}

impl Updater {
    pub fn new(cfg: Config, dirs: Dirs, current: &str, channel: Channel) -> Option<Updater> {
        Some(Updater { cfg: Arc::new(cfg), dirs, current: Version::parse(current)?, channel })
    }

    fn client(&self) -> Result<Client> {
        Client::new(self.cfg.clone())
    }

    /// Ask GitHub for the newest acceptable release. Conditional on the stored ETag, so an
    /// unchanged answer costs no rate limit; records the time in the state file. `now` is Unix
    /// seconds.
    pub fn check(&self, include_prereleases: bool, now: u64) -> Result<Checked> {
        let mut state = State::load(&self.dirs.state);
        if state.backoff_until > now {
            let mut e = Error::new(ErrorKind::RateLimited, "GitHub is limiting how often Finder may check for updates. Try again later.", format!("backing off until {}", state.backoff_until));
            e.retry_at = Some(state.backoff_until);
            return Err(e);
        }
        state.last_attempt = now;
        let result = self.check_inner(&mut state, include_prereleases, now);
        match &result {
            Ok(_) => state.last_checked = now,
            Err(e) if e.kind == ErrorKind::RateLimited => state.backoff_until = e.retry_at.unwrap_or(now + 3600),
            Err(_) => {}
        }
        if let Err(e) = state.save(&self.dirs.state) {
            log::warn!("saving update state: {e}");
        }
        result
    }

    fn check_inner(&self, state: &mut State, include_pre: bool, now: u64) -> Result<Checked> {
        let client = self.client()?;
        let path = if include_pre { format!("/repos/{}/releases?per_page=30", self.cfg.repo) } else { format!("/repos/{}/releases/latest", self.cfg.repo) };
        let key = format!("{path}|{}", include_pre);
        let etag = if state.etag_key == key { state.etag.clone() } else { None };
        let release = match client.api_get(&path, etag.as_deref(), now) {
            Ok(ApiReply::Ok { body, etag }) => {
                let rel = if include_pre { release::parse_list(&self.cfg, &body, true)? } else { release::parse_latest(&self.cfg, &body, false)? };
                state.cached = rel.clone();
                state.etag = etag;
                state.etag_key = key;
                rel
            }
            Ok(ApiReply::NotModified) => state.cached.clone(),
            Err(e) if e.kind == ErrorKind::NotFound => {
                state.cached = None;
                state.etag = None;
                None
            }
            Err(e) => return Err(e),
        };
        let Some(rel) = release else { return Ok(Checked::UpToDate { latest: None }) };
        if rel.semver() <= self.current {
            return Ok(Checked::UpToDate { latest: Some(rel.version) });
        }
        Ok(Checked::Available(Box::new(self.offer(rel)?)))
    }

    /// Decide what to do about `rel` on this installation. A release that this installation would
    /// install itself but that lacks `SHA256SUMS` or its signature is an error: it cannot be
    /// verified, so it is not offered.
    pub fn offer(&self, rel: Release) -> Result<Offer> {
        let arch = release::arch();
        let plan = FilePlan::for_release(&self.cfg, &rel, arch);
        let manual = |plan: Option<&FilePlan>| Action::Manual(channel::instructions(&self.channel, &rel, plan));
        let (plan, action) = match (&self.channel, plan) {
            (Channel::AppImage { .. }, Ok(p)) => match p.appimage.clone() {
                Some(asset) => (Some(p), Action::Install { asset }),
                None => (Some(p.clone()), manual(Some(&p))),
            },
            (Channel::UserTarball(_), Ok(p)) => match p.tarball.clone() {
                Some(asset) => (Some(p), Action::Install { asset }),
                None => (Some(p.clone()), manual(Some(&p))),
            },
            (_, Ok(p)) => (Some(p.clone()), manual(Some(&p))),
            (c, Err(e)) if c.can_self_update() => return Err(e),
            (_, Err(_)) => (None, manual(None)),
        };
        Ok(Offer { current: self.current.to_string(), channel: self.channel.clone(), plan, action, release: rel })
    }

    /// Download and verify the offered file.
    pub fn download(&self, offer: &Offer, cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<Verified> {
        let (Action::Install { asset }, Some(plan)) = (&offer.action, &offer.plan) else {
            return Err(Error::new(ErrorKind::Unsupported, "This installation can’t be updated by Finder itself.", "no install action"));
        };
        if offer.release.semver() <= self.current {
            return Err(Error::new(ErrorKind::Downgrade, "This update is not newer than the version you have, so it was not downloaded.", format!("{} <= {}", offer.release.version, self.current)));
        }
        let client = self.client()?;
        download::prune_cache(&self.dirs.cache, &[offer.release.version.as_str()]);
        download::fetch(&client, &self.cfg, plan, asset, &self.dirs.cache, &offer.release.version, cancel, progress)
    }

    pub fn install(&self, offer: &Offer, v: &Verified, hooks: &dyn Hooks, progress: &mut dyn FnMut(Progress), cancel: &AtomicBool) -> Result<InstallReport> {
        let (from, to) = (self.current.to_string(), offer.release.version.clone());
        let report = match &self.channel {
            Channel::AppImage { path } => install::install_appimage(&self.dirs.data, hooks, v, path, &from, &to, progress)?,
            Channel::UserTarball(t) => install::install_tarball(&self.dirs.data, &self.dirs.cache, hooks, v, t, &from, &to, progress, cancel)?,
            _ => return Err(Error::new(ErrorKind::Unsupported, "This installation can’t be updated by Finder itself.", self.channel.label())),
        };
        let _ = std::fs::remove_dir_all(self.dirs.cache.join(&offer.release.version));
        Ok(report)
    }

    /// The version a revert would go back to, when there is one.
    pub fn revert_target(&self) -> Option<String> {
        install::revert_target(&self.dirs.data, &self.channel, &self.current.to_string())
    }

    /// Go back to the previous version. Returns the executable to restart.
    pub fn revert(&self) -> Result<PathBuf> {
        match &self.channel {
            Channel::AppImage { path } => install::revert_appimage(&self.dirs.data, path).map(|()| path.clone()),
            Channel::UserTarball(t) => install::revert_tarball(&self.dirs.data).map(|()| t.exe.clone()),
            _ => Err(Error::new(ErrorKind::Unsupported, "This installation can’t be reverted by Finder itself.", self.channel.label())),
        }
    }

    /// Repair an interrupted install (call at startup, on a worker thread).
    pub fn recover(&self) -> Option<Recovered> {
        install::recover(&self.dirs.data, &self.dirs.cache)
    }

    pub fn state(&self) -> State {
        State::load(&self.dirs.state)
    }

    pub fn update_state(&self, f: impl FnOnce(&mut State)) {
        let mut s = State::load(&self.dirs.state);
        f(&mut s);
        if let Err(e) = s.save(&self.dirs.state) {
            log::warn!("saving update state: {e}");
        }
    }
}

#[cfg(test)]
mod tests;
