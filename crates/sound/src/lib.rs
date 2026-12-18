//! Synthesized interface sounds for MacSuite Finder and a low-latency player.
//!
//! Every sound is generated from scratch at runtime (filtered noise, grains,
//! additive and FM tones) — no recordings are used — deterministically, at
//! 48 kHz mono `f32`, shorter than 700 ms, mastered to a peak of −6 dBFS and
//! a modest short-term loudness.
//!
//! [`Sounds`] plays them through PulseAudio (or PipeWire's pulse server) on a
//! dedicated thread; [`Sounds::play`] never blocks. See the README for details.

mod dsp;
mod mixer;
mod player;
mod prefs;
mod pulse;
mod synth;
mod wav;

use std::sync::atomic::Ordering;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

pub use prefs::{PrefsError, SoundPrefs};
pub use wav::wav_bytes;

use player::{Command, Shared, WorkerConfig};

/// Sample rate of every rendered sound, in Hz.
pub const SAMPLE_RATE: u32 = 48_000;

/// The interface sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    /// An item was moved to the Trash: whoosh, paper crumple and a soft landing.
    Trash,
    /// The Trash was emptied: a longer crumple and shredder rustle.
    EmptyTrash,
    /// A copy or move finished: a soft "pop".
    CopyComplete,
    /// An item was dragged off the sidebar (removed): a soft airy "poof".
    Poof,
    /// A volume was mounted: a rising two-note chime.
    Mount,
    /// A volume was unmounted or ejected: a falling two-note chime.
    Unmount,
    /// Something failed: a short, rounded low tone.
    Error,
}

impl Sound {
    /// Every sound, in declaration order.
    pub const ALL: [Sound; 7] = [
        Sound::Trash,
        Sound::EmptyTrash,
        Sound::CopyComplete,
        Sound::Poof,
        Sound::Mount,
        Sound::Unmount,
        Sound::Error,
    ];

    /// A stable lowercase identifier (used for file names).
    pub fn name(self) -> &'static str {
        match self {
            Sound::Trash => "trash",
            Sound::EmptyTrash => "empty-trash",
            Sound::CopyComplete => "copy-complete",
            Sound::Poof => "poof",
            Sound::Mount => "mount",
            Sound::Unmount => "unmount",
            Sound::Error => "error",
        }
    }

    /// Synthesizes the sound: mono, [`SAMPLE_RATE`] Hz, deterministic.
    pub fn render(self) -> Vec<f32> {
        synth::render(self)
    }
}

/// Renders every sound once, on first use, and shares the result.
pub(crate) fn cached(sound: Sound) -> Arc<[f32]> {
    static CACHE: [OnceLock<Arc<[f32]>>; Sound::ALL.len()] = [const { OnceLock::new() }; Sound::ALL.len()];
    Arc::clone(CACHE[sound as usize].get_or_init(|| sound.render().into()))
}

/// Handle to the sound player. Cheap to clone; the audio thread stops when
/// the last handle is dropped.
#[derive(Clone)]
pub struct Sounds {
    shared: Arc<Shared>,
    /// `None` when no audio worker could be started.
    tx: Option<SyncSender<Command>>,
}

/// Requests queued beyond this are dropped (the worker is stuck or far behind).
const QUEUE_CAPACITY: usize = 32;

impl Sounds {
    /// Starts the player. Never blocks and never fails: when libpulse is not
    /// installed, one log line is written and every call becomes a no-op.
    pub fn new(prefs: SoundPrefs) -> Sounds {
        let shared = Arc::new(Shared::default());
        apply_prefs(&shared, prefs);
        let (tx, rx) = sync_channel(QUEUE_CAPACITY);
        let worker_shared = Arc::clone(&shared);
        let spawned = std::thread::Builder::new().name("finder-sound".into()).spawn(move || {
            match pulse::PulseBackend::load() {
                Ok(backend) => player::run(rx, Box::new(backend), worker_shared, WorkerConfig::default()),
                Err(e) => log::info!("sound: {e}; interface sounds are disabled"),
            }
        });
        match spawned {
            Ok(_) => Sounds { shared, tx: Some(tx) },
            Err(e) => {
                log::warn!("sound: cannot start the audio thread: {e}; interface sounds are disabled");
                Sounds { shared, tx: None }
            }
        }
    }

