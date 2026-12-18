//! Procedural synthesis of each interface sound.
//!
//! All effects are generated from scratch (filtered noise, grains, additive and
//! FM oscillators); no recorded audio is used. Each function returns the raw
//! mono signal; [`crate::dsp::finalize`] then masters it.

use std::f32::consts::{PI, TAU};

use crate::Sound;
use crate::dsp::{
    Biquad, Rng, SR, SmoothRandom, add_grain, decay_after, finalize, ramp_in, release, secs,
};

/// Peak ceiling for the main effects (dBFS).
const PEAK_DBFS: f32 = -6.0;
/// Short-term loudness ceiling shared by every effect (dBFS): the maximum 75 ms RMS after a
/// crude K-weighting. Over the whole (short) effect this corresponds to roughly -20 LUFS.
///
/// Chosen so the noisy effects land close to the peak ceiling while tonal
/// effects (which are perceptually denser) are pulled down to match them.
const LOUDNESS_DBFS: f32 = -16.0;

/// Renders and masters `sound` (mono, [`SR`] Hz).
pub(crate) fn render(sound: Sound) -> Vec<f32> {
    let mut samples = match sound {
        Sound::Trash => move_to_trash(),
        Sound::EmptyTrash => empty_trash(),
        Sound::Poof => poof(),
        Sound::CopyComplete => pop(),
        Sound::Mount => chime(&MOUNT_NOTES),
        Sound::Unmount => chime(&UNMOUNT_NOTES),
        Sound::Error => alert(),
    };
    finalize(&mut samples, PEAK_DBFS, LOUDNESS_DBFS);
    samples
}

/// "Into the bin": a downward-sweeping band-passed whoosh, a papery crumple
/// made of short crackle grains, and a very soft landing thump.
fn move_to_trash() -> Vec<f32> {
    let n = secs(0.36);
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(0x4D54_0001);

    // Whoosh: band-pass sweeping 3.6 kHz -> ~600 Hz.
    let mut bp = Biquad::default();
    let mut lp = Biquad::lowpass(7000.0, 0.707);
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        if i % 16 == 0 {
            let f = 3600.0 * 0.17f32.powf((t / 0.30).min(1.0));
            bp.set_bandpass(f, 0.9);
        }
        let env = ramp_in(t, 0.045) * decay_after(t, 0.06, 0.085);
        *slot += 0.55 * env * lp.process(bp.process(rng.bipolar()));
    }

    // Crumple: Poisson-distributed crackle grains, densest at the start.
    let mut t = 0.004f32;
    loop {
        let rate = 260.0 * (-t / 0.11).exp() + 25.0;
        t += rng.exp_interval(rate);
        if t >= 0.29 {
            break;
        }
        let dur = rng.log_range(0.0015, 0.008);
        let freq = rng.log_range(1800.0, 7500.0);
        let q = rng.range(1.2, 3.0);
        let amp = rng.range(0.25, 1.0) * (-t / 0.16).exp() * 0.7;
        add_grain(&mut out, &mut rng, t, dur, freq, q, amp);
    }

    // Soft landing: a short pitch-dropping low thump plus a puff of low noise.
    let t0 = secs(0.20);
    let mut phase = 0.0f32;
    let mut low = Biquad::lowpass(400.0, 0.7);
    for (k, slot) in out.iter_mut().skip(t0).enumerate() {
        let tt = k as f32 / SR;
        let f = 75.0 + 55.0 * (-tt / 0.02).exp();
        phase = (phase + TAU * f / SR) % TAU;
        let thump = phase.sin() * ramp_in(tt, 0.004) * (-tt / 0.04).exp();
        let puff = low.process(rng.bipolar()) * ramp_in(tt, 0.003) * (-tt / 0.025).exp();
        *slot += 0.2 * thump + 0.35 * puff;
    }

    // Keep it soft: tame the very top end.
    let mut top = Biquad::lowpass(9000.0, 0.707);
    for s in out.iter_mut() {
        *s = top.process(*s);
    }
    out
}

