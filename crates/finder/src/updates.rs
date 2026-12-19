//! Software Update: the app side of the `update` crate. All network, disk and process work runs
//! on worker threads; this module only keeps what the Software Update window shows and turns
//! worker messages into that state. Nothing here runs a timer after startup: there is one
//! delayed check per launch, and only when the user's setting and the 24 hour rule allow it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use update::notes::Block;
use update::{Channel, Checked, Dirs, Offer, Progress, Recovered, Updater};

use crate::browser::AppMsg;
use crate::prefs::Settings;

/// Timer id of the one delayed automatic check per launch.
pub const TIMER: u64 = u64::MAX - 41;
/// How long after startup the automatic check runs (never in the first frames).
pub const STARTUP_DELAY: Duration = Duration::from_secs(45);

/// Scripted test runs skip the automatic check, except in builds made for testing the update flow.
pub const STARTUP_CHECK_IN_SCRIPTS: bool = cfg!(feature = "update-mock");

/// The startup delay; test builds can shorten it with `MACSUITE_UPDATE_AUTO_DELAY_MS`.
pub fn startup_delay() -> Duration {
    #[cfg(feature = "update-mock")]
    if let Some(ms) = std::env::var("MACSUITE_UPDATE_AUTO_DELAY_MS").ok().and_then(|v| v.parse::<u64>().ok()) {
        return Duration::from_millis(ms);
    }
    STARTUP_DELAY
}

/// What a worker reports.
pub enum Msg {
    /// Startup housekeeping finished: an interrupted install repaired, the install channel
    /// known, and what Settings needs to show.
    Startup { recovered: Option<Recovered>, recovery_pending: bool, channel: Channel, last_checked: u64, revert: Option<String> },
    Checked { epoch: u64, auto: bool, announce: bool, last_checked: u64, result: update::Result<Checked> },
    Progress { epoch: u64, p: Progress },
    Installed { epoch: u64, result: update::Result<update::InstallReport>, revert: Option<String> },
    Reverted { epoch: u64, result: update::Result<std::path::PathBuf>, revert: Option<String> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Check,
    Install,
}

pub enum Model {
    /// Nothing to show.
    Idle,
    Checking,
    UpToDate { current: String, latest: Option<String> },
    Available { offer: Box<Offer>, notes: Vec<Block> },
    /// Downloading, verifying or installing `offer`.
    Working { offer: Box<Offer>, notes: Vec<Block>, progress: Option<Progress>, cancelling: bool },
    Installed { from: String, to: String, restart: std::path::PathBuf },
    Reverted { restart: std::path::PathBuf },
    Failed { error: update::Error, retry: Option<Retry>, offer: Option<(Box<Offer>, Vec<Block>)> },
}

pub struct Controller {
    pub model: Model,
    epoch: u64,
    cancel: Arc<AtomicBool>,
    pub channel: Option<Channel>,
    /// Unix seconds of the last answered check (0: never).
    pub last_checked: u64,
    /// Version "Revert to previous version" would restore.
    pub revert: Option<String>,
    /// A check is running (manual or automatic).
    pub busy: bool,
    waker: platform::Waker,
}

fn now() -> u64 {
    update::http::now_secs()
}

static CHANNEL: OnceLock<Channel> = OnceLock::new();

/// The install channel, detected once (it may run `pacman -Qo` and the like: worker threads only).
fn channel() -> &'static Channel {
    CHANNEL.get_or_init(|| update::channel::detect(&update::channel::Probe::from_env()))
}

fn updater() -> update::Result<Updater> {
    let dirs = Dirs::from_env().ok_or_else(|| update::Error::new(update::ErrorKind::Io, "Finder can’t find a folder to keep updates in.", "no HOME"))?;
    Updater::new(update::config::Config::production(), dirs, env!("CARGO_PKG_VERSION"), channel().clone()).ok_or_else(|| update::Error::new(update::ErrorKind::Unsupported, "This build of Finder has no usable version number.", "bad CARGO_PKG_VERSION"))
}

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) {
    if let Err(e) = std::thread::Builder::new().name(name.into()).spawn(f) {
        log::error!("cannot start {name}: {e}");
    }
}

impl Controller {
    pub fn new(waker: platform::Waker) -> Controller {
        Controller { model: Model::Idle, epoch: 0, cancel: Arc::new(AtomicBool::new(false)), channel: None, last_checked: 0, revert: None, busy: false, waker }
    }

