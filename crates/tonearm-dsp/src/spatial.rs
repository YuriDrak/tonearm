//! Stereo stages: crossfeed, virtualizer, mid/side width, mono and balance.
//! They act on the first two channels; other channels pass through.
//!
//! Crossfeed (Bauer/Linkwitz style) is `L' = L + k·LP(R − L)`,
//! `R' = R − k·LP(R − L)` with a first-order low-pass: a centred (mono)
//! signal passes unchanged, while low frequencies of a hard-panned source
//! reach the other ear `feed_db` lower. `k = 1 / (1 + 10^(feed_db/20))`.

use crate::biquad::Coefs;
use crate::config::VirtualizerMode;
use crate::util::Smoother;

/// Longest interaural delay we model (ms), sizes the delay lines.
const MAX_DELAY_MS: f32 = 0.7;

/// Crossfeed amount for a feed level in dB.
pub fn crossfeed_k(feed_db: f32) -> f32 {
    1.0 / (1.0 + 10f32.powf(feed_db / 20.0))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpatialParams {
    pub crossfeed: bool,
    pub xf_k: f32,
    pub xf_lp: Coefs,
    pub virt: VirtualizerMode,
    pub virt_amount: f32,
    pub virt_lp: Coefs,
    pub virt_hp: Coefs,
    pub virt_delay: usize,
    pub width: f32,
    pub mono: bool,
    pub gain_l: f32,
    pub gain_r: f32,
}

impl Default for SpatialParams {
    fn default() -> Self {
        SpatialParams {
            crossfeed: false,
            xf_k: 0.0,
            xf_lp: Coefs::IDENTITY,
            virt: VirtualizerMode::Off,
            virt_amount: 0.0,
            virt_lp: Coefs::IDENTITY,
            virt_hp: Coefs::IDENTITY,
            virt_delay: 0,
            width: 1.0,
            mono: false,
            gain_l: 1.0,
            gain_r: 1.0,
        }
    }
}

impl SpatialParams {
    pub fn build(c: &crate::config::SpatialConfig, rate: u32) -> SpatialParams {
        let fs = f64::from(rate);
        let (fc, feed) = c.crossfeed.effective();
        let bal = c.balance.clamp(-1.0, 1.0);
        let s = c.virtualizer_strength.clamp(0.0, 1.0);
        let (virt_amount, delay_ms) = match c.virtualizer {
            VirtualizerMode::Off => (0.0, 0.0),
            VirtualizerMode::Binaural => (0.45 * s, 0.3),
            VirtualizerMode::Transaural => (0.45 * s, 0.09),
        };
        SpatialParams {
            crossfeed: c.crossfeed.enabled,
            xf_k: crossfeed_k(feed),
            xf_lp: Coefs::one_pole_lowpass(f64::from(fc), fs),
            virt: if virt_amount > 0.0 {
                c.virtualizer
            } else {
                VirtualizerMode::Off
            },
            virt_amount,
            virt_lp: Coefs::one_pole_lowpass(1500.0, fs),
            virt_hp: crate::biquad::Coefs::design(
                crate::biquad::FilterKind::HighPass,
                200.0,
                0.0,
                crate::biquad::Width::Q(0.707),
                fs,
            ),
            virt_delay: ((delay_ms * 0.001 * rate as f32).round() as usize).max(1),
            width: c.width.clamp(0.0, 2.0),
            mono: c.mono,
            gain_l: if bal > 0.0 { 1.0 - bal } else { 1.0 },
            gain_r: if bal < 0.0 { 1.0 + bal } else { 1.0 },
        }
    }
}

/// First-order section state (`a2 = b2 = 0`).
#[derive(Debug, Clone, Copy, Default)]
struct OnePole {
    s: f64,
}

impl OnePole {
    #[inline]
    fn run(&mut self, c: &Coefs, x: f32) -> f32 {
        let x = f64::from(x);
        let y = c.b0 * x + self.s;
        self.s = crate::util::undenormal(c.b1 * x - c.a1 * y);
        y as f32
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Bq {
    s: [f64; 2],
}

impl Bq {
    #[inline]
    fn run(&mut self, c: &Coefs, x: f32) -> f32 {
        let x = f64::from(x);
        let y = c.b0 * x + self.s[0];
        self.s[0] = crate::util::undenormal(c.b1 * x - c.a1 * y + self.s[1]);
        self.s[1] = crate::util::undenormal(c.b2 * x - c.a2 * y);
        y as f32
    }
}

#[derive(Debug, Clone)]
pub struct Spatial {
    p: SpatialParams,
    xf: OnePole,
    xf_k: Smoother,
    virt_k: Smoother,
    virt_lp: [OnePole; 4],
    virt_hp: [Bq; 2],
    delay: Vec<[f32; 2]>,
    dpos: usize,
    width: Smoother,
    gl: Smoother,
    gr: Smoother,
}

impl Spatial {
    pub fn new(rate: u32, glide: u32) -> Self {
        let len = ((MAX_DELAY_MS * 0.001 * rate as f32) as usize).max(2) + 1;
        Spatial {
            p: SpatialParams::default(),
            xf: OnePole::default(),
            xf_k: Smoother::new(0.0, glide),
            virt_k: Smoother::new(0.0, glide),
            virt_lp: [OnePole::default(); 4],
            virt_hp: [Bq::default(); 2],
            delay: vec![[0.0; 2]; len],
            dpos: 0,
            width: Smoother::new(1.0, glide),
            gl: Smoother::new(1.0, glide),
            gr: Smoother::new(1.0, glide),
        }
    }

    pub fn configure(&mut self, mut p: SpatialParams, reset: bool) {
        p.virt_delay = p.virt_delay.min(self.delay.len() - 1);
        let xf_k = if p.crossfeed { p.xf_k } else { 0.0 };
        if reset {
            self.xf = OnePole::default();
            self.virt_lp = [OnePole::default(); 4];
            self.virt_hp = [Bq::default(); 2];
            self.delay.iter_mut().for_each(|d| *d = [0.0; 2]);
            self.xf_k.reset(xf_k);
            self.virt_k.reset(p.virt_amount);
            self.width.reset(p.width);
            self.gl.reset(p.gain_l);
            self.gr.reset(p.gain_r);
        } else {
            self.xf_k.set(xf_k);
            self.virt_k.set(p.virt_amount);
            self.width.set(p.width);
            self.gl.set(p.gain_l);
            self.gr.set(p.gain_r);
        }
        self.p = p;
    }

    fn width_neutral(&self) -> bool {
        self.width.is(1.0)
    }

    pub fn is_neutral(&self) -> bool {
        !self.p.crossfeed
            && self.p.virt == VirtualizerMode::Off
            && !self.p.mono
            && self.width_neutral()
            && self.gl.is(1.0)
            && self.gr.is(1.0)
    }

    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        if channels < 2 || self.is_neutral() {
            return;
        }
        let p = self.p;
        let dlen = self.delay.len();
        for f in buf.chunks_exact_mut(channels) {
            let (mut l, mut r) = (f[0], f[1]);
            if p.crossfeed {
                let k = self.xf_k.tick();
                let d = self.xf.run(&p.xf_lp, r - l) * k;
                l += d;
                r -= d;
            }
            if p.virt != VirtualizerMode::Off {
                let k = self.virt_k.tick();
                self.delay[self.dpos] = [l, r];
                let rd = (self.dpos + dlen - p.virt_delay) % dlen;
                let [dl, dr] = self.delay[rd];
                self.dpos = (self.dpos + 1) % dlen;
                match p.virt {
                    VirtualizerMode::Binaural => {
                        // Each ear hears the other channel delayed (interaural time) and
                        // low-passed (head shadow), minus the same share of its own
                        // channel so low frequencies keep their level.
                        let c = &p.virt_lp;
                        let fl = self.virt_lp[0].run(c, dr) - self.virt_lp[1].run(c, l);
                        let fr = self.virt_lp[2].run(c, dl) - self.virt_lp[3].run(c, r);
                        l += k * fl;
                        r += k * fr;
                    }
                    VirtualizerMode::Transaural => {
                        // Crosstalk cancellation above 200 Hz: subtract the delayed opposite channel.
                        l -= k * self.virt_hp[0].run(&p.virt_hp, dr);
                        r -= k * self.virt_hp[1].run(&p.virt_hp, dl);
                    }
                    VirtualizerMode::Off => {}
                }
            }
            if p.mono {
                let m = 0.5 * (l + r);
                l = m;
                r = m;
            } else if !self.width_neutral() {
                let w = self.width.tick();
                let m = 0.5 * (l + r);
                let s = 0.5 * (l - r) * w;
                l = m + s;
                r = m - s;
            }
            if !(self.gl.is(1.0) && self.gr.is(1.0)) {
                l *= self.gl.tick();
                r *= self.gr.tick();
            }
            f[0] = l;
            f[1] = r;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::SpatialConfig;

    #[test]
    fn crossfeed_dc_feed_level() {
        let k = crossfeed_k(6.0);
        // Left only at DC: left keeps 1 − k, right gets k.
        let ratio = 20.0 * ((1.0 - k) / k).log10();
        assert!((ratio - 6.0).abs() < 1e-4);
    }

    #[test]
    fn mono_signal_unchanged_by_crossfeed() {
        let mut c = SpatialConfig::default();
        c.crossfeed.enabled = true;
        let mut s = Spatial::new(48_000, 1);
        s.configure(SpatialParams::build(&c, 48_000), true);
        let mut buf: Vec<f32> = (0..2000)
            .flat_map(|i| {
                let v = (i as f32 * 0.03).sin() * 0.5;
                [v, v]
            })
            .collect();
        let orig = buf.clone();
        s.process(&mut buf, 2);
        assert_eq!(buf, orig);
    }

    #[test]
    fn balance_and_mono() {
        let c = SpatialConfig {
            balance: 0.5,
            ..SpatialConfig::default()
        };
        let mut s = Spatial::new(48_000, 1);
        s.configure(SpatialParams::build(&c, 48_000), true);
        let mut buf = vec![1.0f32, 1.0, 1.0, 1.0];
        s.process(&mut buf, 2);
        assert_eq!(buf, vec![0.5, 1.0, 0.5, 1.0]);
        let c = SpatialConfig {
            mono: true,
            ..SpatialConfig::default()
        };
        s.configure(SpatialParams::build(&c, 48_000), true);
        let mut buf = vec![1.0f32, 0.0];
        s.process(&mut buf, 2);
        assert_eq!(buf, vec![0.5, 0.5]);
    }
}
