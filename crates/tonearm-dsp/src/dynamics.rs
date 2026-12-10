//! Compressor, downward expander and noise gate with one stereo-linked peak
//! detector, soft knees, and attack/release smoothing in the dB domain.

use crate::config::DynamicsConfig;
use crate::util::{Smoother, db_to_lin, lin_to_db, time_coef};

/// Gate attenuation when fully closed (dB) and the width of its transition.
const GATE_RANGE_DB: f32 = 80.0;
const GATE_KNEE_DB: f32 = 6.0;
/// Expander knee (fixed; the UI exposes the compressor knee only).
const EXP_KNEE_DB: f32 = 6.0;

/// Static parameters (designed on the control side).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DynParams {
    pub comp: bool,
    pub threshold_db: f32,
    pub ratio: f32,
    pub knee_db: f32,
    pub exp: bool,
    pub exp_threshold_db: f32,
    pub exp_ratio: f32,
    pub gate: bool,
    pub gate_threshold_db: f32,
    pub attack: f32,
    pub release: f32,
    pub pre_gain: f32,
    pub post_gain: f32,
}

impl Default for DynParams {
    fn default() -> Self {
        DynParams {
            comp: false,
            threshold_db: 0.0,
            ratio: 1.0,
            knee_db: 0.0,
            exp: false,
            exp_threshold_db: -90.0,
            exp_ratio: 1.0,
            gate: false,
            gate_threshold_db: -100.0,
            attack: 0.0,
            release: 0.0,
            pre_gain: 1.0,
            post_gain: 1.0,
        }
    }
}

impl DynParams {
    pub fn from_config(c: &DynamicsConfig, rate: u32) -> DynParams {
        let k = &c.compressor;
        DynParams {
            comp: k.enabled,
            threshold_db: k.threshold_db,
            ratio: k.ratio.max(1.0),
            knee_db: k.knee_db.max(0.0),
            exp: c.expander.enabled,
            exp_threshold_db: c.expander.threshold_db,
            exp_ratio: c.expander.ratio.max(1.0),
            gate: c.gate.enabled,
            gate_threshold_db: c.gate.threshold_db,
            attack: time_coef(k.attack_ms, rate),
            release: time_coef(k.release_ms, rate),
            pre_gain: if k.enabled {
                db_to_lin(k.pre_gain_db)
            } else {
                1.0
            },
            post_gain: if k.enabled {
                db_to_lin(k.post_gain_db)
            } else {
                1.0
            },
        }
    }

    pub fn active(&self) -> bool {
        self.comp || self.exp || self.gate
    }

    /// Static gain (dB, ≤ 0) for an input level in dB.
    pub fn gain_db(&self, x: f32) -> f32 {
        let mut g = 0.0;
        if self.comp {
            let (t, w, r) = (self.threshold_db, self.knee_db, self.ratio);
            let d = x - t;
            g += if 2.0 * d < -w {
                0.0
            } else if w > 0.0 && 2.0 * d.abs() <= w {
                (1.0 / r - 1.0) * (d + w / 2.0) * (d + w / 2.0) / (2.0 * w)
            } else {
                (1.0 / r - 1.0) * d
            };
        }
        if self.exp {
            let (t, w, r) = (self.exp_threshold_db, EXP_KNEE_DB, self.exp_ratio);
            let d = x - t;
            g += if 2.0 * d > w {
                0.0
            } else if 2.0 * d.abs() <= w {
                -(r - 1.0) * (d - w / 2.0) * (d - w / 2.0) / (2.0 * w)
            } else {
                (r - 1.0) * d
            };
        }
        if self.gate {
            let d = (x - self.gate_threshold_db) / GATE_KNEE_DB;
            g += d.clamp(-1.0, 0.0) * GATE_RANGE_DB;
        }
        g.max(-120.0)
    }
}

/// Running dynamics processor.
#[derive(Debug, Clone)]
pub struct Dynamics {
    p: DynParams,
    /// Smoothed gain in dB.
    env_db: f32,
    pre: Smoother,
    post: Smoother,
}

