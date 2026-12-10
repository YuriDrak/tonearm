//! Fade curves and transition settings (spec A16 §5).

/// Curve shapes offered by the transitions settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Curve {
    /// No fade: the track plays at full volume (fade-out) or starts at full volume (fade-in).
    Disabled,
    #[default]
    Linear,
    /// Equal-power (sine/cosine), the usual choice for musical crossfades.
    Smooth,
    /// Fade-out: slow at first, then a quick drop. Fade-in: quick rise, then slow.
    Bungee,
    /// Volume stays constant (overlap without volume change, "mix-only").
    Flat,
}

/// Gain for a fade-in at progress `t` (0 → 1).
pub fn fade_in(c: Curve, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match c {
        Curve::Disabled | Curve::Flat => 1.0,
        Curve::Linear => t,
        Curve::Smooth => (t * std::f32::consts::FRAC_PI_2).sin(),
        Curve::Bungee => 1.0 - (1.0 - t) * (1.0 - t),
    }
}

/// Gain for a fade-out at progress `t` (0 → 1).
pub fn fade_out(c: Curve, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    match c {
        Curve::Disabled | Curve::Flat => 1.0,
        Curve::Linear => 1.0 - t,
        Curve::Smooth => (t * std::f32::consts::FRAC_PI_2).cos(),
        Curve::Bungee => 1.0 - t * t,
    }
}

/// User-facing transition settings (A16 §5).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Transitions {
    /// Overlap adjacent tracks (when the next item allows it).
    pub crossfade: bool,
    pub fade_out_ms: u32,
    pub fade_in_ms: u32,
    pub out_curve: Curve,
    pub in_curve: Curve,
    /// Short fade on pause, resume, seek and manual skip ("Fade in/out" settings).
    pub transport_fade_ms: u32,
    /// Smart fades: crossfade at the analysed break points (quiet tail of the
    /// outgoing track, first sound of the incoming one) instead of the file edges.
    pub smart: bool,
}

impl Default for Transitions {
    fn default() -> Self {
        Transitions {
            crossfade: false,
            fade_out_ms: 6_000,
            fade_in_ms: 6_000,
            out_curve: Curve::Smooth,
            in_curve: Curve::Smooth,
            // Long enough to avoid clicks, short enough to feel instant.
            transport_fade_ms: 12,
            smart: false,
        }
    }
}

/// A gain ramp over a fixed number of frames.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Envelope {
    pub curve: Curve,
    pub fade_in: bool,
    pub total: u64,
    pub done: u64,
}

impl Envelope {
    pub fn new(curve: Curve, fade_in: bool, total: u64) -> Self {
        Envelope {
            curve,
            fade_in,
            total: total.max(1),
            done: 0,
        }
    }

    /// Gain for the next frame; advances the envelope.
    #[inline]
    pub fn next(&mut self) -> f32 {
        let t = self.done as f32 / self.total as f32;
        self.done = (self.done + 1).min(self.total);
        if self.fade_in {
            fade_in(self.curve, t)
        } else {
            fade_out(self.curve, t)
        }
    }

    pub fn finished(&self) -> bool {
        self.done >= self.total
    }

    /// Gain once finished.
    pub fn final_gain(&self) -> f32 {
        if self.fade_in {
            fade_in(self.curve, 1.0)
        } else {
            fade_out(self.curve, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_have_expected_endpoints_and_shapes() {
        for c in [Curve::Linear, Curve::Smooth, Curve::Bungee] {
            assert_eq!(fade_in(c, 0.0), 0.0);
            assert!((fade_in(c, 1.0) - 1.0).abs() < 1e-6);
            assert_eq!(fade_out(c, 0.0), 1.0);
            assert!(fade_out(c, 1.0).abs() < 1e-6);
        }
        // Equal power: in² + out² = 1 at every point.
        for i in 0..=10 {
            let t = i as f32 / 10.0;
            let p = fade_in(Curve::Smooth, t).powi(2) + fade_out(Curve::Smooth, t).powi(2);
            assert!((p - 1.0).abs() < 1e-5);
        }
        // Bungee out: slow first (above linear), quick drop later.
        assert!(fade_out(Curve::Bungee, 0.3) > fade_out(Curve::Linear, 0.3));
        assert_eq!(fade_out(Curve::Flat, 0.5), 1.0);
        assert_eq!(fade_in(Curve::Disabled, 0.0), 1.0);
    }

    #[test]
    fn envelope_reaches_its_end() {
        let mut e = Envelope::new(Curve::Linear, true, 4);
        let g: Vec<f32> = (0..6).map(|_| e.next()).collect();
        assert_eq!(&g[..4], &[0.0, 0.25, 0.5, 0.75]);
        assert!(e.finished());
        assert_eq!(e.final_gain(), 1.0);
    }
}
