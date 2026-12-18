//! The audio worker thread: opens an output stream on demand, mixes queued
//! sounds into it, and closes it again after a short period of silence.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use crate::mixer::Mixer;
use crate::{Sound, cached};

/// A way of opening an output stream (PulseAudio here, a fake in tests).
pub(crate) trait Backend: Send + 'static {
    /// Opens a mono `f32` stream at [`crate::SAMPLE_RATE`]. Called on the worker thread.
    fn open(&mut self) -> Result<Box<dyn OutStream>, String>;
}

/// An open playback stream, used only from the worker thread. Dropping it
/// closes the stream and releases the connection.
pub(crate) trait OutStream {
    /// How many frames the server wants right now.
    fn writable_frames(&mut self) -> Result<usize, String>;
    /// Queues frames for playback.
    fn write(&mut self, frames: &[f32]) -> Result<(), String>;
    /// Waits for server events for at most `timeout`.
    fn wait(&mut self, timeout: Duration) -> Result<(), String>;
    /// Frames of trailing silence needed to push the last real samples out of
    /// the server-side buffer (roughly the buffer length).
    fn flush_frames(&self) -> usize;
}

/// Messages from [`crate::Sounds`] to the worker.
pub(crate) enum Command {
    Play { sound: Sound, gain: f32, requested: Instant },
}

/// How long a desktop "event sounds" reading stays valid.
const SYSTEM_PREF_TTL: Duration = Duration::from_secs(30);

/// State shared between the API handle and the worker thread.
#[derive(Default)]
pub(crate) struct Shared {
    /// App preference: sounds enabled.
    pub(crate) enabled: AtomicBool,
    /// App preference: volume as `f32` bits.
    pub(crate) volume_bits: AtomicU32,
    /// Follow the desktop "event sounds" preference.
    pub(crate) follow_system: AtomicBool,
    /// The desktop currently says event sounds are off.
    pub(crate) system_off: AtomicBool,
    /// Set when preferences changed and the desktop setting must be re-read.
    pub(crate) recheck_system: AtomicBool,
    /// Whether a stream is currently open.
    pub(crate) stream_open: AtomicBool,
    /// How many times a stream has been opened (diagnostics/tests).
    pub(crate) opens: AtomicUsize,
}

impl Shared {
    /// `false` when the desktop preference is known to disable event sounds.
    pub(crate) fn system_allows(&self) -> bool {
        !self.follow_system.load(Ordering::Relaxed) || !self.system_off.load(Ordering::Relaxed)
    }

    /// Reads the desktop preference now (blocking) and stores it.
    pub(crate) fn refresh_system_pref(&self) {
        let off = !crate::prefs::system_event_sounds_enabled();
        self.system_off.store(off, Ordering::Relaxed);
    }
}

/// Worker tuning knobs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct WorkerConfig {
    /// Close the stream after this long without sound.
    pub(crate) idle_timeout: Duration,
    /// After a failure to open, ignore play requests for this long.
    pub(crate) retry_after: Duration,
    /// Drop play requests that waited longer than this (a late sound is worse than none).
    pub(crate) max_lateness: Duration,
    /// Ignore a retrigger of the same sound within this window.
    pub(crate) retrigger_guard: Duration,
    /// Poll interval while a stream is open.
    pub(crate) poll: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            idle_timeout: Duration::from_secs(3),
            retry_after: Duration::from_secs(5),
            max_lateness: Duration::from_millis(400),
            retrigger_guard: Duration::from_millis(40),
            poll: Duration::from_millis(5),
        }
    }
}

static LOGGED_FAILURE: AtomicBool = AtomicBool::new(false);

fn log_failure(context: &str, err: &str) {
    if !LOGGED_FAILURE.swap(true, Ordering::Relaxed) {
        log::warn!("sound: {context}: {err}; interface sounds are disabled until audio becomes available");
    } else {
        log::debug!("sound: {context}: {err}");
    }
}