    /// At launch: repair an interrupted install, note the first run (which starts the 24 hour
    /// grace period before any automatic check) and learn what Settings shows. Reads and writes
    /// a few small local files; contacts nothing.
    pub fn startup(&self) {
        let waker = self.waker.clone();
        spawn("update-startup", move || {
            let up = updater().ok();
            let recovered = up.as_ref().and_then(|u| u.recover());
            let recovery_pending = up.as_ref().is_some_and(|u| {
                use update::journal::{Journal, JState};
                Journal::load(&u.dirs.data).is_some_and(|j| matches!(j.state, JState::Running | JState::Committed))
            });
            if let Some(u) = &up {
                u.update_state(|s| {
                    s.note_first_run(now());
                });
            }
            let last_checked = up.as_ref().map(|u| u.state().last_checked).unwrap_or(0);
            let revert = up.as_ref().and_then(|u| u.revert_target());
            if recovered.is_some() || recovery_pending {
                // Let the first windows open before telling the user about the repair.
                std::thread::sleep(Duration::from_millis(1500));
            }
            waker.send(AppMsg::Update(Msg::Startup { recovered, recovery_pending, channel: channel().clone(), last_checked, revert }));
        });
    }

    /// The delayed startup check: only when enabled, due, and not rate limited. Silent unless it
    /// finds an update the user has not skipped or postponed.
    pub fn auto_check(&mut self, settings: &Settings) {
        if !settings.updates.auto_check || self.busy || !matches!(self.model, Model::Idle) {
            return;
        }
        self.run_check(settings.updates.include_prereleases, true);
    }

    /// Check for Updates… (Finder menu, palette, Settings ▸ Check Now): always asks the server,
    /// shows the window, ignores "skipped" and "remind me later".
    pub fn manual_check(&mut self, settings: &Settings) {
        if self.busy || matches!(self.model, Model::Working { .. } | Model::Installed { .. } | Model::Reverted { .. }) {
            return;
        }
        self.model = Model::Checking;
        self.run_check(settings.updates.include_prereleases, false);
    }

    fn run_check(&mut self, include_pre: bool, auto: bool) {
        self.epoch += 1;
        self.busy = true;
        let (epoch, waker) = (self.epoch, self.waker.clone());
        spawn("update-check", move || {
            let (result, announce, last_checked);
            match updater() {
                Err(e) => {
                    result = Err(e);
                    announce = false;
                    last_checked = 0;
                }
                Ok(up) => {
                    let t = now();
                    let due = !auto || up.state().auto_check_due(true, t);
                    if !due {
                        waker.send(AppMsg::Update(Msg::Checked { epoch, auto, announce: false, last_checked: up.state().last_checked, result: Ok(Checked::UpToDate { latest: None }) }));
                        return;
                    }
                    result = up.check(include_pre, t);
                    let st = up.state();
                    last_checked = st.last_checked;
                    announce = !auto || matches!(&result, Ok(Checked::Available(o)) if st.should_announce(&o.release.version, t));
                }
            }
            waker.send(AppMsg::Update(Msg::Checked { epoch, auto, announce, last_checked, result }));
        });
    }

    /// Install Update: download, verify, install, on one worker. Cancel works until installing.
    pub fn install(&mut self) {
        let (offer, notes) = match std::mem::replace(&mut self.model, Model::Idle) {
            Model::Available { offer, notes } | Model::Failed { offer: Some((offer, notes)), .. } => (offer, notes),
            other => {
                self.model = other;
                return;
            }
        };
        self.epoch += 1;
        self.cancel = Arc::new(AtomicBool::new(false));
        let (epoch, waker, cancel, o) = (self.epoch, self.waker.clone(), self.cancel.clone(), offer.clone());
        self.model = Model::Working { offer, notes, progress: None, cancelling: false };
        spawn("update-install", move || {
            let report = (|| {
                let up = updater()?;
                let w = waker.clone();
                let mut progress = move |p: Progress| w.send(AppMsg::Update(Msg::Progress { epoch, p }));
                let verified = up.download(&o, &cancel, &mut progress)?;
                // Past this point the install runs to completion or rolls itself back.
                up.install(&o, &verified, &update::install::NoHooks, &mut progress, &cancel)
            })();
            let revert = updater().ok().and_then(|u| u.revert_target());
            waker.send(AppMsg::Update(Msg::Installed { epoch, result: report, revert }));
        });
    }