/// Long paper-crumple plus shredder rustle: an amplitude-modulated noise bed
/// with clusters of band-passed grains.
fn empty_trash() -> Vec<f32> {
    let n = secs(0.64);
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(0x4554_0002);

    // Shredder bed: two noise bands, modulated by a wobbling ~21 Hz "teeth" rate.
    let mut bp1 = Biquad::bandpass(1700.0, 0.8);
    let mut bp2 = Biquad::bandpass(4300.0, 1.4);
    let mut lp = Biquad::lowpass(8000.0, 0.707);
    let mut flutter = SmoothRandom::new(0x4554_00F1, 45.0);
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        let w = rng.bipolar();
        let band = 0.6 * bp1.process(w) + 0.4 * bp2.process(w);
        let teeth = 0.5 + 0.5 * (TAU * 21.0 * t + 0.8 * (TAU * 2.7 * t).sin()).sin();
        let am = (0.55 + 0.45 * teeth * teeth) * (1.0 + 0.25 * flutter.next());
        let env = ramp_in(t, 0.06) * release(t, 0.42, 0.64);
        *slot += 0.35 * env * am * lp.process(band);
    }

    // Crumple clusters.
    let starts = [0.0f32, 0.11, 0.24, 0.35, 0.46];
    for (idx, &s) in starts.iter().enumerate() {
        let start = s + rng.range(0.0, 0.03);
        let count = rng.range(28.0, 50.0) as usize;
        let width = rng.range(0.06, 0.10);
        let level = 1.0 - 0.12 * idx as f32;
        for _ in 0..count {
            let t = start + width * rng.uniform().powf(1.6);
            let dur = rng.log_range(0.002, 0.03);
            let freq = rng.log_range(900.0, 6500.0);
            let q = rng.range(1.5, 5.0);
            let amp = level * rng.range(0.2, 1.0) * 0.55;
            add_grain(&mut out, &mut rng, t.max(0.002), dur, freq, q, amp);
        }
    }

    // Sparse background crackle throughout.
    let mut t = 0.02f32;
    loop {
        t += rng.exp_interval(90.0);
        if t >= 0.54 {
            break;
        }
        let dur = rng.log_range(0.0015, 0.01);
        let freq = rng.log_range(1500.0, 7000.0);
        let q = rng.range(1.5, 4.0);
        let amp = rng.range(0.1, 0.3);
        add_grain(&mut out, &mut rng, t, dur, freq, q, amp);
    }

    for (i, s) in out.iter_mut().enumerate() {
        *s *= release(i as f32 / SR, 0.54, 0.64);
    }
    out
}

/// Soft airy "poof": a quick puff of noise whose brightness falls away.
fn poof() -> Vec<f32> {
    let n = secs(0.30);
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(0x5046_0003);

    let mut lp = Biquad::default();
    let mut bp = Biquad::default();
    let mut air = Biquad::highpass(5500.0, 0.707);
    let mut body = Biquad::lowpass(220.0, 0.707);
    let mut jitter = SmoothRandom::new(0x5046_00F1, 80.0);
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        if i % 16 == 0 {
            let x = (t / 0.24).min(1.0);
            lp.set_lowpass(3400.0 * 0.1f32.powf(x), 0.8);
            bp.set_bandpass(1300.0 * 0.4f32.powf(x), 0.9);
        }
        let w = rng.bipolar();
        let main = lp.process(w) + 0.5 * bp.process(w);
        let airy = 0.18 * air.process(rng.bipolar()) * (-t / 0.025).exp();
        let low = 0.6 * body.process(rng.bipolar()) * (-t / 0.045).exp();
        let env = ramp_in(t, 0.007) * decay_after(t, 0.010, 0.065) * release(t, 0.20, 0.30);
        *slot += env * (main + airy + low) * (1.0 + 0.2 * jitter.next());
    }
    out
}

/// A chime note: (start s, fundamental Hz, level, base decay s).
type Note = (f32, f32, f32, f32);

/// Volume mounted: a rising fifth.
const MOUNT_NOTES: [Note; 2] = [(0.0, 880.0, 0.75, 0.16), (0.085, 1318.51, 1.0, 0.19)];
/// Volume unmounted: the same fifth falling, a little shorter.
const UNMOUNT_NOTES: [Note; 2] = [(0.0, 1318.51, 0.85, 0.14), (0.08, 880.0, 0.9, 0.17)];

/// Two-note glassy chime from a few additive partials with a brief FM
/// "tink" on the attack and a slightly detuned shimmer partial.
fn chime(notes: &[Note]) -> Vec<f32> {
    let n = secs(0.42);
    let mut out = vec![0.0f32; n];
    // (frequency ratio, amplitude, decay scale)
    let partials = [(1.0f32, 1.0f32, 1.0f32), (2.0, 0.18, 0.5), (3.0, 0.05, 0.33), (5.41, 0.035, 0.18)];
    for &(start, f, level, tau) in notes {
        for (k, slot) in out.iter_mut().skip(secs(start)).enumerate() {
            let tt = k as f32 / SR;
            let index = 0.9 * (-tt / 0.012).exp();
            let fm = index * (TAU * f * 3.5 * tt).sin();
            let mut s = 0.0;
            for (p, &(ratio, amp, scale)) in partials.iter().enumerate() {
                let mod_term = if p == 0 { fm } else { 0.0 };
                s += amp * (-tt / (tau * scale)).exp() * (TAU * f * ratio * tt + mod_term).sin();
            }
            s += 0.25 * (-tt / tau).exp() * (TAU * f * 1.004 * tt).sin();
            *slot += level * ramp_in(tt, 0.0025) * s;
        }
    }
    for (i, s) in out.iter_mut().enumerate() {
        *s *= release(i as f32 / SR, 0.33, 0.42);
    }
    out
}

