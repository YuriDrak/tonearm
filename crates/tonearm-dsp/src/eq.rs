//! Equaliser design: graphic bands, parametric filters and the bass/tone
//! shelves as one list of biquads, the response curve UIs draw, and the
//! automatic preamp.

use crate::biquad::{Coefs, FilterKind, Width};
use crate::config::{DspConfig, ranges};

/// Bass boost shelf (strength 1 → +12 dB).
pub const BASS_BOOST_HZ: f64 = 90.0;
pub const BASS_BOOST_MAX_DB: f64 = 12.0;
pub const TONE_BASS_HZ: f64 = 150.0;
pub const TONE_TREBLE_HZ: f64 = 6000.0;

/// Which part of the chain a filter belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterGroup {
    Graphic,
    Parametric,
    Tone,
}

/// Every EQ-stage biquad in processing order: graphic, parametric, bass/tone.
pub fn filters(cfg: &DspConfig, rate: u32) -> Vec<(FilterGroup, Coefs)> {
    let fs = f64::from(rate);
    let mut out = Vec::new();
    if cfg.graphic.enabled {
        let q = f64::from(cfg.graphic.q());
        for (i, f) in cfg.graphic.bands().iter().enumerate() {
            let g = cfg.graphic.gains_db.get(i).copied().unwrap_or(0.0);
            let g = f64::from(ranges::BAND_GAIN_DB.clamp(g));
            out.push((
                FilterGroup::Graphic,
                Coefs::design(FilterKind::Peaking, f64::from(*f), g, Width::Q(q), fs),
            ));
        }
    }
    if cfg.parametric.enabled {
        for p in cfg
            .parametric
            .filters
            .iter()
            .filter(|p| p.enabled)
            .take(crate::config::MAX_PEQ_FILTERS)
        {
            let width = match (p.kind.is_shelf(), p.slope) {
                (true, Some(s)) => Width::Slope(f64::from(ranges::SHELF_SLOPE.clamp(s))),
                _ => Width::Q(f64::from(ranges::PEQ_Q.clamp(p.q))),
            };
            out.push((
                FilterGroup::Parametric,
                Coefs::design(
                    p.kind,
                    f64::from(ranges::PEQ_FREQ_HZ.clamp(p.freq_hz)),
                    f64::from(ranges::PEQ_GAIN_DB.clamp(p.gain_db)),
                    width,
                    fs,
                ),
            ));
        }
    }
    let t = &cfg.tone;
    if t.bass_boost > 0.0 {
        let g = f64::from(ranges::BASS_BOOST.clamp(t.bass_boost)) * BASS_BOOST_MAX_DB;
        out.push((
            FilterGroup::Tone,
            Coefs::design(FilterKind::LowShelf, BASS_BOOST_HZ, g, Width::Q(0.8), fs),
        ));
    }
    if t.bass_db != 0.0 {
        out.push((
            FilterGroup::Tone,
            Coefs::design(
                FilterKind::LowShelf,
                TONE_BASS_HZ,
                f64::from(ranges::TONE_DB.clamp(t.bass_db)),
                Width::Slope(1.0),
                fs,
            ),
        ));
    }
    if t.treble_db != 0.0 {
        out.push((
            FilterGroup::Tone,
            Coefs::design(
                FilterKind::HighShelf,
                TONE_TREBLE_HZ,
                f64::from(ranges::TONE_DB.clamp(t.treble_db)),
                Width::Slope(1.0),
                fs,
            ),
        ));
    }
    out
}

/// `n` log-spaced frequencies from `lo` to `hi`.
pub fn log_freqs(n: usize, lo: f64, hi: f64) -> Vec<f64> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![lo];
    }
    let (a, b) = (lo.ln(), hi.ln());
    (0..n)
        .map(|i| (a + (b - a) * i as f64 / (n - 1) as f64).exp())
        .collect()
}

/// Magnitude (dB) of a filter list at `freq`.
pub fn cascade_db(filters: &[Coefs], freq: f64, rate: f64) -> f64 {
    filters.iter().map(|c| c.response_db(freq, rate)).sum()
}

/// Combined EQ-stage response (graphic + parametric + tone, plus the manual
/// and automatic preamp) at `n` log-spaced points from 20 Hz to 20 kHz, as
/// `(frequency Hz, gain dB)`. Pure: UIs call it on every edit. `rate` is the
/// design rate (44.1 kHz in the reference UI).
pub fn response_curve(cfg: &DspConfig, rate: u32, n: usize) -> Vec<(f32, f32)> {
    let f: Vec<Coefs> = filters(cfg, rate).into_iter().map(|(_, c)| c).collect();
    let pre = preamp_db(cfg, rate);
    let fs = f64::from(rate);
    log_freqs(n, 20.0, 20_000.0_f64.min(fs * 0.49))
        .into_iter()
        .map(|x| (x as f32, (cascade_db(&f, x, fs) + f64::from(pre)) as f32))
        .collect()
}

/// Highest EQ boost (dB, ≥ 0) over the audible band.
pub fn max_boost_db(cfg: &DspConfig, rate: u32) -> f32 {
    let f: Vec<Coefs> = filters(cfg, rate).into_iter().map(|(_, c)| c).collect();
    if f.is_empty() {
        return 0.0;
    }
    let fs = f64::from(rate);
    log_freqs(512, 20.0, 20_000.0_f64.min(fs * 0.49))
        .into_iter()
        .map(|x| cascade_db(&f, x, fs))
        .fold(0.0, f64::max) as f32
}

/// Effective linked preamp in dB (manual gain, minus the EQ's highest boost
/// when the automatic preamp is on).
pub fn preamp_db(cfg: &DspConfig, rate: u32) -> f32 {
    let manual = ranges::PREAMP_DB.clamp(cfg.preamp.gain_db);
    if cfg.preamp.auto {
        manual - max_boost_db(cfg, rate)
    } else {
        manual
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_curve_is_zero() {
        let mut c = DspConfig::default();
        c.graphic.enabled = true;
        for (_, db) in response_curve(&c, 44_100, 64) {
            assert_eq!(db, 0.0);
        }
    }

    #[test]
    fn auto_preamp_cancels_peak() {
        let mut c = DspConfig::default();
        c.graphic.enabled = true;
        c.graphic.gains_db[5] = 6.0; // 1 kHz
        c.preamp.auto = true;
        let pre = preamp_db(&c, 48_000);
        assert!((pre + 6.0).abs() < 0.05, "{pre}");
        let peak = response_curve(&c, 48_000, 400)
            .into_iter()
            .map(|(_, d)| d)
            .fold(f32::MIN, f32::max);
        assert!(peak <= 0.01, "{peak}");
    }

    #[test]
    fn log_spacing() {
        let f = log_freqs(3, 20.0, 20_000.0);
        assert!((f[1] - 632.455).abs() < 0.01);
    }
}
