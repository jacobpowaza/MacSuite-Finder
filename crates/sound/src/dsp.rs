//! Small, dependency-free DSP toolkit used by the synthesizer.
//!
//! Everything here is deterministic: the same inputs always produce the same
//! samples, which keeps the rendered sounds reproducible across runs.

use std::f32::consts::PI;

/// Output sample rate of every rendered sound, in Hz.
pub(crate) const SR: f32 = 48_000.0;

/// Number of samples covering `seconds` of audio.
pub(crate) fn secs(seconds: f32) -> usize {
    (seconds * SR).round().max(0.0) as usize
}

/// Deterministic pseudo random generator (SplitMix64).
///
/// Tiny, fast and statistically good enough for audio noise; seeded per sound
/// so each effect is reproducible on its own.
#[derive(Clone)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed ^ 0x6A09_E667_F3BC_C908)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    pub(crate) fn uniform(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1u64 << 24) as f32
    }

    /// Uniform in the open interval `(0, 1)` (safe for `ln`).
    pub(crate) fn uniform_open(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32 + 0.5) / (1u64 << 24) as f32
    }

    /// Uniform in `[-1, 1)`: white noise.
    pub(crate) fn bipolar(&mut self) -> f32 {
        self.uniform() * 2.0 - 1.0
    }

    /// Uniform in `[lo, hi)`.
    pub(crate) fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.uniform()
    }

    /// Log-uniform in `[lo, hi)` (both positive): useful for frequencies and durations.
    pub(crate) fn log_range(&mut self, lo: f32, hi: f32) -> f32 {
        lo * (hi / lo).powf(self.uniform())
    }

    /// Exponentially distributed waiting time for a Poisson process of `rate` events/s.
    pub(crate) fn exp_interval(&mut self, rate: f32) -> f32 {
        -self.uniform_open().ln() / rate.max(1e-3)
    }
}

/// Second-order IIR filter (RBJ cookbook designs, transposed direct form II).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

impl Default for Biquad {
    fn default() -> Self {
        // Identity filter until configured.
        Self { b0: 1.0, b1: 0.0, b2: 0.0, a1: 0.0, a2: 0.0, z1: 0.0, z2: 0.0 }
    }
}

