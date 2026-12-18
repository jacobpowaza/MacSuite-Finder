//! Frame-rate independent animation: damped springs (SwiftUI-compatible parameters) and
//! cubic-bezier timing curves (Core Animation compatible).

/// Spring parameters in SwiftUI terms: `response` is the period of the undamped oscillation in
/// seconds, `damping` is the damping fraction (1 = critically damped, < 1 bounces).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spring {
    pub response: f32,
    pub damping: f32,
}

impl Spring {
    pub const fn new(response: f32, damping: f32) -> Spring {
        Spring { response, damping }
    }
    /// SwiftUI `.smooth`: no bounce.
    pub const SMOOTH: Spring = Spring::new(0.5, 1.0);
    /// SwiftUI `.snappy`: quick with a hint of bounce.
    pub const SNAPPY: Spring = Spring::new(0.4, 0.85);
    /// SwiftUI `.bouncy`.
    pub const BOUNCY: Spring = Spring::new(0.5, 0.7);
    /// SwiftUI `.spring()` default.
    pub const DEFAULT: Spring = Spring::new(0.55, 0.825);
    /// Liquid Glass interactive press / release response.
    pub const GLASS_PRESS: Spring = Spring::new(0.28, 0.72);
    /// Fast UI state changes (hover, selection fills).
    pub const QUICK: Spring = Spring::new(0.22, 1.0);
    /// Interactive rubber band snap back (UIScrollView-like).
    pub const RUBBER: Spring = Spring::new(0.4, 1.0);

    /// Advance `(x, v)` where `x` is the displacement from the target, by `dt` seconds.
    pub fn step(&self, x: f32, v: f32, dt: f32) -> (f32, f32) {
        let w0 = std::f32::consts::TAU / self.response.max(1e-3);
        let z = self.damping.max(0.0);
        if dt <= 0.0 {
            return (x, v);
        }
        if (z - 1.0).abs() < 1e-4 {
            let a = x;
            let b = v + w0 * x;
            let e = (-w0 * dt).exp();
            let nx = (a + b * dt) * e;
            let nv = (b - w0 * (a + b * dt)) * e;
            (nx, nv)
        } else if z < 1.0 {
            let wd = w0 * (1.0 - z * z).sqrt();
            let a = x;
            let b = (v + z * w0 * x) / wd;
            let e = (-z * w0 * dt).exp();
            let (s, c) = (wd * dt).sin_cos();
            let nx = e * (a * c + b * s);
            let nv = e * ((b * wd - z * w0 * a) * c - (a * wd + z * w0 * b) * s);
            (nx, nv)
        } else {
            let sq = (z * z - 1.0).sqrt();
            let r1 = -w0 * (z - sq);
            let r2 = -w0 * (z + sq);
            let c2 = (v - r1 * x) / (r2 - r1);
            let c1 = x - c2;
            let e1 = (r1 * dt).exp();
            let e2 = (r2 * dt).exp();
            (c1 * e1 + c2 * e2, c1 * r1 * e1 + c2 * r2 * e2)
        }
    }

    /// Approximate time until the spring settles within `eps` (relative) from rest.
    pub fn settle_time(&self, eps: f32) -> f32 {
        let w0 = std::f32::consts::TAU / self.response.max(1e-3);
        let z = self.damping.clamp(0.05, 1.0);
        (-(eps.max(1e-6)).ln()) / (z * w0)
    }
}

/// Cubic bezier timing function (x1, y1, x2, y2) like `CAMediaTimingFunction`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bezier(pub f32, pub f32, pub f32, pub f32);

impl Bezier {
    pub const LINEAR: Bezier = Bezier(0.0, 0.0, 1.0, 1.0);
    /// kCAMediaTimingFunctionDefault
    pub const DEFAULT: Bezier = Bezier(0.25, 0.1, 0.25, 1.0);
    pub const EASE_IN: Bezier = Bezier(0.42, 0.0, 1.0, 1.0);
    pub const EASE_OUT: Bezier = Bezier(0.0, 0.0, 0.58, 1.0);
    pub const EASE_IN_OUT: Bezier = Bezier(0.42, 0.0, 0.58, 1.0);

    fn sample(a: f32, b: f32, t: f32) -> f32 {
        // B(t) for control points 0, a, b, 1
        let u = 1.0 - t;
        3.0 * u * u * t * a + 3.0 * u * t * t * b + t * t * t
    }
    fn deriv(a: f32, b: f32, t: f32) -> f32 {
        let u = 1.0 - t;
        3.0 * u * u * a + 6.0 * u * t * (b - a) + 3.0 * t * t * (1.0 - b)
    }
    /// Progress (0..1) for linear time `x` (0..1).
    pub fn eval(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        if x == 0.0 || x == 1.0 {
            return x;
        }
        let mut t = x;
        for _ in 0..8 {
            let fx = Self::sample(self.0, self.2, t) - x;
            let d = Self::deriv(self.0, self.2, t);
            if fx.abs() < 1e-6 {
                break;
            }
            if d.abs() < 1e-6 {
                break;
            }
            t = (t - fx / d).clamp(0.0, 1.0);
        }
        // bisection fallback for robustness
        let fx = Self::sample(self.0, self.2, t) - x;
        if fx.abs() > 1e-4 {
            let (mut lo, mut hi) = (0.0f32, 1.0f32);
            t = x;
            for _ in 0..30 {
                let v = Self::sample(self.0, self.2, t);
                if (v - x).abs() < 1e-6 {
                    break;
                }
                if v < x {
                    lo = t
                } else {
                    hi = t
                }
                t = (lo + hi) * 0.5;
            }
        }
        Self::sample(self.1, self.3, t)
    }
}