    pub fn cancel(&mut self) {
        if let Model::Working { offer, cancelling, progress, .. } = &mut self.model
            && !offer.release.tag.is_empty()
            && progress.is_none_or(|p| p.phase != update::Phase::Installing)
        {
            *cancelling = true;
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Go back to the previous version (Settings ▸ Revert).
    pub fn revert(&mut self) {
        if self.busy || self.revert.is_none() || matches!(self.model, Model::Working { .. } | Model::Installed { .. } | Model::Reverted { .. }) {
            return;
        }
        self.epoch += 1;
        let (epoch, waker) = (self.epoch, self.waker.clone());
        self.model = Model::Working { offer: Box::new(placeholder_offer()), notes: vec![], progress: None, cancelling: false };
        spawn("update-revert", move || {
            let result = updater().and_then(|u| u.revert());
            let revert = updater().ok().and_then(|u| u.revert_target());
            waker.send(AppMsg::Update(Msg::Reverted { epoch, result, revert }));
        });
    }

    pub fn skip_version(&mut self) {
        if let Model::Available { offer, .. } = &self.model {
            let v = offer.release.version.clone();
            spawn("update-state", move || {
                if let Ok(u) = updater() {
                    u.update_state(|s| s.skip(&v));
                }
            });
        }
        self.model = Model::Idle;
    }

    pub fn remind_later(&mut self) {
        spawn("update-state", || {
            if let Ok(u) = updater() {
                u.update_state(|s| s.remind_later(now()));
            }
        });
        self.model = Model::Idle;
    }

    /// Back to nothing (window closed). A running download keeps its own generation and is
    /// cancelled.
    pub fn dismiss(&mut self) {
        if matches!(self.model, Model::Working { .. }) {
            // Closing during a download cancels it; an install already running finishes and
            // shows its result again when it is done.
            self.cancel();
            return;
        }
        if matches!(self.model, Model::Installed { .. } | Model::Reverted { .. }) {
            // The on-disk executable changed; preserve the restart action until this process exits.
            return;
        }
        if matches!(self.model, Model::Checking) {
            self.epoch += 1;
            self.busy = false;
        }
        self.model = Model::Idle;
    }

    pub fn retry(&mut self, settings: &Settings) {
        let retry = match &self.model {
            Model::Failed { retry, .. } => *retry,
            _ => None,
        };
        match retry {
            Some(Retry::Check) => self.manual_check(settings),
            Some(Retry::Install) => self.install(),
            None => {}
        }
    }

    /// Handle a worker message. Returns true when the Software Update window should be shown
    /// (or raised) and false when nothing visible changed hands; `redraw` says the window needs
    /// repainting if it is open.
    pub fn handle(&mut self, msg: Msg) -> Handled {
        match msg {
            Msg::Startup { recovered, recovery_pending, channel, last_checked, revert } => {
                self.channel = Some(channel);
                self.last_checked = last_checked;
                self.revert = revert;
                let notice = if recovery_pending {
                    Some(("An update needs to be recovered.".into(), "Finder couldn’t finish recovering an interrupted update. The previous version is retained where possible. Restart Finder to try recovery again.".into()))
                } else {
                    recovered.map(|r| recovered_text(&r))
                };
                Handled { show: false, notice }
            }
            Msg::Progress { epoch, p } => {
                if epoch == self.epoch
                    && let Model::Working { progress, .. } = &mut self.model
                {
                    *progress = Some(p);
                }
                Handled::default()
            }
            Msg::Checked { epoch, auto, announce, last_checked, result } => {
                if epoch != self.epoch {
                    return Handled::default();
                }
                self.busy = false;
                if last_checked != 0 {
                    self.last_checked = last_checked;
                }
                match result {
                    Ok(Checked::Available(offer)) => {
                        if auto && !announce {
                            return Handled::default();
                        }
                        let notes = update::notes::parse(&offer.release.notes);
                        self.model = Model::Available { offer, notes };
                        Handled { show: true, notice: None }
                    }
                    Ok(Checked::UpToDate { latest }) => {
                        if auto {
                            return Handled::default();
                        }
                        self.model = Model::UpToDate { current: env!("CARGO_PKG_VERSION").to_string(), latest };
                        Handled { show: true, notice: None }
                    }
                    Err(error) => {
                        log::info!("update check: {error}");
                        if auto {
                            return Handled::default();
                        }
                        self.model = Model::Failed { retry: error.retryable().then_some(Retry::Check), error, offer: None };
                        Handled { show: true, notice: None }
                    }
                }
            }
            Msg::Installed { epoch, result, revert } => {
                if epoch != self.epoch {
                    return Handled::default();
                }
                self.revert = revert;
                let (offer, notes) = match std::mem::replace(&mut self.model, Model::Idle) {
                    Model::Working { offer, notes, .. } => (offer, notes),
                    other => {
                        self.model = other;
                        return Handled::default();
                    }
                };
                match result {
                    Ok(r) => self.model = Model::Installed { from: r.from, to: r.to, restart: r.restart_exe },
                    Err(e) if e.is_cancelled() => self.model = Model::Available { offer, notes },
                    Err(error) => self.model = Model::Failed { retry: error.retryable().then_some(Retry::Install), error, offer: Some((offer, notes)) },
                }
                Handled { show: !matches!(self.model, Model::Idle), notice: None }
            }
            Msg::Reverted { epoch, result, revert } => {
                if epoch != self.epoch {
                    return Handled::default();
                }
                self.revert = revert;
                match result {
                    Ok(restart) => self.model = Model::Reverted { restart },
                    Err(error) => self.model = Model::Failed { retry: None, error, offer: None },
                }
                Handled { show: true, notice: None }
            }
        }
    }
}

#[derive(Default)]
pub struct Handled {
    pub show: bool,
    /// Something to tell the user outside the window (an interrupted update was repaired).
    pub notice: Option<(String, String)>,
}

fn recovered_text(r: &Recovered) -> (String, String) {
    match r {
        Recovered::RolledBack { to, .. } => ("An update was interrupted.".into(), format!("Finder {to} wasn’t finished installing, so your previous version was restored. You can try the update again from Finder ▸ Check for Updates…")),
        Recovered::Completed { to, .. } => ("An update was completed.".into(), format!("Finder {to} had finished installing when Finder last quit.")),
    }
}

/// An offer with nothing in it, for the "reverting" progress state.
fn placeholder_offer() -> Offer {
    let rel = update::Release { tag: String::new(), version: "0.0.0".into(), title: String::new(), notes: String::new(), prerelease: false, page: String::new(), published: None, assets: vec![] };
    Offer { current: env!("CARGO_PKG_VERSION").into(), channel: Channel::Unknown { reason: String::new() }, plan: None, action: update::Action::Manual(update::Instructions { text: String::new(), command: None, page: String::new() }), release: rel }
}

/// "Last checked: Today at 14:03" style text for Settings.
pub fn last_checked_text(last: u64, now_secs: u64) -> String {
    if last == 0 {
        return "Last checked: never".into();
    }
    let ago = now_secs.saturating_sub(last);
    let when = match ago {
        0..=59 => "just now".to_string(),
        60..=3599 => {
            let m = ago / 60;
            format!("{m} minute{} ago", if m == 1 { "" } else { "s" })
        }
        3600..=86_399 => {
            let h = ago / 3600;
            format!("{h} hour{} ago", if h == 1 { "" } else { "s" })
        }
        _ => {
            let d = ago / 86_400;
            format!("{d} day{} ago", if d == 1 { "" } else { "s" })
        }
    };
    format!("Last checked: {when}")
}

/// Start the new executable and let this process quit: the new one waits for this process to
/// exit (so the single-instance name is free), then restores the saved session. Returns an
/// error text when the program could not be started (the caller keeps running).
pub fn spawn_restart(exe: &std::path::Path) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(exe);
    cmd.env(crate::RESTART_ENV, std::process::id().to_string()).stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).process_group(0);
    // Scripted test runs and other one-off modes must not carry over.
    cmd.env_remove("MACSUITE_SCRIPT");
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}

