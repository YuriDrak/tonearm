//! Look-ahead true-peak limiter.
//!
//! Detector: the larger of the sample peak and a 4× oversampled estimate of
//! the inter-sample peaks (127-tap Kaiser-windowed sinc, passband to 0.45·fs,
//! three fractional phases), linked across channels.
//!
//! Gain: the per-sample target `min(1, ceiling / peak)` goes through a
//! sliding minimum over the look-ahead window, an instant-attack/one-pole
//! release, then a moving average of the same length. Every average that
//! covers a peak only contains values at or below that peak's target, so the
//! gain applied to it never lets it exceed the ceiling, and gain changes are
//! ramps of at least the look-ahead length (no clicks). The audio is delayed
//! by look-ahead + detector delay.

use crate::MAX_CHANNELS;
use crate::util::Smoother;

/// Input samples per phase.
const HIST: usize = 32;
/// Taps of the interpolation prototype (odd: phase 3 lands on input samples).
const TAPS: usize = 4 * HIST - 1;
/// The fractional points lie between x[n − DET_DELAY − 1] and x[n − DET_DELAY].
const DET_DELAY: usize = (TAPS - 1) / 2 / 4;
/// Kaiser window shape (≈ 55 dB stop band).
const KAISER_BETA: f64 = 5.0;

/// Modified Bessel function of the first kind, order 0 (series).
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term) = (1.0, 1.0);
    for k in 1..40 {
        term *= (x / (2.0 * k as f64)).powi(2);
        sum += term;
        if term < 1e-12 * sum {
            break;
        }
    }
    sum
}
/// Internal margin under the ceiling for the interpolator's estimation error.
const MARGIN: f32 = 0.985; // ≈ −0.13 dB

/// Polyphase coefficients for phases 0..3 (phase 3 ≈ the sample itself).
fn design() -> [[f32; HIST]; 3] {
    let mut h = [0f64; TAPS];
    let c = (TAPS - 1) as f64 / 2.0;
    for (i, v) in h.iter_mut().enumerate() {
        let x = (i as f64 - c) / 4.0;
        let sinc = if x == 0.0 {
            1.0
        } else {
            (std::f64::consts::PI * x).sin() / (std::f64::consts::PI * x)
        };
        let r = (i as f64 - c) / c;
        let win = bessel_i0(KAISER_BETA * (1.0 - r * r).max(0.0).sqrt()) / bessel_i0(KAISER_BETA);
        *v = sinc * win;
    }
    let mut p = [[0f32; HIST]; 3];
    for (k, phase) in p.iter_mut().enumerate() {
        let sum: f64 = (0..HIST)
            .filter_map(|j| h.get(4 * j + k))
            .copied()
            .sum::<f64>();
        for (j, c) in phase.iter_mut().enumerate() {
            if let Some(v) = h.get(4 * j + k) {
                *c = (v / sum) as f32;
            }
        }
    }
    p
}

/// Streaming 4× true-peak estimator for one channel group.
#[derive(Debug, Clone)]
pub struct TruePeak {
    phases: [[f32; HIST]; 3],
    hist: [[f32; HIST]; MAX_CHANNELS],
    pos: usize,
}

impl Default for TruePeak {
    fn default() -> Self {
        TruePeak {
            phases: design(),
            hist: [[0.0; HIST]; MAX_CHANNELS],
            pos: 0,
        }
    }
}

impl TruePeak {
    pub fn reset(&mut self) {
        self.hist = [[0.0; HIST]; MAX_CHANNELS];
        self.pos = 0;
    }

    /// Pushes one frame; returns the largest interpolated magnitude in the
    /// interval between the frames `DET_DELAY + 1` and `DET_DELAY` ago.
    #[inline]
    pub fn push(&mut self, frame: &[f32]) -> f32 {
        self.pos = (self.pos + 1) % HIST;
        let mut peak = 0f32;
        for (c, &x) in frame.iter().enumerate().take(MAX_CHANNELS) {
            let h = &mut self.hist[c];
            h[self.pos] = x;
            for ph in &self.phases {
                let mut acc = 0f32;
                let mut i = self.pos;
                for &k in ph {
                    acc += k * h[i];
                    i = if i == 0 { HIST - 1 } else { i - 1 };
                }
                peak = peak.max(acc.abs());
            }
        }
        peak
    }
}

/// Gain parameters (control side).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LimiterParams {
    pub enabled: bool,
    pub ceiling: f32,
    pub release: f32,
    pub lookahead: usize,
}

