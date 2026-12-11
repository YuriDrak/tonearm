//! The fixed-rate processing chain and its lock-free parameter path.
//!
//! ```text
//! (ReplayGain, per voice in the engine) → preamp → graphic EQ → parametric EQ
//!   → bass/tone → compressor/expander/gate → crossfeed/virtualizer/width/mono/balance
//!   → volume boost → true-peak limiter
//! ```
//!
//! The limiter is always last. With the user's limiter off, a zero-latency
//! peak guard takes its place: unity gain (bit-exact) while the signal stays
//! within 0 dBFS, an instant gain reduction on an over and a smooth release,
//! so EQ boosts never hard-clip in the device. It adds no latency, so
//! switching it never misaligns the structural crossfade. The bypass runs
//! nothing at all.
//!
//! The control side compiles a [`DspConfig`] into a [`Plan`] (all trigonometry
//! and allocation happen there) and hands it over a bounded lock-free channel
//! (`std::sync::mpsc::sync_channel`, used only with `try_send`/`try_recv`).
//! The audio side sends the previous plan back so it is freed on the control
//! side: the audio thread never allocates or frees.
//!
//! A plan with the same *structure* (same stages on, same filter count, same
//! look-ahead) glides in place: gains and coefficients ramp over
//! [`GLIDE_MS`]. A structural change (profile switch, bypass, a stage turned
//! on/off) configures the standby processor and crossfades to it over
//! [`XFADE_MS`], so switching never produces a gap or a click.

use crate::MAX_CHANNELS;
use crate::biquad::{Biquad, Coefs};
use crate::config::{DspConfig, VirtualizerMode};
use crate::dynamics::{DynParams, Dynamics};
use crate::limiter::{Limiter, LimiterParams};
use crate::spatial::{Spatial, SpatialParams};
use crate::util::{Smoother, db_to_lin, time_coef};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};

/// Parameter glide for in-place changes.
pub const GLIDE_MS: f32 = 20.0;
/// Crossfade for structural changes and bypass.
pub const XFADE_MS: f32 = 30.0;
/// Most biquads in the EQ stage (31 graphic + 20 parametric + 3 tone).
pub const MAX_FILTERS: usize = 56;
/// Largest look-ahead supported (ms).
const MAX_LOOKAHEAD_MS: f32 = 10.0;
/// Soft-clip knee of the volume boost (−1 dBFS).
const BOOST_KNEE: f32 = 0.891;
/// Release of the headroom guard.
const GUARD_RELEASE_MS: f32 = 50.0;
/// Plans in flight between the two sides.
const IN_FLIGHT: usize = 4;

/// Compiled, fixed-size form of a profile for one sample rate.
#[derive(Debug, Clone)]
pub struct Plan {
    pub bypass: bool,
    pub preamp: [f32; MAX_CHANNELS],
    pub filters: [Coefs; MAX_FILTERS],
    pub nfilters: usize,
    pub dynamics: DynParams,
    pub spatial: SpatialParams,
    /// Linear boost gain (1.0 = off).
    pub boost: f32,
    pub limiter: LimiterParams,
}

impl Plan {
    /// The bypass plan: nothing runs.
    pub fn neutral() -> Plan {
        Plan {
            bypass: true,
            preamp: [1.0; MAX_CHANNELS],
            filters: [Coefs::IDENTITY; MAX_FILTERS],
            nfilters: 0,
            dynamics: DynParams::default(),
            spatial: SpatialParams::default(),
            boost: 1.0,
            limiter: LimiterParams::default(),
        }
    }

    pub fn compile(cfg: &DspConfig, rate: u32, bypass: bool) -> Plan {
        if bypass {
            return Plan::neutral();
        }
        let cfg = cfg.clamped();
        let mut p = Plan::neutral();
        p.bypass = false;
        let pre = crate::eq::preamp_db(&cfg, rate);
        for (c, g) in p.preamp.iter_mut().enumerate() {
            let side = match (cfg.preamp.linked, c) {
                (false, 0) => cfg.preamp.left_db,
                (false, 1) => cfg.preamp.right_db,
                _ => 0.0,
            };
            let db = pre + side;
            *g = if db == 0.0 { 1.0 } else { db_to_lin(db) };
        }
        for (i, (_, c)) in crate::eq::filters(&cfg, rate)
            .into_iter()
            .take(MAX_FILTERS)
            .enumerate()
        {
            p.filters[i] = c;
            p.nfilters = i + 1;
        }
        p.dynamics = DynParams::from_config(&cfg.dynamics, rate);
        p.spatial = SpatialParams::build(&cfg.spatial, rate);
        p.boost = if cfg.boost_mb > 0.0 {
            db_to_lin(cfg.boost_mb / 100.0)
        } else {
            1.0
        };
        let l = &cfg.limiter;
        p.limiter = LimiterParams {
            enabled: l.enabled,
            ceiling: db_to_lin(l.ceiling_db),
            release: time_coef(l.release_ms, rate),
            lookahead: ((l.lookahead_ms * 0.001 * rate as f32).round() as usize).max(1),
        };
        p
    }