/// In the new process: wait (a few seconds at most) until the process that asked for the restart
/// has exited.
pub fn wait_for_restart_parent() {
    let Some(pid) = std::env::var(crate::RESTART_ENV).ok().and_then(|v| v.parse::<i32>().ok()) else { return };
    unsafe { std::env::remove_var(crate::RESTART_ENV) };
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        // kill(pid, 0): the process still exists (or ESRCH once it is gone).
        let alive = unsafe { libc::kill(pid, 0) } == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
        if !alive {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_checked_wording() {
        assert_eq!(last_checked_text(0, 1000), "Last checked: never");
        assert_eq!(last_checked_text(1000, 1010), "Last checked: just now");
        assert_eq!(last_checked_text(1000, 1000 + 61), "Last checked: 1 minute ago");
        assert_eq!(last_checked_text(1000, 1000 + 7200), "Last checked: 2 hours ago");
        assert_eq!(last_checked_text(1000, 1000 + 3 * 86_400), "Last checked: 3 days ago");
    }

    #[test]
    fn recovery_notices_are_sentences() {
        let (t, m) = recovered_text(&Recovered::RolledBack { from: "0.1.0".into(), to: "0.2.0".into() });
        assert!(t.ends_with('.') && m.contains("previous version was restored"));
    }
}