impl Dynamics {
    pub fn new(glide: u32) -> Self {
        Dynamics {
            p: DynParams::default(),
            env_db: 0.0,
            pre: Smoother::new(1.0, glide),
            post: Smoother::new(1.0, glide),
        }
    }

    pub fn configure(&mut self, p: DynParams, reset: bool) {
        self.p = p;
        if reset {
            self.env_db = 0.0;
            self.pre.reset(p.pre_gain);
            self.post.reset(p.post_gain);
        } else {
            self.pre.set(p.pre_gain);
            self.post.set(p.post_gain);
        }
    }

    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        if !self.p.active() {
            self.env_db = 0.0;
            return;
        }
        let p = self.p;
        for frame in buf.chunks_exact_mut(channels) {
            let pre = self.pre.tick();
            let post = self.post.tick();
            let mut peak = 0f32;
            for s in frame.iter_mut() {
                *s *= pre;
                peak = peak.max(s.abs());
            }
            let target = p.gain_db(lin_to_db(peak));
            let c = if target < self.env_db {
                p.attack
            } else {
                p.release
            };
            self.env_db = target + c * (self.env_db - target);
            let g = db_to_lin(self.env_db) * post;
            for s in frame.iter_mut() {
                *s *= g;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{CompressorConfig, DynamicsConfig, ExpanderConfig, GateConfig};

    fn params(knee: f32) -> DynParams {
        let c = DynamicsConfig {
            compressor: CompressorConfig {
                enabled: true,
                threshold_db: -20.0,
                ratio: 4.0,
                knee_db: knee,
                ..CompressorConfig::default()
            },
            ..DynamicsConfig::default()
        };
        DynParams::from_config(&c, 48_000)
    }

    #[test]
    fn compressor_static_curve() {
        let p = params(0.0);
        assert_eq!(p.gain_db(-30.0), 0.0);
        // 20 dB over threshold at 4:1 → 5 dB out, 15 dB reduction.
        assert!((p.gain_db(0.0) + 15.0).abs() < 1e-5);
        let k = params(10.0);
        // Inside the knee the reduction is between none and the hard curve.
        let g = k.gain_db(-20.0);
        assert!(g < 0.0 && g > -2.0, "{g}");
        assert_eq!(k.gain_db(-26.0), 0.0);
        assert!((k.gain_db(-10.0) - p.gain_db(-10.0)).abs() < 1e-5);
        // Continuous at the knee edges.
        assert!((k.gain_db(-15.0) - p.gain_db(-15.0)).abs() < 1e-4);
    }

    #[test]
    fn expander_and_gate() {
        let c = DynamicsConfig {
            expander: ExpanderConfig {
                enabled: true,
                threshold_db: -40.0,
                ratio: 2.0,
            },
            gate: GateConfig {
                enabled: true,
                threshold_db: -70.0,
            },
            ..DynamicsConfig::default()
        };
        let p = DynParams::from_config(&c, 48_000);
        assert_eq!(p.gain_db(-20.0), 0.0);
        assert!((p.gain_db(-50.0) + 10.0).abs() < 1e-4);
        assert!(p.gain_db(-80.0) < -80.0);
    }

    #[test]
    fn linked_reduction_is_equal_on_both_channels() {
        let mut d = Dynamics::new(1);
        d.configure(params(0.0), true);
        let mut buf = vec![0f32; 2 * 4800];
        for (i, f) in buf.as_chunks_mut::<2>().0.iter_mut().enumerate() {
            let s = (i as f32 * 0.05).sin();
            f[0] = s;
            f[1] = 0.1 * s;
        }
        let orig = buf.clone();
        d.process(&mut buf, 2);
        for (o, p) in orig
            .as_chunks::<2>()
            .0
            .iter()
            .zip(buf.as_chunks::<2>().0)
            .skip(100)
        {
            if o[0].abs() > 1e-3 {
                assert!((p[0] / o[0] - p[1] / o[1]).abs() < 1e-4);
            }
        }
    }
}
