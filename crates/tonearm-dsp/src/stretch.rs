//! Speed and pitch (A16.9): WSOLA time-stretching plus a cubic resampler.
//!
//! Output tempo `speed` and pitch ratio `r = 2^(semitones/12)` are reached by
//! stretching the tempo by `speed / r` with WSOLA (pitch kept), then
//! resampling by `r` (pitch and tempo both scaled by `r`).
//!
//! WSOLA: 24 ms Hann frames overlap-added at a 12 ms synthesis hop; each
//! new frame is taken within ±6 ms of its nominal analysis position, at the
//! offset whose first half best matches the natural continuation of the
//! previous frame (normalised cross-correlation on a mono sum: every offset
//! scored on 4× decimated sums, then the best ±2 refined on full sums).
//! Scoring every offset matters: a grid of every 2nd offset can tie between
//! two neighbours of an off-grid optimum and settle one sample off at the
//! edge of the range, a phase jump heard as roughness.
//!
//! When `speed == 1` and `pitch == 0` and the stage has not been engaged
//! since the last [`Tempo::reset`], audio passes through unchanged.

use crate::MAX_CHANNELS;

const FRAME_MS: f32 = 24.0;
const TOL_MS: f32 = 6.0;
/// Most frames accepted by one `push`.
pub const MAX_PUSH: usize = 4096;
const MAX_TEMPO: f64 = 6.0;

#[derive(Debug, Clone)]
pub struct Tempo {
    ch: usize,
    speed: f64,
    ratio: f64,
    engaged: bool,
    n: usize,
    hop: usize,
    tol: usize,
    window: Vec<f32>,
    inbuf: Vec<f32>,
    in_len: usize,
    in_cap: usize,
    in_pos: f64,
    prev: usize,
    first: bool,
    ola: Vec<f32>,
    mono: Vec<f32>,
    /// WSOLA output waiting for the resampler.
    mid: Vec<f32>,
    mid_len: usize,
    rs_t: f64,
    out: Vec<f32>,
    out_len: usize,
    out_cap: usize,
    /// `finish` was called (silence padding follows the real input).
    finished: bool,
    /// Frames ever appended to `out`, and the cap set by `finish`.
    out_total: u64,
    out_cap_total: u64,
}

