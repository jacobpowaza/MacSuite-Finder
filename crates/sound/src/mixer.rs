//! Software mixer for overlapping sounds.

use std::sync::Arc;

/// Maximum number of simultaneously playing voices; the oldest is dropped
/// when exceeded (overlapping interface sounds beyond this are just noise).
pub(crate) const MAX_VOICES: usize = 8;

struct Voice {
    data: Arc<[f32]>,
    pos: usize,
    gain: f32,
}

/// Sums active voices into an output buffer, with a soft limiter so that
/// several overlapping sounds never clip.
#[derive(Default)]
pub(crate) struct Mixer {
    voices: Vec<Voice>,
}

impl Mixer {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Starts playing `data` scaled by `gain` (clamped to `[0, 1]`).
    pub(crate) fn add(&mut self, data: Arc<[f32]>, gain: f32) {
        let gain = if gain.is_finite() { gain.clamp(0.0, 1.0) } else { 0.0 };
        if gain <= 0.0 || data.is_empty() {
            return;
        }
        if self.voices.len() >= MAX_VOICES {
            self.voices.remove(0);
        }
        self.voices.push(Voice { data, pos: 0, gain });
    }

    /// Whether any voice still has samples left.
    pub(crate) fn is_active(&self) -> bool {
        !self.voices.is_empty()
    }

    /// Number of playing voices.
    #[cfg(test)]
    pub(crate) fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// Stops everything.
    pub(crate) fn clear(&mut self) {
        self.voices.clear();
    }

    /// Fills `out` with the next mixed samples (silence once all voices end).
    pub(crate) fn mix(&mut self, out: &mut [f32]) {
        out.fill(0.0);
        for v in &mut self.voices {
            let remaining = &v.data[v.pos..];
            let take = remaining.len().min(out.len());
            for (o, &s) in out.iter_mut().zip(&remaining[..take]) {
                *o += s * v.gain;
            }
            v.pos += take;
        }
        self.voices.retain(|v| v.pos < v.data.len());
        for o in out.iter_mut() {
            *o = soft_clip(*o);
        }
    }
}

/// Transparent below the knee, smoothly saturating towards ±1 above it.
fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.85;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        let over = (a - KNEE) / (1.0 - KNEE);
        x.signum() * (KNEE + (1.0 - KNEE) * over.tanh())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ramp(n: usize, v: f32) -> Arc<[f32]> {
        vec![v; n].into()
    }

    #[test]
    fn mixes_overlapping_voices_and_retires_finished_ones() {
        let mut m = Mixer::new();
        m.add(ramp(10, 0.25), 1.0);
        m.add(ramp(4, 0.25), 1.0);
        let mut out = [0.0f32; 6];
        m.mix(&mut out);
        assert_eq!(&out[..4], &[0.5; 4]);
        assert_eq!(&out[4..], &[0.25; 2]);
        assert_eq!(m.voice_count(), 1);
        let mut out = [1.0f32; 6];
        m.mix(&mut out);
        assert_eq!(&out[..4], &[0.25; 4]);
        assert_eq!(&out[4..], &[0.0; 2]);
        assert!(!m.is_active());
    }

    #[test]
    fn gain_scales_linearly_and_is_clamped() {
        let mut m = Mixer::new();
        m.add(ramp(4, 0.5), 0.5);
        let mut out = [0.0f32; 4];
        m.mix(&mut out);
        assert_eq!(out, [0.25; 4]);

        m.add(ramp(4, 0.5), 7.0); // clamped to 1
        m.mix(&mut out);
        assert_eq!(out, [0.5; 4]);

        m.add(ramp(4, 0.5), f32::NAN); // ignored
        m.add(ramp(4, 0.5), 0.0); // ignored
        assert!(!m.is_active());
    }

    #[test]
    fn output_never_exceeds_full_scale() {
        let mut m = Mixer::new();
        for _ in 0..MAX_VOICES + 3 {
            m.add(ramp(16, 0.5), 1.0);
        }
        assert_eq!(m.voice_count(), MAX_VOICES);
        let mut out = [0.0f32; 16];
        m.mix(&mut out);
        assert!(out.iter().all(|&x| x <= 1.0 && x > 0.85));
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.5), -0.5);
    }
}