/// Soft "pop": a short sine blip whose pitch drops quickly, with a tiny
/// low-passed noise tick on the attack.
fn pop() -> Vec<f32> {
    let n = secs(0.16);
    let mut out = vec![0.0f32; n];
    let mut rng = Rng::new(0x4350_0004);
    let mut lp = Biquad::lowpass(3000.0, 0.707);
    let mut phase = 0.0f32;
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        let f = 190.0 + 520.0 * (-t / 0.018).exp();
        phase = (phase + TAU * f / SR) % TAU;
        let body = phase.sin() * ramp_in(t, 0.002) * (-t / 0.035).exp();
        let tick = lp.process(rng.bipolar()) * (-t / 0.0025).exp();
        *slot = (body + 0.18 * tick) * release(t, 0.10, 0.16);
    }
    out
}

/// Soft, rounded alert "bwomp": a 1:1 FM tone with a quick downward pitch
/// blip, filtered by a resonant low-pass that closes as the note decays.
fn alert() -> Vec<f32> {
    let n = secs(0.25);
    let mut out = vec![0.0f32; n];
    let mut phase = 0.0f32;
    let mut sub_phase = 0.0f32;
    let mut lp = Biquad::default();
    for (i, slot) in out.iter_mut().enumerate() {
        let t = i as f32 / SR;
        let f = 310.0 * (1.0 + 0.22 * (-t / 0.012).exp());
        phase = (phase + TAU * f / SR) % TAU;
        sub_phase = (sub_phase + PI * f / SR) % TAU;
        let index = 1.6 * (-t / 0.03).exp() + 0.35;
        let tone = (phase + index * phase.sin()).sin() + 0.3 * sub_phase.sin();
        if i % 16 == 0 {
            lp.set_lowpass(800.0 + 2400.0 * (-t / 0.05).exp(), 2.2);
        }
        let env = ramp_in(t, 0.003) * (-t / 0.07).exp() * release(t, 0.16, 0.25);
        *slot = env * lp.process(tone);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dsp::{db_to_lin, peak, short_term_loudness};

    #[test]
    fn rendering_is_bit_for_bit_deterministic() {
        for sound in Sound::ALL {
            let a = render(sound);
            let b = render(sound);
            assert_eq!(a.len(), b.len(), "{sound:?}");
            assert!(a.iter().zip(&b).all(|(x, y)| x.to_bits() == y.to_bits()), "{sound:?}");
        }
    }

    #[test]
    fn lengths_are_short() {
        for sound in Sound::ALL {
            let len = render(sound).len() as f32 / SR;
            assert!((0.1..0.7).contains(&len), "{sound:?} is {len} s");
        }
    }

    #[test]
    fn peaks_sit_at_minus_six_dbfs() {
        let ceiling = db_to_lin(PEAK_DBFS);
        for sound in Sound::ALL {
            let s = render(sound);
            assert!(s.iter().all(|x| x.is_finite()), "{sound:?}");
            let p = peak(&s);
            assert!(p <= ceiling * 1.0001, "{sound:?} peak {p}");
            assert!(p >= ceiling * 0.5, "{sound:?} is too quiet: {p}");
        }
    }

    #[test]
    fn loudness_stays_under_the_ceiling_and_is_consistent() {
        let ceiling = db_to_lin(LOUDNESS_DBFS);
        for sound in Sound::ALL {
            let l = short_term_loudness(&render(sound));
            assert!(l <= ceiling * 1.02, "{sound:?} loudness {l}");
            assert!(l >= ceiling * db_to_lin(-12.0), "{sound:?} is far too quiet: {l}");
        }
    }

    #[test]
    fn edges_are_click_free_and_dc_free() {
        for sound in Sound::ALL {
            let s = render(sound);
            assert_eq!(s[0], 0.0, "{sound:?}");
            assert_eq!(*s.last().unwrap(), 0.0, "{sound:?}");
            let mean = s.iter().sum::<f32>() / s.len() as f32;
            assert!(mean.abs() < 0.005, "{sound:?} dc {mean}");
        }
    }

    #[test]
    fn sounds_are_distinct() {
        let all: Vec<_> = Sound::ALL.iter().map(|&s| render(s)).collect();
        for i in 0..all.len() {
            for j in i + 1..all.len() {
                assert_ne!(all[i], all[j]);
            }
        }
    }
}
