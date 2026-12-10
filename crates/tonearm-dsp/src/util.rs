//! Small numeric helpers shared by the stages.

/// dB → linear amplitude.
#[inline]
pub fn db_to_lin(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// Linear amplitude → dB (−200 dB floor).
#[inline]
pub fn lin_to_db(lin: f32) -> f32 {
    if lin <= 1e-10 {
        -200.0
    } else {
        20.0 * lin.log10()
    }
}

/// One-pole smoothing coefficient for a time constant in ms.
pub fn time_coef(ms: f32, rate: u32) -> f32 {
    if ms <= 0.0 {
        0.0
    } else {
        (-1.0 / (ms * 0.001 * rate as f32)).exp()
    }
}

/// Linear ramp towards a target over a fixed number of samples.
///
/// When the ramp has finished, `value()` is exactly the target, so a neutral
/// target (1.0) lets callers skip the multiply and stay bit-exact.
#[derive(Debug, Clone, Copy)]
pub struct Smoother {
    value: f32,
    target: f32,
    step: f32,
    left: u32,
    len: u32,
}

impl Smoother {
    pub fn new(value: f32, len: u32) -> Self {
        Smoother {
            value,
            target: value,
            step: 0.0,
            left: 0,
            len: len.max(1),
        }
    }

    pub fn set_len(&mut self, len: u32) {
        self.len = len.max(1);
    }

    /// Starts gliding to `target` (no-op when already there).
    pub fn set(&mut self, target: f32) {
        if target == self.target {
            return;
        }
        self.target = target;
        self.left = self.len;
        self.step = (target - self.value) / self.len as f32;
    }

    /// Jumps to `target` (used when a stage is reconfigured offline).
    pub fn reset(&mut self, target: f32) {
        self.value = target;
        self.target = target;
        self.left = 0;
    }

    #[inline]
    pub fn tick(&mut self) -> f32 {
        if self.left > 0 {
            self.left -= 1;
            self.value = if self.left == 0 {
                self.target
            } else {
                self.value + self.step
            };
        }
        self.value
    }

    #[inline]
    pub fn ramping(&self) -> bool {
        self.left > 0
    }

    #[inline]
    pub fn value(&self) -> f32 {
        self.value
    }

    #[inline]
    pub fn target(&self) -> f32 {
        self.target
    }

    /// True when settled at `v`.
    #[inline]
    pub fn is(&self, v: f32) -> bool {
        self.left == 0 && self.value == v
    }
}

/// Flushes denormals to zero in recursive filter state.
#[inline]
pub fn undenormal(x: f64) -> f64 {
    if x.abs() < 1e-30 { 0.0 } else { x }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoother_lands_exactly() {
        let mut s = Smoother::new(1.0, 10);
        s.set(0.5);
        for _ in 0..9 {
            s.tick();
        }
        assert!(s.ramping());
        assert_eq!(s.tick(), 0.5);
        assert!(s.is(0.5));
        s.set(1.0);
        for _ in 0..10 {
            s.tick();
        }
        assert!(s.is(1.0));
    }

    #[test]
    fn db_roundtrip() {
        assert!((lin_to_db(db_to_lin(-6.0)) + 6.0).abs() < 1e-4);
        assert_eq!(db_to_lin(0.0), 1.0);
    }
}
