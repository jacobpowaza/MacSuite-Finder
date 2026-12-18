//! Plays one interface sound (or all of them) on the default output, ignoring
//! the desktop "event sounds" switch. Useful to check the player by ear and
//! to inspect the stream in a mixer such as `pavucontrol` or `pactl list sink-inputs`.
//!
//! ```text
//! cargo run -p sound --example play -- [sound-name|all] [volume 0-1]
//! ```

use std::time::Duration;

use sound::{Sound, SoundPrefs, Sounds};

fn main() {
    let mut args = std::env::args().skip(1);
    let which = args.next().unwrap_or_else(|| "all".into());
    let volume = args.next().and_then(|v| v.parse().ok()).unwrap_or(0.3);
    let chosen: Vec<Sound> = if which == "all" {
        Sound::ALL.to_vec()
    } else {
        match Sound::ALL.iter().find(|s| s.name() == which) {
            Some(s) => vec![*s],
            None => {
                eprintln!("unknown sound `{which}`; choose one of: all, {}", Sound::ALL.map(Sound::name).join(", "));
                std::process::exit(2);
            }
        }
    };
    let sounds = Sounds::new(SoundPrefs { enabled: true, volume, follow_system: false });
    for s in chosen {
        println!("playing {}", s.name());
        sounds.play(s);
        std::thread::sleep(Duration::from_millis(900));
    }
    std::thread::sleep(Duration::from_millis(300));
}