/// How an animated value moves toward its target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Motion {
    Spring(Spring),
    /// Timed curve; retargeting restarts the curve from the current value.
    Curve { duration: f32, curve: Bezier },
    Instant,
}

impl From<Spring> for Motion {
    fn from(s: Spring) -> Motion {
        Motion::Spring(s)
    }
}

/// One animated scalar.
#[derive(Clone, Copy, Debug)]
pub struct Anim {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    from: f32,
    elapsed: f32,
    motion: Motion,
}

impl Anim {
    pub fn new(v: f32) -> Anim {
        Anim { value: v, velocity: 0.0, target: v, from: v, elapsed: 0.0, motion: Motion::Instant }
    }
    pub fn set_target(&mut self, target: f32, motion: Motion) {
        if (target - self.target).abs() > 1e-6 || motion != self.motion {
            if let Motion::Curve { .. } = motion {
                self.from = self.value;
                self.elapsed = 0.0;
            }
            self.target = target;
            self.motion = motion;
        }
    }
    pub fn snap(&mut self, v: f32) {
        self.value = v;
        self.target = v;
        self.velocity = 0.0;
    }
    pub fn is_settled(&self) -> bool {
        let scale = self.target.abs().max(1.0);
        (self.value - self.target).abs() < 1e-3 * scale && self.velocity.abs() < 1e-2 * scale
    }
    pub fn step(&mut self, dt: f32) {
        match self.motion {
            Motion::Instant => {
                self.value = self.target;
                self.velocity = 0.0;
            }
            Motion::Spring(s) => {
                // Sub-step long frames for stability of the analytic form with large dt is not
                // needed (exact solution), but clamp pathological pauses.
                let dt = dt.min(0.25);
                let (x, v) = s.step(self.value - self.target, self.velocity, dt);
                self.value = self.target + x;
                self.velocity = v;
                if self.is_settled() {
                    self.value = self.target;
                    self.velocity = 0.0;
                }
            }
            Motion::Curve { duration, curve } => {
                self.elapsed += dt;
                let t = if duration <= 0.0 { 1.0 } else { (self.elapsed / duration).min(1.0) };
                let prev = self.value;
                self.value = self.from + (self.target - self.from) * curve.eval(t);
                self.velocity = if dt > 0.0 { (self.value - prev) / dt } else { 0.0 };
                if t >= 1.0 {
                    self.value = self.target;
                    self.velocity = 0.0;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn simulate(s: Spring, fps: f32, secs: f32) -> f32 {
        let (mut x, mut v) = (1.0f32, 0.0f32);
        let dt = 1.0 / fps;
        let n = (secs * fps).round() as usize;
        for _ in 0..n {
            (x, v) = s.step(x, v, dt);
        }
        x
    }

    #[test]
    fn frame_rate_independent() {
        for s in [Spring::SMOOTH, Spring::BOUNCY, Spring::DEFAULT, Spring::new(0.3, 1.6)] {
            let a = simulate(s, 60.0, 0.25);
            let b = simulate(s, 144.0, 0.25);
            let c = simulate(s, 240.0, 0.25);
            assert!((a - b).abs() < 1e-4, "{s:?} {a} {b}");
            assert!((a - c).abs() < 1e-4, "{s:?} {a} {c}");
        }
    }

    #[test]
    fn springs_settle() {
        for s in [Spring::SMOOTH, Spring::BOUNCY, Spring::QUICK] {
            let mut a = Anim::new(0.0);
            a.set_target(100.0, s.into());
            let mut t = 0.0;
            while !a.is_settled() && t < 5.0 {
                a.step(1.0 / 120.0);
                t += 1.0 / 120.0;
            }
            assert!(t < 3.0, "{s:?} took {t}");
            assert_eq!(a.value, 100.0);
        }
    }

    #[test]
    fn retarget_keeps_velocity() {
        let mut a = Anim::new(0.0);
        a.set_target(100.0, Spring::SMOOTH.into());
        for _ in 0..10 {
            a.step(1.0 / 60.0);
        }
        let v = a.velocity;
        a.set_target(0.0, Spring::SMOOTH.into());
        assert_eq!(a.velocity, v, "interruptible: velocity preserved on retarget");
    }

    #[test]
    fn bezier_endpoints_and_monotonic() {
        let b = Bezier::EASE_IN_OUT;
        assert_eq!(b.eval(0.0), 0.0);
        assert_eq!(b.eval(1.0), 1.0);
        let mut last = 0.0;
        for i in 1..=100 {
            let v = b.eval(i as f32 / 100.0);
            assert!(v >= last - 1e-5);
            last = v;
        }
        assert!((b.eval(0.5) - 0.5).abs() < 1e-3);
    }
}