impl Tempo {
    pub fn new(rate: u32, channels: usize) -> Tempo {
        let ch = channels.clamp(1, MAX_CHANNELS);
        let n = (((FRAME_MS * 0.001 * rate as f32) as usize) / 2 * 2).max(16);
        let hop = n / 2;
        let tol = ((TOL_MS * 0.001 * rate as f32) as usize).max(2);
        let in_cap = 2 * n + 2 * tol + (hop as f64 * MAX_TEMPO) as usize + MAX_PUSH + 8;
        let out_cap = 4 * n + 2 * MAX_PUSH;
        let window = (0..n)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / n as f32).cos())
            .collect();
        Tempo {
            ch,
            speed: 1.0,
            ratio: 1.0,
            engaged: false,
            n,
            hop,
            tol,
            window,
            inbuf: vec![0.0; in_cap * ch],
            in_len: 0,
            in_cap,
            in_pos: 0.0,
            prev: 0,
            first: true,
            ola: vec![0.0; n * ch],
            mono: vec![0.0; in_cap],
            mid: vec![0.0; (2 * n + 8) * ch],
            mid_len: 0,
            rs_t: 0.0,
            out: vec![0.0; out_cap * ch],
            out_len: 0,
            out_cap,
            finished: false,
            out_total: 0,
            out_cap_total: u64::MAX,
        }
    }

    pub fn channels(&self) -> usize {
        self.ch
    }

    /// Sets speed (0.5–3.0) and pitch (semitones, ±12).
    pub fn set(&mut self, speed: f32, semitones: f32) {
        self.speed = f64::from(speed.clamp(0.5, 3.0));
        self.ratio = 2f64.powf(f64::from(semitones.clamp(-12.0, 12.0)) / 12.0);
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// True when audio passes straight through.
    pub fn is_bypassed(&self) -> bool {
        !self.engaged && self.speed == 1.0 && self.ratio == 1.0
    }

    /// Starts afresh at a discontinuity (track change, seek): drops input not
    /// yet processed but keeps output already produced. Re-enables
    /// pass-through when speed and pitch are neutral.
    pub fn reset(&mut self) {
        self.engaged = false;
        self.in_len = 0;
        self.in_pos = 0.0;
        self.prev = 0;
        self.first = true;
        self.ola.iter_mut().for_each(|v| *v = 0.0);
        self.mid_len = 0;
        self.rs_t = 0.0;
        self.finished = false;
        self.out_cap_total = u64::MAX;
    }

    /// [`Tempo::reset`] and also drops produced output.
    pub fn clear(&mut self) {
        self.reset();
        self.out_len = 0;
    }

    /// Input is over (end of queue): pads with silence so everything pushed
    /// so far comes out. Idempotent until the next `push` or `reset`.
    pub fn finish(&mut self) {
        if self.finished || self.is_bypassed() {
            return;
        }
        self.finished = true;
        let expected = (self.buffered_out() - self.out_len as f64).round().max(0.0) as u64;
        self.out_cap_total = self.out_total + expected;
        let pad = (self.n + 2 * self.tol + (self.hop as f64 * MAX_TEMPO) as usize)
            .min(self.in_cap - self.in_len);
        let i = self.in_len * self.ch;
        self.inbuf[i..i + pad * self.ch]
            .iter_mut()
            .for_each(|v| *v = 0.0);
        self.in_len += pad;
        // Flush the resampler's last frames too.
        let m = self.mid_len * self.ch;
        let extra = 4.min(self.mid.len() / self.ch - self.mid_len);
        self.mid[m..m + extra * self.ch]
            .iter_mut()
            .for_each(|v| *v = 0.0);
        self.mid_len += extra;
        self.run();
    }

    /// More processing possible after `finish` (output room was short).
    pub fn pump(&mut self) {
        if self.finished {
            self.run();
        }
    }

    /// Frames of input `push` can take now.
    pub fn free_input(&self) -> usize {
        if self.is_bypassed() {
            return MAX_PUSH.min(self.out_cap - self.out_len);
        }
        (self.in_cap - self.in_len).min(MAX_PUSH)
    }

    /// Output frames ready.
    pub fn available(&self) -> usize {
        self.out_len
    }

    /// Frames held inside (input not yet consumed plus output not yet pulled),
    /// in output frames, for latency estimates.
    pub fn buffered_out(&self) -> f64 {
        let pending_in = (self.in_len as f64 - self.in_pos).max(0.0) + self.mid_len as f64;
        self.out_len as f64 + pending_in / self.speed
    }

    /// Takes up to [`Tempo::free_input`] frames; returns frames taken.
    pub fn push(&mut self, input: &[f32]) -> usize {
        let ch = self.ch;
        let frames = (input.len() / ch).min(self.free_input());
        if frames == 0 {
            return 0;
        }
        if self.is_bypassed() {
            let o = self.out_len * ch;
            self.out[o..o + frames * ch].copy_from_slice(&input[..frames * ch]);
            self.out_len += frames;
            self.out_total += frames as u64;
            return frames;
        }
        self.engaged = true;
        self.finished = false;
        let i = self.in_len * ch;
        self.inbuf[i..i + frames * ch].copy_from_slice(&input[..frames * ch]);
        self.in_len += frames;
        self.run();
        frames
    }

    /// Copies up to `out.len() / channels` frames out; returns frames copied.
    pub fn pull(&mut self, out: &mut [f32]) -> usize {
        let ch = self.ch;
        let frames = (out.len() / ch).min(self.out_len);
        out[..frames * ch].copy_from_slice(&self.out[..frames * ch]);
        self.out.copy_within(frames * ch..self.out_len * ch, 0);
        self.out_len -= frames;
        frames
    }

    fn run(&mut self) {
        loop {
            // Resample what WSOLA produced.
            self.resample();
            let room_out = self.out_cap - self.out_len;
            let need_out = ((self.hop as f64 / self.ratio) as usize) + 8;
            if room_out < need_out || self.mid_len + self.hop > self.mid.len() / self.ch {
                return;
            }
            if !self.step() {
                return;
            }
        }
    }

    /// One WSOLA frame. Returns false when more input is needed.
    fn step(&mut self) -> bool {
        let (n, hop, tol, ch) = (self.n, self.hop, self.tol, self.ch);
        let nominal = self.in_pos.round() as usize;
        if nominal + tol + n > self.in_len {
            return false;
        }
        let best = if self.first {
            self.first = false;
            nominal
        } else {
            let tpl = self.prev + hop;
            if tpl + n > self.in_len {
                return false;
            }
            self.search(nominal, tpl)
        };
        // Overlap-add the windowed frame.
        for (i, w) in self.window.iter().enumerate() {
            let src = (best + i) * ch;
            let dst = i * ch;
            for c in 0..ch {
                self.ola[dst + c] += self.inbuf[src + c] * w;
            }
        }
        let m = self.mid_len * ch;
        self.mid[m..m + hop * ch].copy_from_slice(&self.ola[..hop * ch]);
        self.mid_len += hop;
        self.ola.copy_within(hop * ch.., 0);
        self.ola[(n - hop) * ch..].iter_mut().for_each(|v| *v = 0.0);
        self.prev = best;
        let tempo = (self.speed / self.ratio).clamp(1.0 / MAX_TEMPO, MAX_TEMPO);
        self.in_pos += hop as f64 * tempo;
        // Drop input no longer reachable.
        let keep_from = self.prev.min((self.in_pos as usize).saturating_sub(tol));
        if keep_from > 0 {
            self.inbuf.copy_within(keep_from * ch..self.in_len * ch, 0);
            self.in_len -= keep_from;
            self.in_pos -= keep_from as f64;
            self.prev -= keep_from;
        }
        true
    }

    fn search(&mut self, nominal: usize, tpl: usize) -> usize {
        let (ch, tol) = (self.ch, self.tol);
        let len = self.n / 2;
        let lo = nominal.saturating_sub(tol);
        let hi = (nominal + tol).min(self.in_len - self.n);
        let span_end = (hi + len).max(tpl + len).min(self.in_len);
        let span_start = lo.min(tpl);
        for x in span_start..span_end {
            let f = &self.inbuf[x * ch..(x + 1) * ch];
            self.mono[x] = f.iter().sum();
        }
        let mono = &self.mono;
        let score = |c: usize, step: usize| -> f32 {
            let (mut xy, mut yy) = (0f32, 1e-9f32);
            let mut j = 0;
            while j < len {
                let a = mono[tpl + j];
                let b = mono[c + j];
                xy += a * b;
                yy += b * b;
                j += step;
            }
            xy / yy.sqrt()
        };
        let mut best = nominal.clamp(lo, hi);
        let mut best_s = f32::MIN;
        let mut c = lo;
        while c <= hi {
            let s = score(c, 4);
            if s > best_s {
                best_s = s;
                best = c;
            }
            c += 1;
        }
        let (rlo, rhi) = (best.saturating_sub(2).max(lo), (best + 2).min(hi));
        best_s = f32::MIN;
        for c in rlo..=rhi {
            let s = score(c, 1);
            if s > best_s {
                best_s = s;
                best = c;
            }
        }
        best
    }

    fn resample(&mut self) {
        let ch = self.ch;
        let allowed = self.out_cap_total.saturating_sub(self.out_total);
        if allowed == 0 {
            // Past the end of the real input: only padding is left.
            self.mid_len = 0;
            return;
        }
        if self.ratio == 1.0 {
            let frames = self
                .mid_len
                .min(self.out_cap - self.out_len)
                .min(allowed.min(usize::MAX as u64) as usize);
            let o = self.out_len * ch;
            self.out[o..o + frames * ch].copy_from_slice(&self.mid[..frames * ch]);
            self.out_len += frames;
            self.out_total += frames as u64;
            self.mid.copy_within(frames * ch..self.mid_len * ch, 0);
            self.mid_len -= frames;
            return;
        }
        // Cubic Hermite around position t (needs t−1 .. t+2).
        while self.rs_t + 3.0 < self.mid_len as f64
            && self.out_len < self.out_cap
            && self.out_total < self.out_cap_total
        {
            let i = self.rs_t.floor() as usize + 1;
            let x = (self.rs_t - self.rs_t.floor()) as f32;
            let o = self.out_len * ch;
            for c in 0..ch {
                let p0 = self.mid[(i - 1) * ch + c];
                let p1 = self.mid[i * ch + c];
                let p2 = self.mid[(i + 1) * ch + c];
                let p3 = self.mid[(i + 2) * ch + c];
                let a = -0.5 * p0 + 1.5 * p1 - 1.5 * p2 + 0.5 * p3;
                let b = p0 - 2.5 * p1 + 2.0 * p2 - 0.5 * p3;
                let cc = -0.5 * p0 + 0.5 * p2;
                self.out[o + c] = ((a * x + b) * x + cc) * x + p1;
            }
            self.out_len += 1;
            self.out_total += 1;
            self.rs_t += self.ratio;
        }
        let drop = (self.rs_t.floor() as usize).min(self.mid_len);
        if drop > 0 {
            self.mid.copy_within(drop * ch..self.mid_len * ch, 0);
            self.mid_len -= drop;
            self.rs_t -= drop as f64;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neutral_is_bit_exact() {
        let mut t = Tempo::new(48_000, 2);
        let input: Vec<f32> = (0..2000).map(|i| (i as f32 * 0.37).sin()).collect();
        assert_eq!(t.push(&input), 1000);
        let mut out = vec![0f32; 2000];
        assert_eq!(t.pull(&mut out), 1000);
        assert_eq!(out, input);
    }
}
