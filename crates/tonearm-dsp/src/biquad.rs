//! RBJ "Audio EQ Cookbook" biquads in transposed direct form II with `f64`
//! state, plus their analytic responses.
//!
//! Coefficients are designed on the control side (trigonometry is not done on
//! the audio thread). A running filter glides to new coefficients by linear
//! interpolation over a fixed number of samples; because the stability region
//! of `(a1, a2)` is convex, every intermediate filter is stable.

use crate::MAX_CHANNELS;
use crate::util::undenormal;
use std::f64::consts::PI;

/// Filter types of the parametric EQ (spec A16 §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum FilterKind {
    #[default]
    Peaking,
    LowShelf,
    HighShelf,
    LowPass,
    HighPass,
    BandPass,
    Notch,
    AllPass,
}

impl FilterKind {
    pub const ALL: [FilterKind; 8] = [
        FilterKind::Peaking,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowPass,
        FilterKind::HighPass,
        FilterKind::BandPass,
        FilterKind::Notch,
        FilterKind::AllPass,
    ];

    /// Whether the gain parameter has an effect.
    pub fn uses_gain(self) -> bool {
        matches!(
            self,
            FilterKind::Peaking | FilterKind::LowShelf | FilterKind::HighShelf
        )
    }

    pub fn is_shelf(self) -> bool {
        matches!(self, FilterKind::LowShelf | FilterKind::HighShelf)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FilterKind::Peaking => "peaking",
            FilterKind::LowShelf => "low_shelf",
            FilterKind::HighShelf => "high_shelf",
            FilterKind::LowPass => "low_pass",
            FilterKind::HighPass => "high_pass",
            FilterKind::BandPass => "band_pass",
            FilterKind::Notch => "notch",
            FilterKind::AllPass => "all_pass",
        }
    }

    pub fn parse(s: &str) -> Option<FilterKind> {
        FilterKind::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// How the width of a shelf is given.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Width {
    Q(f64),
    /// RBJ shelf slope S (1.0 = steepest without overshoot).
    Slope(f64),
}

/// Normalised biquad coefficients (`a0 = 1`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coefs {
    pub const IDENTITY: Coefs = Coefs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    pub fn is_identity(&self) -> bool {
        *self == Coefs::IDENTITY
    }

    /// RBJ cookbook design. `freq` is clamped below Nyquist; a gain filter at
    /// 0 dB returns exactly [`Coefs::IDENTITY`].
    pub fn design(kind: FilterKind, freq: f64, gain_db: f64, width: Width, rate: f64) -> Coefs {
        if kind.uses_gain() && gain_db == 0.0 {
            return Coefs::IDENTITY;
        }
        let nyq = rate * 0.5;
        let f = freq.clamp(1.0, nyq * 0.999);
        let w0 = 2.0 * PI * f / rate;
        let (sin, cos) = w0.sin_cos();
        let a = 10f64.powf(gain_db / 40.0);
        let alpha = match width {
            Width::Q(q) => sin / (2.0 * q.max(1e-3)),
            Width::Slope(s) => {
                let s = s.max(1e-3);
                sin / 2.0 * (((a + 1.0 / a) * (1.0 / s - 1.0) + 2.0).max(0.0)).sqrt()
            }
        };
        let sa = 2.0 * a.sqrt() * alpha;
        let (b0, b1, b2, a0, a1, a2) = match kind {
            FilterKind::LowPass => (
                (1.0 - cos) / 2.0,
                1.0 - cos,
                (1.0 - cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::HighPass => (
                (1.0 + cos) / 2.0,
                -(1.0 + cos),
                (1.0 + cos) / 2.0,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::BandPass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::Notch => (1.0, -2.0 * cos, 1.0, 1.0 + alpha, -2.0 * cos, 1.0 - alpha),
            FilterKind::AllPass => (
                1.0 - alpha,
                -2.0 * cos,
                1.0 + alpha,
                1.0 + alpha,
                -2.0 * cos,
                1.0 - alpha,
            ),
            FilterKind::Peaking => (
                1.0 + alpha * a,
                -2.0 * cos,
                1.0 - alpha * a,
                1.0 + alpha / a,
                -2.0 * cos,
                1.0 - alpha / a,
            ),
            FilterKind::LowShelf => (
                a * ((a + 1.0) - (a - 1.0) * cos + sa),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos),
                a * ((a + 1.0) - (a - 1.0) * cos - sa),
                (a + 1.0) + (a - 1.0) * cos + sa,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos),
                (a + 1.0) + (a - 1.0) * cos - sa,
            ),
            FilterKind::HighShelf => (
                a * ((a + 1.0) + (a - 1.0) * cos + sa),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos),
                a * ((a + 1.0) + (a - 1.0) * cos - sa),
                (a + 1.0) - (a - 1.0) * cos + sa,
                2.0 * ((a - 1.0) - (a + 1.0) * cos),
                (a + 1.0) - (a - 1.0) * cos - sa,
            ),
        };
        Coefs {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }

    /// First-order low-pass (bilinear, matched at `freq`) as a biquad.
    pub fn one_pole_lowpass(freq: f64, rate: f64) -> Coefs {
        let k = (PI * freq.clamp(1.0, rate * 0.499) / rate).tan();
        let n = 1.0 / (1.0 + k);
        Coefs {
            b0: k * n,
            b1: k * n,
            b2: 0.0,
            a1: (k - 1.0) * n,
            a2: 0.0,
        }
    }

    /// Complex response at `freq` as (re, im).
    pub fn response(&self, freq: f64, rate: f64) -> (f64, f64) {
        let w = 2.0 * PI * freq / rate;
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        // z^-1 = cos w − j sin w
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let den = dr * dr + di * di;
        ((nr * dr + ni * di) / den, (ni * dr - nr * di) / den)
    }

    /// Magnitude response in dB at `freq`.
    pub fn response_db(&self, freq: f64, rate: f64) -> f64 {
        let (re, im) = self.response(freq, rate);
        10.0 * (re * re + im * im).max(1e-30).log10()
    }

    fn lerp(&self, other: &Coefs, t: f64) -> Coefs {
        Coefs {
            b0: self.b0 + (other.b0 - self.b0) * t,
            b1: self.b1 + (other.b1 - self.b1) * t,
            b2: self.b2 + (other.b2 - self.b2) * t,
            a1: self.a1 + (other.a1 - self.a1) * t,
            a2: self.a2 + (other.a2 - self.a2) * t,
        }
    }
}