    /// Starts a player on a custom backend (tests).
    #[cfg(test)]
    pub(crate) fn with_backend(prefs: SoundPrefs, backend: Box<dyn player::Backend>, cfg: WorkerConfig) -> Sounds {
        let shared = Arc::new(Shared::default());
        apply_prefs(&shared, prefs);
        let (tx, rx) = sync_channel(QUEUE_CAPACITY);
        let worker_shared = Arc::clone(&shared);
        std::thread::spawn(move || player::run(rx, backend, worker_shared, cfg));
        Sounds { shared, tx: Some(tx) }
    }

    /// Plays `sound` now, mixed over anything still playing. Returns
    /// immediately; does nothing when sounds are disabled by the application
    /// or the desktop.
    pub fn play(&self, sound: Sound) {
        let Some(tx) = &self.tx else { return };
        let gain = self.gain();
        if gain <= 0.0 || !self.shared.system_allows() {
            return;
        }
        match tx.try_send(Command::Play { sound, gain, requested: Instant::now() }) {
            Ok(()) => {}
            // Worker gone (libpulse missing) or overloaded: a dropped sound is harmless.
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {}
        }
    }

    /// Replaces the application preferences; takes effect for the next sound.
    pub fn set_prefs(&self, prefs: SoundPrefs) {
        apply_prefs(&self.shared, prefs);
    }

    /// The current application preferences.
    pub fn prefs(&self) -> SoundPrefs {
        SoundPrefs {
            enabled: self.shared.enabled.load(Ordering::Relaxed),
            volume: f32::from_bits(self.shared.volume_bits.load(Ordering::Relaxed)),
            follow_system: self.shared.follow_system.load(Ordering::Relaxed),
        }
    }

    fn gain(&self) -> f32 {
        self.prefs().gain()
    }
}

