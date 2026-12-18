//! Writes every interface sound as a 16-bit mono WAV file for review.
//!
//! ```text
//! cargo run -p sound --example render_wavs -- /tmp/finder-sounds
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use sound::{SAMPLE_RATE, Sound, wav_bytes};

fn main() -> ExitCode {
    let Some(dir) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: render_wavs <output-directory>");
        return ExitCode::from(2);
    };
    if let Err(e) = std::fs::create_dir_all(&dir) {
        eprintln!("cannot create {}: {e}", dir.display());
        return ExitCode::FAILURE;
    }
    for sound in Sound::ALL {
        let samples = sound.render();
        let peak = samples.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let path = dir.join(format!("{}.wav", sound.name()));
        if let Err(e) = std::fs::write(&path, wav_bytes(&samples)) {
            eprintln!("cannot write {}: {e}", path.display());
            return ExitCode::FAILURE;
        }
        println!(
            "{:<14} {:>4} ms  peak {:>6.2} dBFS  {}",
            sound.name(),
            samples.len() as u64 * 1000 / SAMPLE_RATE as u64,
            20.0 * peak.log10(),
            path.display()
        );
    }
    ExitCode::SUCCESS
}
