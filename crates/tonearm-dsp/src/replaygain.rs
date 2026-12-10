//! ReplayGain / R128 gain resolution (spec A16 §4).
//!
//! ReplayGain 2.0 tags are relative to −18 LUFS; Opus `R128_*_GAIN` tags are
//! Q7.8 fixed point relative to −23 LUFS. Both are brought to the selected
//! target so mixed libraries play at the same loudness. The result is one
//! linear gain per track, applied per voice by the engine (before the mix,
//! so a crossfade between tracks with different gains is correct).

use crate::config::{Normalisation, ReplayGainConfig, ReplayGainMode};
use crate::util::db_to_lin;

/// Loudness gap between the two references.
const R128_OFFSET_DB: f32 = 5.0;

/// Tag values for one track. Gains in dB; peaks linear (1.0 = full scale).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct GainTags {
    pub track_gain_db: Option<f32>,
    pub track_peak: Option<f32>,
    pub album_gain_db: Option<f32>,
    pub album_peak: Option<f32>,
    /// Raw `R128_TRACK_GAIN` (Q7.8, relative to −23 LUFS).
    pub r128_track: Option<i16>,
    pub r128_album: Option<i16>,
}

/// How the track is being played (for `Auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlayContext {
    /// An album played in order.
    Album,
    #[default]
    Other,
}

/// What [`resolve`] chose, for display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Resolution {
    pub gain_db: f32,
    pub linear: f32,
    /// Which tag was used: `"track"`, `"album"`, `"fallback"` or `"off"`.
    pub source: &'static str,
    /// The gain was lowered to keep the peak under full scale.
    pub peak_limited: bool,
}

fn to_target(db_rg: Option<f32>, r128: Option<i16>, target: Normalisation) -> Option<f32> {
    let rg_ref = db_rg.or_else(|| r128.map(|q| f32::from(q) / 256.0 + R128_OFFSET_DB));
    rg_ref.map(|g| match target {
        Normalisation::Rg2 => g,
        Normalisation::R128 => g - R128_OFFSET_DB,
    })
}

/// Resolves the gain for one track.
pub fn resolve(cfg: &ReplayGainConfig, tags: &GainTags, ctx: PlayContext) -> Resolution {
    let off = Resolution {
        gain_db: 0.0,
        linear: 1.0,
        source: "off",
        peak_limited: false,
    };
    if cfg.mode == ReplayGainMode::Off {
        return off;
    }
    let track = to_target(tags.track_gain_db, tags.r128_track, cfg.target)
        .map(|g| (g, tags.track_peak, "track"));
    let album = to_target(tags.album_gain_db, tags.r128_album, cfg.target)
        .map(|g| (g, tags.album_peak, "album"));
    let chosen = match cfg.mode {
        ReplayGainMode::Off => None,
        ReplayGainMode::Track => track,
        ReplayGainMode::Album => album,
        ReplayGainMode::PreferAlbum => album.or(track),
        ReplayGainMode::PreferTrack => track.or(album),
        ReplayGainMode::Auto => match ctx {
            PlayContext::Album => album.or(track),
            PlayContext::Other => track.or(album),
        },
    };
    let (mut db, peak, source) = match chosen {
        Some((g, p, s)) => (g + cfg.preamp_db, p, s),
        None => (cfg.fallback_db, None, "fallback"),
    };
    let mut peak_limited = false;
    if cfg.prevent_clipping
        && let Some(p) = peak.filter(|p| *p > 0.0)
    {
        let max_db = -20.0 * p.log10();
        if db > max_db {
            db = max_db;
            peak_limited = true;
        }
    }
    if db == 0.0 {
        return Resolution { source, ..off };
    }
    Resolution {
        gain_db: db,
        linear: db_to_lin(db),
        source,
        peak_limited,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(mode: ReplayGainMode) -> ReplayGainConfig {
        ReplayGainConfig {
            mode,
            ..ReplayGainConfig::default()
        }
    }

    #[test]
    fn mode_selection() {
        let t = GainTags {
            track_gain_db: Some(-3.0),
            album_gain_db: Some(-5.0),
            ..GainTags::default()
        };
        assert_eq!(
            resolve(&cfg(ReplayGainMode::Off), &t, PlayContext::Album).linear,
            1.0
        );
        assert_eq!(
            resolve(&cfg(ReplayGainMode::Track), &t, PlayContext::Album).gain_db,
            -3.0
        );
        assert_eq!(
            resolve(&cfg(ReplayGainMode::Album), &t, PlayContext::Other).gain_db,
            -5.0
        );
        assert_eq!(
            resolve(&cfg(ReplayGainMode::Auto), &t, PlayContext::Album).gain_db,
            -5.0
        );
        assert_eq!(
            resolve(&cfg(ReplayGainMode::Auto), &t, PlayContext::Other).gain_db,
            -3.0
        );
        let only_track = GainTags {
            track_gain_db: Some(-2.0),
            ..GainTags::default()
        };
        let r = resolve(
            &cfg(ReplayGainMode::PreferAlbum),
            &only_track,
            PlayContext::Album,
        );
        assert_eq!((r.gain_db, r.source), (-2.0, "track"));
        let r = resolve(&cfg(ReplayGainMode::Album), &only_track, PlayContext::Album);
        assert_eq!(r.source, "fallback");
    }

    #[test]
    fn r128_and_rg_meet_at_the_same_loudness() {
        // A track measured at −13 LUFS: RG2 says −5 dB; R128 says −10 dB (Q7.8 = −2560).
        let rg = GainTags {
            track_gain_db: Some(-5.0),
            ..GainTags::default()
        };
        let opus = GainTags {
            r128_track: Some(-2560),
            ..GainTags::default()
        };
        for target in [Normalisation::Rg2, Normalisation::R128] {
            let c = ReplayGainConfig {
                mode: ReplayGainMode::Track,
                target,
                ..ReplayGainConfig::default()
            };
            let a = resolve(&c, &rg, PlayContext::Other).gain_db;
            let b = resolve(&c, &opus, PlayContext::Other).gain_db;
            assert!((a - b).abs() < 1e-5, "{target:?}: {a} vs {b}");
        }
    }

    #[test]
    fn peak_protection() {
        let t = GainTags {
            track_gain_db: Some(6.0),
            track_peak: Some(0.8),
            ..GainTags::default()
        };
        let r = resolve(&cfg(ReplayGainMode::Track), &t, PlayContext::Other);
        assert!(r.peak_limited);
        assert!((r.linear * 0.8 - 1.0).abs() < 1e-4);
        let c = ReplayGainConfig {
            mode: ReplayGainMode::Track,
            prevent_clipping: false,
            preamp_db: 1.0,
            ..ReplayGainConfig::default()
        };
        assert_eq!(resolve(&c, &t, PlayContext::Other).gain_db, 7.0);
    }
}