    /// Whether running this plan leaves the signal untouched.
    pub fn is_neutral(&self) -> bool {
        self.preamp.iter().all(|&g| g == 1.0)
            && self.filters[..self.nfilters].iter().all(Coefs::is_identity)
            && !self.dynamics.active()
            && !self.spatial.crossfeed
            && self.spatial.virt == VirtualizerMode::Off
            && !self.spatial.mono
            && self.spatial.width == 1.0
            && self.spatial.gain_l == 1.0
            && self.spatial.gain_r == 1.0
            && self.boost == 1.0
            && !self.limiter.enabled
    }

    /// Changes in these need a crossfade rather than a glide.
    fn structure(&self) -> (bool, usize, bool, bool, VirtualizerMode, usize, bool, usize) {
        (
            self.bypass,
            self.nfilters,
            self.dynamics.active(),
            self.spatial.crossfeed,
            self.spatial.virt,
            usize::from(self.spatial.mono) | (usize::from(self.boost != 1.0) << 1),
            self.limiter.enabled,
            if self.limiter.enabled {
                self.limiter.lookahead
            } else {
                0
            },
        )
    }
}

/// Stage identifiers, for per-stage timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Preamp,
    Eq,
    Dynamics,
    Spatial,
    Boost,
    Limiter,
}

impl Stage {
    pub const ALL: [Stage; 6] = [
        Stage::Preamp,
        Stage::Eq,
        Stage::Dynamics,
        Stage::Spatial,
        Stage::Boost,
        Stage::Limiter,
    ];
}

/// One running instance of every stage.
#[derive(Debug, Clone)]
pub struct Processor {
    preamp: [Smoother; MAX_CHANNELS],
    filters: Vec<Biquad>,
    nfilters: usize,
    dynamics: Dynamics,
    spatial: Spatial,
    boost: Smoother,
    boost_on: bool,
    limiter: Limiter,
    guard: Guard,
}

/// Zero-latency over protection used when the limiter is off (see the
/// module docs). Real-time safe: arithmetic on two floats.
#[derive(Debug, Clone, Copy)]
struct Guard {
    gain: f32,
    release: f32,
}

impl Guard {
    fn new(rate: u32) -> Self {
        Guard {
            gain: 1.0,
            release: time_coef(GUARD_RELEASE_MS, rate),
        }
    }

    #[inline]
    fn process(&mut self, buf: &mut [f32], channels: usize) {
        for f in buf.chunks_exact_mut(channels) {
            let peak = f.iter().fold(0f32, |m, x| m.max(x.abs()));
            if self.gain < 1.0 {
                // Release toward unity; snap so the steady state is exact.
                self.gain = 1.0 - (1.0 - self.gain) * self.release;
                if self.gain > 1.0 - 1e-6 {
                    self.gain = 1.0;
                }
            }
            if peak * self.gain > 1.0 {
                self.gain = 1.0 / peak;
            }
            if self.gain < 1.0 {
                for x in f.iter_mut() {
                    *x *= self.gain;
                }
            }
        }
    }
}

impl Processor {
    pub fn new(rate: u32) -> Self {
        let glide = ((GLIDE_MS * 0.001 * rate as f32) as u32).max(1);
        Processor {
            preamp: [Smoother::new(1.0, glide); MAX_CHANNELS],
            filters: vec![Biquad::new(Coefs::IDENTITY, glide); MAX_FILTERS],
            nfilters: 0,
            dynamics: Dynamics::new(glide),
            spatial: Spatial::new(rate, glide),
            boost: Smoother::new(1.0, glide),
            boost_on: false,
            limiter: Limiter::new(
                (MAX_LOOKAHEAD_MS * 0.001 * rate as f32).ceil() as usize,
                glide,
            ),
            guard: Guard::new(rate),
        }
    }