impl Default for LimiterParams {
    fn default() -> Self {
        LimiterParams {
            enabled: false,
            ceiling: 1.0,
            release: 0.0,
            lookahead: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Limiter {
    p: LimiterParams,
    ceiling: Smoother,
    tp: TruePeak,
    /// Frame peaks waiting for the interval on their right.
    abs_hist: [f32; DET_DELAY + 2],
    seg_prev: f32,
    /// Target gains in the look-ahead window (sliding minimum as a monotonic deque).
    dq_val: Vec<f32>,
    dq_idx: Vec<u64>,
    dq_head: usize,
    dq_len: usize,
    /// Released minima in the averaging window.
    avg_ring: Vec<f32>,
    avg_sum: f64,
    released: f32,
    /// Audio delay line, interleaved.
    delay: Vec<f32>,
    delay_frames: usize,
    wpos: usize,
    n: u64,
    max_lookahead: usize,
}

impl Limiter {
    /// `max_lookahead` frames are allocated up front.
    pub fn new(max_lookahead: usize, glide: u32) -> Self {
        let max_lookahead = max_lookahead.max(1);
        let cap = max_lookahead + 1;
        let delay_frames = max_lookahead + DET_DELAY + 2;
        Limiter {
            p: LimiterParams::default(),
            ceiling: Smoother::new(1.0, glide),
            tp: TruePeak::default(),
            abs_hist: [0.0; DET_DELAY + 2],
            seg_prev: 0.0,
            dq_val: vec![1.0; cap],
            dq_idx: vec![0; cap],
            dq_head: 0,
            dq_len: 0,
            avg_ring: vec![1.0; cap],
            avg_sum: 0.0,
            released: 1.0,
            delay: vec![0.0; delay_frames * MAX_CHANNELS],
            delay_frames,
            wpos: 0,
            n: 0,
            max_lookahead,
        }
    }

    pub fn enabled(&self) -> bool {
        self.p.enabled
    }

    /// Frames of delay this limiter adds while enabled.
    pub fn latency(&self) -> usize {
        if self.p.enabled {
            self.p.lookahead + DET_DELAY
        } else {
            0
        }
    }

    pub fn configure(&mut self, mut p: LimiterParams, reset: bool) {
        p.lookahead = p.lookahead.clamp(1, self.max_lookahead);
        let structural = p.lookahead != self.p.lookahead || p.enabled != self.p.enabled;
        self.p = p;
        if reset || structural {
            self.ceiling.reset(p.ceiling);
            self.reset();
        } else {
            self.ceiling.set(p.ceiling);
        }
    }

    fn reset(&mut self) {
        self.tp.reset();
        self.abs_hist = [0.0; DET_DELAY + 2];
        self.seg_prev = 0.0;
        self.dq_head = 0;
        self.dq_len = 0;
        self.avg_ring.iter_mut().for_each(|v| *v = 1.0);
        self.avg_sum = self.p.lookahead as f64;
        self.released = 1.0;
        self.delay.iter_mut().for_each(|v| *v = 0.0);
        self.wpos = 0;
        self.n = 0;
    }

    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        if !self.p.enabled {
            return;
        }
        let ch = channels.min(MAX_CHANNELS);
        let l = self.p.lookahead;
        let total_delay = l + DET_DELAY;
        let cap = self.dq_val.len();
        for frame in buf.chunks_exact_mut(channels) {
            let ceiling = self.ceiling.tick() * MARGIN;
            // Detector for the frame DET_DELAY + 1 ago.
            let seg = self.tp.push(&frame[..ch]);
            let mut fpeak = 0f32;
            for s in &frame[..ch] {
                fpeak = fpeak.max(s.abs());
            }
            self.abs_hist.rotate_right(1);
            self.abs_hist[0] = fpeak;
            let peak = self.abs_hist[DET_DELAY + 1].max(self.seg_prev).max(seg);
            self.seg_prev = seg;
            let target = if peak > ceiling { ceiling / peak } else { 1.0 };

            // Sliding minimum over the last `l` targets.
            let idx = self.n;
            while self.dq_len > 0 {
                let back = (self.dq_head + self.dq_len - 1) % cap;
                if self.dq_val[back] >= target {
                    self.dq_len -= 1;
                } else {
                    break;
                }
            }
            let slot = (self.dq_head + self.dq_len) % cap;
            self.dq_val[slot] = target;
            self.dq_idx[slot] = idx;
            self.dq_len += 1;
            while self.dq_idx[self.dq_head] + (l as u64) <= idx {
                self.dq_head = (self.dq_head + 1) % cap;
                self.dq_len -= 1;
            }
            let min = self.dq_val[self.dq_head];

            // Instant attack, one-pole release (never above the minimum).
            self.released = if min < self.released {
                min
            } else {
                min + self.p.release * (self.released - min)
            };
            let ai = (idx % l as u64) as usize;
            self.avg_sum += f64::from(self.released) - f64::from(self.avg_ring[ai]);
            self.avg_ring[ai] = self.released;
            let gain = ((self.avg_sum / l as f64) as f32).min(1.0);
            self.n += 1;

            // Delay the audio so the gain lines up with it.
            let rpos = (self.wpos + self.delay_frames - total_delay) % self.delay_frames;
            let (w, r) = (self.wpos * MAX_CHANNELS, rpos * MAX_CHANNELS);
            for (c, s) in frame[..ch].iter_mut().enumerate() {
                self.delay[w + c] = *s;
                let y = self.delay[r + c] * gain;
                // Safety net for sample peaks (numerical slack only).
                *s = y.clamp(-ceiling, ceiling);
            }
            self.wpos = (self.wpos + 1) % self.delay_frames;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolator_phases_sum_to_one() {
        for ph in design() {
            let s: f32 = ph.iter().sum();
            assert!((s - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn quiet_signal_is_only_delayed() {
        let mut lim = Limiter::new(480, 1);
        lim.configure(
            LimiterParams {
                enabled: true,
                ceiling: 1.0,
                release: 0.999,
                lookahead: 240,
            },
            true,
        );
        let input: Vec<f32> = (0..4000).map(|i| 0.3 * (i as f32 * 0.01).sin()).collect();
        let mut buf: Vec<f32> = input.iter().flat_map(|&s| [s, s]).collect();
        lim.process(&mut buf, 2);
        let d = lim.latency();
        for i in d..4000 {
            assert!((buf[i * 2] - input[i - d]).abs() < 1e-6);
        }
    }
}