/// A running biquad over up to [`MAX_CHANNELS`] interleaved channels.
#[derive(Debug, Clone)]
pub struct Biquad {
    from: Coefs,
    to: Coefs,
    cur: Coefs,
    /// Samples left in the glide from `from` to `to`.
    left: u32,
    len: u32,
    state: [[f64; 2]; MAX_CHANNELS],
}

impl Default for Biquad {
    fn default() -> Self {
        Biquad::new(Coefs::IDENTITY, 1)
    }
}

impl Biquad {
    pub fn new(c: Coefs, glide: u32) -> Self {
        Biquad {
            from: c,
            to: c,
            cur: c,
            left: 0,
            len: glide.max(1),
            state: [[0.0; 2]; MAX_CHANNELS],
        }
    }

    pub fn set_glide(&mut self, glide: u32) {
        self.len = glide.max(1);
    }

    /// Glides to `c` (no-op when already the target).
    pub fn set(&mut self, c: Coefs) {
        if c == self.to {
            return;
        }
        self.from = self.cur;
        self.to = c;
        self.left = self.len;
    }

    /// Jumps to `c` and clears the state.
    pub fn reset(&mut self, c: Coefs) {
        self.from = c;
        self.to = c;
        self.cur = c;
        self.left = 0;
        self.state = [[0.0; 2]; MAX_CHANNELS];
    }

    /// Settled on the identity filter: processing can be skipped.
    pub fn is_neutral(&self) -> bool {
        self.left == 0 && self.to.is_identity()
    }

    pub fn coefs(&self) -> Coefs {
        self.to
    }

    /// Filters `buf` (interleaved, `channels` wide) in place.
    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        let ch = channels.min(MAX_CHANNELS);
        if self.is_neutral() {
            // Keep the state clean so a later re-enable starts from rest.
            self.state = [[0.0; 2]; MAX_CHANNELS];
            return;
        }
        for frame in buf.chunks_exact_mut(channels) {
            if self.left > 0 {
                self.left -= 1;
                let t = 1.0 - f64::from(self.left) / f64::from(self.len);
                self.cur = if self.left == 0 {
                    self.to
                } else {
                    self.from.lerp(&self.to, t)
                };
            }
            let c = self.cur;
            for (x, s) in frame[..ch].iter_mut().zip(self.state.iter_mut()) {
                let xin = f64::from(*x);
                let y = c.b0 * xin + s[0];
                s[0] = undenormal(c.b1 * xin - c.a1 * y + s[1]);
                s[1] = undenormal(c.b2 * xin - c.a2 * y);
                *x = y as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_gain_is_identity() {
        for k in [
            FilterKind::Peaking,
            FilterKind::LowShelf,
            FilterKind::HighShelf,
        ] {
            assert!(Coefs::design(k, 1000.0, 0.0, Width::Q(1.0), 48_000.0).is_identity());
        }
    }

    #[test]
    fn peaking_hits_gain_at_centre() {
        let c = Coefs::design(FilterKind::Peaking, 1000.0, 6.0, Width::Q(1.0), 48_000.0);
        assert!((c.response_db(1000.0, 48_000.0) - 6.0).abs() < 1e-9);
        assert!(c.response_db(20.0, 48_000.0).abs() < 0.05);
    }

    #[test]
    fn shelves_reach_gain() {
        let ls = Coefs::design(
            FilterKind::LowShelf,
            200.0,
            -8.0,
            Width::Slope(1.0),
            48_000.0,
        );
        assert!((ls.response_db(5.0, 48_000.0) + 8.0).abs() < 0.01);
        assert!(ls.response_db(20_000.0, 48_000.0).abs() < 0.01);
        let hs = Coefs::design(
            FilterKind::HighShelf,
            4000.0,
            5.0,
            Width::Q(0.707),
            48_000.0,
        );
        assert!((hs.response_db(23_000.0, 48_000.0) - 5.0).abs() < 0.05);
    }

    #[test]
    fn notch_and_pass() {
        let n = Coefs::design(FilterKind::Notch, 1000.0, 0.0, Width::Q(2.0), 48_000.0);
        assert!(n.response_db(1000.0, 48_000.0) < -100.0);
        let lp = Coefs::design(
            FilterKind::LowPass,
            1000.0,
            0.0,
            Width::Q(std::f64::consts::FRAC_1_SQRT_2),
            48_000.0,
        );
        assert!((lp.response_db(1000.0, 48_000.0) + 3.01).abs() < 0.01);
        let ap = Coefs::design(FilterKind::AllPass, 1000.0, 0.0, Width::Q(0.7), 48_000.0);
        assert!(ap.response_db(321.0, 48_000.0).abs() < 1e-9);
    }
}