    /// Applies `p`: gliding (`reset = false`) or jumping with cleared state.
    pub fn configure(&mut self, p: &Plan, reset: bool) {
        for (s, &g) in self.preamp.iter_mut().zip(&p.preamp) {
            if reset { s.reset(g) } else { s.set(g) }
        }
        for (i, f) in self.filters.iter_mut().enumerate() {
            let c = if i < p.nfilters {
                p.filters[i]
            } else {
                Coefs::IDENTITY
            };
            if reset { f.reset(c) } else { f.set(c) }
        }
        self.nfilters = p.nfilters;
        self.dynamics.configure(p.dynamics, reset);
        self.spatial.configure(p.spatial, reset);
        if reset {
            self.boost.reset(p.boost);
        } else {
            self.boost.set(p.boost);
        }
        self.boost_on = p.boost != 1.0;
        self.limiter.configure(p.limiter, reset);
    }

    /// Delay added by the limiter (frames).
    pub fn latency(&self) -> usize {
        self.limiter.latency()
    }

    pub fn run_stage(&mut self, stage: Stage, buf: &mut [f32], channels: usize) {
        match stage {
            Stage::Preamp => {
                let ch = channels.min(MAX_CHANNELS);
                if self.preamp[..ch].iter().all(|s| s.is(1.0)) {
                    return;
                }
                for f in buf.chunks_exact_mut(channels) {
                    for (x, s) in f[..ch].iter_mut().zip(self.preamp.iter_mut()) {
                        *x *= s.tick();
                    }
                }
            }
            Stage::Eq => {
                // Filters past `nfilters` may still be gliding to identity.
                for f in &mut self.filters {
                    f.process(buf, channels);
                }
            }
            Stage::Dynamics => self.dynamics.process(buf, channels),
            Stage::Spatial => self.spatial.process(buf, channels),
            Stage::Boost => {
                if !self.boost_on && self.boost.is(1.0) {
                    return;
                }
                for x in buf.iter_mut() {
                    let y = *x * self.boost.tick();
                    let a = y.abs();
                    *x = if a <= BOOST_KNEE {
                        y
                    } else {
                        let k = 1.0 - BOOST_KNEE;
                        (BOOST_KNEE + k * ((a - BOOST_KNEE) / k).tanh()).copysign(y)
                    };
                }
            }
            Stage::Limiter => {
                if self.limiter.enabled() {
                    self.limiter.process(buf, channels);
                } else {
                    self.guard.process(buf, channels);
                }
            }
        }
    }

    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        for s in Stage::ALL {
            self.run_stage(s, buf, channels);
        }
    }
}

/// Audio-thread side: owns two processors and receives plans.
#[derive(Debug)]
pub struct Chain {
    procs: [Processor; 2],
    active: usize,
    plan: Option<Box<Plan>>,
    rx: Receiver<Box<Plan>>,
    back: SyncSender<Box<Plan>>,
    xfade_left: usize,
    xfade_len: usize,
    scratch: Vec<f32>,
}

/// Largest block processed in one piece (longer buffers are split).
pub const MAX_BLOCK: usize = 4096;

impl Chain {
    /// Takes any newly arrived plan (call at least once per block).
    fn poll(&mut self) {
        if self.xfade_left > 0 {
            return; // finish the crossfade first; the newest plan waits in the channel
        }
        let mut newest = None;
        while let Ok(p) = self.rx.try_recv() {
            if let Some(old) = newest.replace(p) {
                self.give_back(old);
            }
        }
        let Some(p) = newest else { return };
        let same = self
            .plan
            .as_ref()
            .is_some_and(|cur| cur.structure() == p.structure());
        if same {
            self.procs[self.active].configure(&p, false);
        } else {
            let standby = 1 - self.active;
            self.procs[standby].configure(&p, true);
            self.xfade_left = self.xfade_len;
            self.active = standby;
        }
        if let Some(old) = self.plan.replace(p) {
            self.give_back(old);
        }
    }

    fn give_back(&mut self, p: Box<Plan>) {
        // The channel has room for every plan in flight; on a disconnected
        // control side the plan is leaked rather than freed here.
        if let Err(TrySendError::Full(p) | TrySendError::Disconnected(p)) = self.back.try_send(p) {
            std::mem::forget(p);
        }
    }

