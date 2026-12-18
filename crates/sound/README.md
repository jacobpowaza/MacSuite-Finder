# sound

Interface sounds for MacSuite Finder: procedurally synthesized effects and a
small, non-blocking player for PulseAudio / PipeWire.

## Sounds

All sounds are generated at runtime from filtered noise, grains and additive/FM
tones. No recordings (and nothing derived from any vendor's sound set) are
used. Rendering is deterministic: the same bits come out on every run and
machine. Output is 48 kHz mono `f32`, shorter than 700 ms, with a peak of
about −6 dBFS (chimes sit a little lower) and a 75 ms K-weighted RMS ceiling
of −16 dBFS (roughly −20 LUFS over the whole effect).

| `Sound`        | length | character |
|----------------|--------|-----------|
| `Trash`        | 360 ms | downward whoosh, paper crumple, soft landing thump |
| `EmptyTrash`   | 640 ms | longer crumple with a shredder-like rustle |
| `CopyComplete` | 160 ms | soft "pop" |
| `Poof`         | 300 ms | airy puff for dragging an item off the sidebar |
| `Mount`        | 420 ms | rising two-note glass chime |
| `Unmount`      | 420 ms | falling two-note glass chime |
| `Error`        | 250 ms | short, rounded low tone |

## Usage

```rust
use sound::{Sound, SoundPrefs, Sounds};

let sounds = Sounds::new(SoundPrefs::default());
sounds.play(Sound::Trash);                       // returns immediately
sounds.set_prefs("enabled = true\nvolume = 0.6".parse().unwrap());
```

* `Sounds::new(prefs)` never blocks and never fails. It starts one thread
  (`finder-sound`). `Sounds` is `Clone`; the thread ends with the last handle.
* `Sounds::play(sound)` checks two atomics and does a non-blocking channel
  send. Overlapping sounds are mixed (up to 8 voices, soft-limited, so they
  never clip). A sound that has waited more than 400 ms, or the same sound
  retriggered within 40 ms, is dropped.
* `Sound::render()` returns the samples; `wav_bytes` encodes them.

## Preferences

`SoundPrefs { enabled, volume, follow_system }`, supplied by the caller and
replaceable at any time with `set_prefs`. It parses from a trivial text form
(`FromStr`; `to_config_string` writes it):

```
enabled = true       # master switch
volume = 0.7         # 0..1 (also "70%"); squared taper, 1.0 = mastered level
follow_system = true # obey the desktop's "event sounds" setting
```

Unknown keys and `[section]` headers are ignored; bad values give a
`PrefsError` with the line number.

When `follow_system` is on, the desktop setting is read on the audio thread
(at start-up, when preferences change, and at most every 30 s) and sounds are
silent if any source says off:

* GNOME and others: `gsettings get org.gnome.desktop.sound event-sounds`
  (if `gsettings` exists);
* KDE: `[Sounds] Enable=false` in `$XDG_CONFIG_HOME/kdeglobals` or `plasmanotifyrc`.

Unknown means allowed.

## Player

libpulse is loaded with `dlopen` (`libpulse.so.0`), using its asynchronous
API with a private main loop driven by the audio thread, so no link-time
dependency exists. If it cannot be loaded, one log line is written
(`log::info`) and every call is a no-op. The stream is mono `f32le`, 48 kHz,
requested with a 20 ms buffer (no prebuffering) so added latency is about
20 ms plus the server's own. It is opened on demand and closed after 3 s of
silence. The context and stream carry `media.role = event`,
`application.name = Finder`, `application.id` and `application.icon_name =
dev.macsuite.Finder`, so mixers list it as "Finder" event sounds. Failures to
open the stream are logged once (then at debug level) and retried after 5 s.

## Examples

```
cargo run -p sound --example render_wavs -- /tmp/finder-sounds   # write WAVs for review
cargo run -p sound --example play -- mount 0.3                   # audible check (ignores the system switch)
```

## Tests

`cargo test -p sound`: determinism, lengths, peak/loudness levels, click and
DC freedom, mixer clipping safety, preference parsing (app, gsettings, KDE
ini), WAV encoding, and the worker against a fake audio backend (gain,
disabled/system-off behaviour, non-blocking `play`, idle close and reopen).