fn apply_prefs(shared: &Shared, prefs: SoundPrefs) {
    shared.enabled.store(prefs.enabled, Ordering::Relaxed);
    shared.volume_bits.store(prefs.volume.to_bits(), Ordering::Relaxed);
    if prefs.follow_system && !shared.follow_system.load(Ordering::Relaxed) {
        // Switched on: the cached desktop reading may be arbitrarily old.
        shared.recheck_system.store(true, Ordering::Relaxed);
    }
    shared.follow_system.store(prefs.follow_system, Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use player::{Backend, OutStream};
    use std::sync::Mutex;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    #[derive(Default)]
    struct Recording {
        samples: Vec<f32>,
        opens: usize,
    }

    struct FakeBackend(Arc<Mutex<Recording>>);
    struct FakeStream(Arc<Mutex<Recording>>);

    impl Backend for FakeBackend {
        fn open(&mut self) -> Result<Box<dyn OutStream>, String> {
            self.0.lock().unwrap().opens += 1;
            Ok(Box::new(FakeStream(Arc::clone(&self.0))))
        }
    }
    impl OutStream for FakeStream {
        fn writable_frames(&mut self) -> Result<usize, String> {
            Ok(480)
        }
        fn write(&mut self, frames: &[f32]) -> Result<(), String> {
            self.0.lock().unwrap().samples.extend_from_slice(frames);
            Ok(())
        }
        fn wait(&mut self, timeout: Duration) -> Result<(), String> {
            std::thread::sleep(timeout.min(Duration::from_millis(1)));
            Ok(())
        }
        fn flush_frames(&self) -> usize {
            100
        }
    }

    fn fast_cfg() -> WorkerConfig {
        WorkerConfig { idle_timeout: Duration::from_millis(50), ..WorkerConfig::default() }
    }

    fn peak(rec: &Arc<Mutex<Recording>>) -> f32 {
        dsp::peak(&rec.lock().unwrap().samples)
    }

    fn wait_for(mut cond: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(3) {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn prefs(enabled: bool, volume: f32) -> SoundPrefs {
        SoundPrefs { enabled, volume, follow_system: false }
    }

    #[test]
    fn plays_through_the_backend_at_the_configured_gain() {
        let rec = Arc::new(Mutex::new(Recording::default()));
        let sounds = Sounds::with_backend(prefs(true, 1.0), Box::new(FakeBackend(rec.clone())), fast_cfg());
        sounds.play(Sound::CopyComplete);
        let expected = dsp::peak(&cached(Sound::CopyComplete));
        assert!(wait_for(|| peak(&rec) > 0.0));
        // Let the whole sound be written.
        assert!(wait_for(|| rec.lock().unwrap().samples.len() >= cached(Sound::CopyComplete).len()));
        assert!((peak(&rec) - expected).abs() < 1e-6, "{} vs {expected}", peak(&rec));

        // Half volume = quarter amplitude (squared taper).
        let rec2 = Arc::new(Mutex::new(Recording::default()));
        let quiet = Sounds::with_backend(prefs(true, 0.5), Box::new(FakeBackend(rec2.clone())), fast_cfg());
        quiet.play(Sound::CopyComplete);
        assert!(wait_for(|| rec2.lock().unwrap().samples.len() >= cached(Sound::CopyComplete).len()));
        assert!((peak(&rec2) - expected * 0.25).abs() < 1e-6);
    }

    #[test]
    fn disabled_prefs_never_open_the_stream_and_set_prefs_reenables() {
        let rec = Arc::new(Mutex::new(Recording::default()));
        let sounds = Sounds::with_backend(prefs(false, 1.0), Box::new(FakeBackend(rec.clone())), fast_cfg());
        sounds.play(Sound::Error);
        sounds.set_prefs(prefs(true, 0.0));
        sounds.play(Sound::Error);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rec.lock().unwrap().opens, 0);

        sounds.set_prefs(prefs(true, 1.0));
        assert_eq!(sounds.prefs(), prefs(true, 1.0));
        sounds.play(Sound::Error);
        assert!(wait_for(|| peak(&rec) > 0.0));
    }

    #[test]
    fn system_preference_off_silences_only_when_followed() {
        let rec = Arc::new(Mutex::new(Recording::default()));
        let sounds = Sounds::with_backend(prefs(true, 1.0), Box::new(FakeBackend(rec.clone())), fast_cfg());
        sounds.shared.system_off.store(true, Ordering::Relaxed);
        sounds.play(Sound::Poof); // follow_system is false: still plays
        assert!(wait_for(|| peak(&rec) > 0.0));

        let rec = Arc::new(Mutex::new(Recording::default()));
        let followed = SoundPrefs { follow_system: true, ..prefs(true, 1.0) };
        let sounds = Sounds::with_backend(followed, Box::new(FakeBackend(rec.clone())), fast_cfg());
        sounds.shared.system_off.store(true, Ordering::Relaxed);
        assert!(!sounds.shared.system_allows());
        sounds.play(Sound::Poof);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(rec.lock().unwrap().opens, 0);
    }

    #[test]
    fn play_never_blocks_the_caller() {
        let rec = Arc::new(Mutex::new(Recording::default()));
        let sounds = Sounds::with_backend(prefs(true, 1.0), Box::new(FakeBackend(rec)), fast_cfg());
        let start = Instant::now();
        for _ in 0..10_000 {
            sounds.play(Sound::Trash);
        }
        assert!(start.elapsed() < Duration::from_millis(250), "{:?}", start.elapsed());
    }

    #[test]
    fn stream_closes_after_idle_and_reopens() {
        let rec = Arc::new(Mutex::new(Recording::default()));
        let sounds = Sounds::with_backend(prefs(true, 1.0), Box::new(FakeBackend(rec.clone())), fast_cfg());
        sounds.play(Sound::Poof);
        assert!(wait_for(|| rec.lock().unwrap().opens == 1));
        assert!(wait_for(|| !sounds.shared.stream_open.load(Ordering::Relaxed)));
        sounds.play(Sound::Mount);
        assert!(wait_for(|| rec.lock().unwrap().opens == 2));
    }

    #[test]
    fn sound_names_are_unique_and_all_is_complete() {
        let mut names: Vec<_> = Sound::ALL.iter().map(|s| s.name()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Sound::ALL.len());
        for (i, s) in Sound::ALL.iter().enumerate() {
            assert_eq!(*s as usize, i);
        }
    }
}