    /// Whether the chain currently leaves audio untouched.
    pub fn is_transparent(&self) -> bool {
        self.xfade_left == 0 && self.plan.as_ref().is_none_or(|p| p.is_neutral())
    }

    /// Processes interleaved audio in place.
    pub fn process(&mut self, buf: &mut [f32], channels: usize) {
        if channels == 0 {
            return;
        }
        self.poll();
        for piece in buf.chunks_mut(MAX_BLOCK * channels) {
            self.process_piece(piece, channels);
        }
    }

    fn process_piece(&mut self, buf: &mut [f32], channels: usize) {
        if self.xfade_left == 0 {
            if self.is_transparent() {
                return;
            }
            self.procs[self.active].process(buf, channels);
            return;
        }
        let old = 1 - self.active;
        let n = buf.len();
        self.scratch[..n].copy_from_slice(buf);
        self.procs[old].process(&mut self.scratch[..n], channels);
        self.procs[self.active].process(buf, channels);
        let len = self.xfade_len as f32;
        for (f, o) in buf
            .chunks_exact_mut(channels)
            .zip(self.scratch[..n].chunks_exact(channels))
        {
            let t = if self.xfade_left > 0 {
                self.xfade_left -= 1;
                1.0 - self.xfade_left as f32 / len
            } else {
                1.0
            };
            for (x, y) in f.iter_mut().zip(o) {
                *x = *y + (*x - *y) * t;
            }
        }
    }

    /// Delay the active processor adds (frames).
    pub fn latency(&self) -> usize {
        self.procs[self.active].latency()
    }

    /// Clears filter memories, dynamics and limiter look-ahead (a seek: the
    /// old audio must not ring into the new position). Finishes a pending
    /// crossfade. Real-time safe: no allocation.
    pub fn reset_state(&mut self) {
        self.xfade_left = 0;
        if let Some(p) = &self.plan {
            self.procs[self.active].configure(p, true);
        }
    }
}

/// Control side.
#[derive(Debug)]
pub struct DspControl {
    tx: SyncSender<Box<Plan>>,
    back: Receiver<Box<Plan>>,
    rate: u32,
    in_flight: usize,
    unsent: Option<Box<Plan>>,
}

impl DspControl {
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Sends a new profile (or bypass). Never blocks; if the audio side is
    /// not draining, the newest plan is kept and sent by [`DspControl::flush`].
    pub fn set(&mut self, cfg: &DspConfig, bypass: bool) {
        self.unsent = Some(Box::new(Plan::compile(cfg, self.rate, bypass)));
        self.flush();
    }

    /// Frees returned plans and retries an unsent one.
    pub fn flush(&mut self) {
        while let Ok(p) = self.back.try_recv() {
            drop(p);
            self.in_flight = self.in_flight.saturating_sub(1);
        }
        if self.in_flight >= IN_FLIGHT {
            return;
        }
        if let Some(p) = self.unsent.take() {
            match self.tx.try_send(p) {
                Ok(()) => self.in_flight += 1,
                Err(TrySendError::Full(p) | TrySendError::Disconnected(p)) => {
                    self.unsent = Some(p);
                }
            }
        }
    }
}

/// Creates the two sides for `rate`, starting from `cfg`.
pub fn chain(rate: u32, cfg: &DspConfig, bypass: bool) -> (DspControl, Chain) {
    let (tx, rx) = sync_channel(IN_FLIGHT);
    // One extra slot: the plan being replaced is returned while IN_FLIGHT are queued.
    let (back_tx, back_rx) = sync_channel(IN_FLIGHT + 2);
    let plan = Box::new(Plan::compile(cfg, rate, bypass));
    let mut procs = [Processor::new(rate), Processor::new(rate)];
    procs[0].configure(&plan, true);
    let xfade_len = ((XFADE_MS * 0.001 * rate as f32) as usize).max(1);
    (
        DspControl {
            tx,
            back: back_rx,
            rate,
            in_flight: 0,
            unsent: None,
        },
        Chain {
            procs,
            active: 0,
            plan: Some(plan),
            rx,
            back: back_tx,
            xfade_left: 0,
            xfade_len,
            scratch: vec![0.0; MAX_BLOCK * MAX_CHANNELS],
        },
    )
}