struct Queue {
    last_start: [Option<Instant>; Sound::ALL.len()],
}

impl Queue {
    fn enqueue(&mut self, mixer: &mut Mixer, cmd: Command, shared: &Shared, cfg: &WorkerConfig) {
        let Command::Play { sound, gain, requested } = cmd;
        if requested.elapsed() > cfg.max_lateness || !shared.system_allows() {
            return;
        }
        let slot = &mut self.last_start[sound as usize];
        if slot.is_some_and(|t| t.elapsed() < cfg.retrigger_guard) {
            return;
        }
        *slot = Some(Instant::now());
        mixer.add(cached(sound), gain);
    }
}

/// Worker thread body. Returns when every [`crate::Sounds`] handle is gone.
pub(crate) fn run(
    rx: Receiver<Command>,
    mut backend: Box<dyn Backend>,
    shared: Arc<Shared>,
    cfg: WorkerConfig,
) {
    let mut mixer = Mixer::new();
    let mut queue = Queue { last_start: [None; Sound::ALL.len()] };
    let mut last_failure: Option<Instant> = None;
    let mut buf: Vec<f32> = Vec::new();
    let mut system_checked: Option<Instant> = None;
    // Warm the desktop preference so the first sound does not pay for it.
    if shared.follow_system.load(Ordering::Relaxed) {
        shared.refresh_system_pref();
        system_checked = Some(Instant::now());
    }

    while let Ok(cmd) = rx.recv() {
        if last_failure.is_some_and(|t| t.elapsed() < cfg.retry_after) {
            continue;
        }
        // Keep the desktop preference fresh without polling: re-read it when
        // it is stale or the preferences changed, before touching the device.
        let stale = system_checked.is_none_or(|t| t.elapsed() > SYSTEM_PREF_TTL);
        if shared.follow_system.load(Ordering::Relaxed)
            && (stale || shared.recheck_system.swap(false, Ordering::Relaxed))
        {
            shared.refresh_system_pref();
            system_checked = Some(Instant::now());
        }
        if !shared.system_allows() {
            continue;
        }

        let mut stream = match backend.open() {
            Ok(s) => s,
            Err(e) => {
                log_failure("cannot open audio stream", &e);
                last_failure = Some(Instant::now());
                continue;
            }
        };
        last_failure = None;
        shared.stream_open.store(true, Ordering::Relaxed);
        shared.opens.fetch_add(1, Ordering::Relaxed);
        queue.enqueue(&mut mixer, cmd, &shared, &cfg);

        let mut last_sound = Instant::now();
        let mut flush_left = 0usize;
        let mut disconnected = false;
        loop {
            loop {
                match rx.try_recv() {
                    Ok(cmd) => queue.enqueue(&mut mixer, cmd, &shared, &cfg),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }

            let step = (|| -> Result<(), String> {
                let want = stream.writable_frames()?;
                if want == 0 {
                    return Ok(());
                }
                if mixer.is_active() {
                    buf.resize(want, 0.0);
                    mixer.mix(&mut buf);
                    stream.write(&buf)?;
                    last_sound = Instant::now();
                    flush_left = stream.flush_frames();
                } else if flush_left > 0 {
                    let k = want.min(flush_left);
                    buf.clear();
                    buf.resize(k, 0.0);
                    stream.write(&buf)?;
                    flush_left -= k;
                }
                Ok(())
            })();
            if let Err(e) = step {
                log_failure("audio stream error", &e);
                break;
            }

            let idle = !mixer.is_active() && flush_left == 0;
            if idle && (disconnected || last_sound.elapsed() >= cfg.idle_timeout) {
                break;
            }
            if let Err(e) = stream.wait(cfg.poll) {
                log_failure("audio stream error", &e);
                break;
            }
        }

        drop(stream);
        mixer.clear();
        shared.stream_open.store(false, Ordering::Relaxed);
        if disconnected {
            return;
        }
    }
}