impl Biquad {
    fn omega(freq: f32, q: f32) -> (f32, f32, f32) {
        let f = freq.clamp(10.0, SR * 0.45);
        let w0 = 2.0 * PI * f / SR;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q.max(0.05));
        (cos, sin, alpha)
    }

    fn set(&mut self, b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) {
        let inv = 1.0 / a0;
        self.b0 = b0 * inv;
        self.b1 = b1 * inv;
        self.b2 = b2 * inv;
        self.a1 = a1 * inv;
        self.a2 = a2 * inv;
    }

    pub(crate) fn lowpass(freq: f32, q: f32) -> Self {
        let mut f = Self::default();
        f.set_lowpass(freq, q);
        f
    }

    pub(crate) fn highpass(freq: f32, q: f32) -> Self {
        let mut f = Self::default();
        f.set_highpass(freq, q);
        f
    }

    pub(crate) fn bandpass(freq: f32, q: f32) -> Self {
        let mut f = Self::default();
        f.set_bandpass(freq, q);
        f
    }

    pub(crate) fn set_lowpass(&mut self, freq: f32, q: f32) {
        let (cos, _, alpha) = Self::omega(freq, q);
        let b = (1.0 - cos) / 2.0;
        self.set(b, 1.0 - cos, b, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    pub(crate) fn set_highpass(&mut self, freq: f32, q: f32) {
        let (cos, _, alpha) = Self::omega(freq, q);
        let b = (1.0 + cos) / 2.0;
        self.set(b, -(1.0 + cos), b, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// Band-pass with 0 dB gain at the centre frequency.
    pub(crate) fn set_bandpass(&mut self, freq: f32, q: f32) {
        let (cos, _, alpha) = Self::omega(freq, q);
        self.set(alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha);
    }

    /// High shelf (shelf slope 1) boosting/cutting by `gain_db` above `freq`.
    pub(crate) fn high_shelf(freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let (cos, sin, _) = Self::omega(freq, 0.707);
        let alpha = sin / 2.0 * 2f32.sqrt();
        let sq = 2.0 * a.sqrt() * alpha;
        let mut f = Self::default();
        f.set(
            a * ((a + 1.0) + (a - 1.0) * cos + sq),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
            a * ((a + 1.0) + (a - 1.0) * cos - sq),
            (a + 1.0) - (a - 1.0) * cos + sq,
            2.0 * ((a - 1.0) - (a + 1.0) * cos),
            (a + 1.0) - (a - 1.0) * cos - sq,
        );
        f
    }

    #[inline]
    pub(crate) fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

/// Smoothly interpolated random values (cosine-interpolated value noise),
/// bounded to `[-1, 1]`. Used for gentle, organic amplitude jitter.
pub(crate) struct SmoothRandom {
    rng: Rng,
    period: usize,
    counter: usize,
    from: f32,
    to: f32,
}

impl SmoothRandom {
    pub(crate) fn new(seed: u64, rate_hz: f32) -> Self {
        let mut rng = Rng::new(seed);
        let from = rng.bipolar();
        let to = rng.bipolar();
        Self { rng, period: ((SR / rate_hz.max(0.1)) as usize).max(1), counter: 0, from, to }
    }

    pub(crate) fn next(&mut self) -> f32 {
        if self.counter >= self.period {
            self.counter = 0;
            self.from = self.to;
            self.to = self.rng.bipolar();
        }
        let x = self.counter as f32 / self.period as f32;
        self.counter += 1;
        let w = 0.5 - 0.5 * (PI * x).cos();
        self.from + (self.to - self.from) * w
    }
}

/// Raised-cosine ramp from 0 to 1 over `dur` seconds starting at `t = 0`.
pub(crate) fn ramp_in(t: f32, dur: f32) -> f32 {
    if t <= 0.0 {
        0.0
    } else if t >= dur {
        1.0
    } else {
        0.5 - 0.5 * (PI * t / dur).cos()
    }
}

/// Raised-cosine release: 1 before `start`, 0 after `end`.
pub(crate) fn release(t: f32, start: f32, end: f32) -> f32 {
    if t <= start {
        1.0
    } else if t >= end {
        0.0
    } else {
        0.5 + 0.5 * (PI * (t - start) / (end - start)).cos()
    }
}

/// 1 until `t0`, then exponential decay with time constant `tau`.
pub(crate) fn decay_after(t: f32, t0: f32, tau: f32) -> f32 {
    if t <= t0 { 1.0 } else { (-(t - t0) / tau).exp() }
}

/// Adds one short band-passed noise grain into `out`.
///
/// `start`/`dur` are in seconds; the grain has a very fast attack and an
/// exponential decay whose time constant is a fraction of `dur`.
pub(crate) fn add_grain(
    out: &mut [f32],
    rng: &mut Rng,
    start: f32,
    dur: f32,
    freq: f32,
    q: f32,
    amp: f32,
) {
    let first = secs(start);
    let len = secs(dur * 2.5).max(8);
    let tau = (dur / 2.5).max(0.0002);
    let attack = 0.00025_f32.min(dur * 0.2);
    let mut filt = Biquad::bandpass(freq, q);
    // Band-passing reduces noise power roughly by 1/Q; compensate partially.
    let gain = amp * q.sqrt();
    for (k, slot) in out.iter_mut().skip(first).take(len).enumerate() {
        let tt = k as f32 / SR;
        let env = ramp_in(tt, attack) * (-tt / tau).exp();
        *slot += gain * env * filt.process(rng.bipolar());
    }
}

/// Peak absolute sample value.
pub(crate) fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |m, &x| m.max(x.abs()))
}

/// Approximate short-term loudness (linear RMS) of `samples`.
///
/// A crude K-weighting (high-pass around 80 Hz plus a +4 dB high shelf above
/// 1.5 kHz) is applied, then the maximum mean-square over 75 ms windows is
/// taken. Good enough to keep the effects at a consistent perceived level.
pub(crate) fn short_term_loudness(samples: &[f32]) -> f32 {
    let mut hp = Biquad::highpass(80.0, 0.5);
    let mut shelf = Biquad::high_shelf(1500.0, 4.0);
    let weighted: Vec<f32> = samples.iter().map(|&x| shelf.process(hp.process(x))).collect();
    let win = secs(0.075);
    let hop = secs(0.005).max(1);
    let mut best = 0.0f32;
    let mut start = 0;
    loop {
        let end = (start + win).min(weighted.len());
        let energy: f32 = weighted[start..end].iter().map(|x| x * x).sum();
        best = best.max(energy / win as f32);
        if end >= weighted.len() {
            break;
        }
        start += hop;
    }
    best.sqrt()
}

/// Converts decibels relative to full scale into a linear amplitude.
pub(crate) fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Mastering applied to every effect: removes DC, applies click-free fades
/// and normalizes so that the peak never exceeds `peak_dbfs` and the
/// short-term loudness never exceeds `loudness_dbfs`.
pub(crate) fn finalize(samples: &mut [f32], peak_dbfs: f32, loudness_dbfs: f32) {
    // Sanitize (defensive: synthesis should never produce non-finite values).
    for s in samples.iter_mut() {
        if !s.is_finite() {
            *s = 0.0;
        }
    }

    // DC blocker (one-pole high-pass at ~20 Hz).
    let r = 1.0 - 2.0 * PI * 20.0 / SR;
    let (mut x1, mut y1) = (0.0f32, 0.0f32);
    for s in samples.iter_mut() {
        let y = *s - x1 + r * y1;
        x1 = *s;
        y1 = y;
        *s = y;
    }

    // Click-free edges.
    let fade_in = secs(0.0015).min(samples.len() / 2);
    let fade_out = secs(0.012).min(samples.len() / 2);
    for (k, s) in samples.iter_mut().enumerate().take(fade_in) {
        *s *= ramp_in(k as f32, fade_in as f32);
    }
    let n = samples.len();
    for k in 0..fade_out {
        // k = 0 is the last sample (gain exactly 0).
        samples[n - 1 - k] *= ramp_in(k as f32, fade_out as f32);
    }

    // Normalize.
    let p = peak(samples);
    let l = short_term_loudness(samples);
    if p <= 1e-9 || l <= 1e-12 {
        return;
    }
    let gain = (db_to_lin(peak_dbfs) / p).min(db_to_lin(loudness_dbfs) / l);
    for s in samples.iter_mut() {
        *s *= gain;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic_and_bounded() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        for _ in 0..10_000 {
            let x = a.bipolar();
            assert_eq!(x.to_bits(), b.bipolar().to_bits());
            assert!((-1.0..1.0).contains(&x));
        }
    }

    #[test]
    fn bandpass_passes_centre_and_rejects_far_frequencies() {
        let gain_at = |freq: f32| {
            let mut f = Biquad::bandpass(1000.0, 2.0);
            let n = secs(0.2);
            let mut p = 0.0f32;
            for i in 0..n {
                let y = f.process((2.0 * PI * freq * i as f32 / SR).sin());
                if i > n / 2 {
                    p = p.max(y.abs());
                }
            }
            p
        };
        assert!((gain_at(1000.0) - 1.0).abs() < 0.05);
        assert!(gain_at(10_000.0) < 0.1);
        assert!(gain_at(100.0) < 0.1);
    }
}
