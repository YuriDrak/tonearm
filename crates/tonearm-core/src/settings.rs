//! Typed settings schema. Values are stored as JSON by `tonearm-library`;
//! keys, types, defaults and scope are defined here, once, for every frontend.
//!
//! Only settings needed by implemented slices are declared; later slices add
//! keys next to the features that use them.

use serde::{Serialize, de::DeserializeOwned};
use std::marker::PhantomData;

/// Whether a setting follows the user to other devices (via backup) or stays on this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Synced,
    Device,
}

impl Scope {
    pub fn as_str(self) -> &'static str {
        match self {
            Scope::Synced => "synced",
            Scope::Device => "device",
        }
    }
}

/// A typed setting key.
#[derive(Debug)]
pub struct Key<T> {
    pub name: &'static str,
    pub scope: Scope,
    default: fn() -> T,
    validate: fn(&T) -> bool,
    _t: PhantomData<fn() -> T>,
}

impl<T: Serialize + DeserializeOwned> Key<T> {
    pub const fn new(
        name: &'static str,
        scope: Scope,
        default: fn() -> T,
        validate: fn(&T) -> bool,
    ) -> Self {
        Key {
            name,
            scope,
            default,
            validate,
            _t: PhantomData,
        }
    }
    pub fn default_value(&self) -> T {
        (self.default)()
    }
    pub fn is_valid(&self, v: &T) -> bool {
        (self.validate)(v)
    }
}

fn any<T>(_: &T) -> bool {
    true
}

/// Percentage of a track that must be heard to count as played (A09 §F9.1).
pub const PLAYED_THRESHOLD_PCT: Key<u8> = Key::new(
    "history.played_threshold_pct",
    Scope::Synced,
    || 50,
    |v| (1..=100).contains(v),
);
/// Seconds after which a manual skip counts as listened rather than skipped.
pub const SKIP_THRESHOLD_S: Key<u32> = Key::new(
    "history.skip_threshold_s",
    Scope::Synced,
    || 10,
    |v| *v <= 600,
);
/// Minimum track length for which a resume point is stored (A09 §F9.2).
pub const MIN_RESUME_TRACK_S: Key<u32> =
    Key::new("history.min_resume_track_s", Scope::Synced, || 600, any);
/// Number of queues kept (A03 §3: last 15).
pub const QUEUES_RETAINED: Key<u32> = Key::new(
    "queue.retained",
    Scope::Synced,
    || 15,
    |v| (1..=100).contains(v),
);
/// Leading articles ignored when sorting.
pub const SORT_ARTICLES: Key<Vec<String>> = Key::new(
    "library.sort_articles",
    Scope::Synced,
    || {
        crate::text::DEFAULT_ARTICLES
            .iter()
            .map(|s| (*s).to_owned())
            .collect()
    },
    any,
);
/// Remove albums/artists/genres left without tracks after a sync (A01 §5.2).
pub const PRUNE_EMPTY_AFTER_SYNC: Key<bool> = Key::new(
    "library.prune_empty_after_sync",
    Scope::Synced,
    || true,
    any,
);
/// Disable automatic library sync globally (A01 §5.1).
pub const AUTO_SYNC_DISABLED: Key<bool> =
    Key::new("library.auto_sync_disabled", Scope::Device, || false, any);

// --- Audio processing and playback (spec A16, A03 §6–7) -------------------

/// Global processing bypass: every output plays bit-perfect (A16.1).
pub const DSP_GLOBAL_BYPASS: Key<bool> =
    Key::new("dsp.global_bypass", Scope::Device, || false, any);
/// Output whose profile is active (`kind:name`, set by the platform).
pub const DSP_ACTIVE_OUTPUT: Key<String> = Key::new(
    "dsp.active_output",
    Scope::Device,
    || "default".to_owned(),
    |v| !v.is_empty() && v.len() <= 200,
);

/// Skip silence (A16.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkipSilence {
    #[default]
    Off,
    On,
    /// Only while an audiobook plays.
    AudiobooksOnly,
}

pub const DSP_SKIP_SILENCE: Key<SkipSilence> =
    Key::new("dsp.skip_silence", Scope::Device, SkipSilence::default, any);

/// Playback speed, 0.5–3.0 (A16.9; range ours, UNKNOWNS DSP-10).
pub const PLAYBACK_SPEED: Key<f32> = Key::new(
    "playback.speed",
    Scope::Device,
    || 1.0,
    |v| crate::dsp::config::ranges::SPEED.contains(*v),
);
/// Pitch shift in semitones, ±12.
pub const PLAYBACK_PITCH: Key<f32> = Key::new(
    "playback.pitch_semitones",
    Scope::Device,
    || 0.0,
    |v| crate::dsp::config::ranges::PITCH_SEMITONES.contains(*v),
);

/// Fade curves offered by the transition settings (spec A16 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FadeCurve {
    Disabled,
    Linear,
    #[default]
    Smooth,
    Bungee,
    Flat,
}

/// Crossfade and transport fades (A03 §6, A16 §5).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TransitionSettings {
    pub crossfade: bool,
    pub fade_in_ms: u32,
    pub fade_out_ms: u32,
    pub in_curve: FadeCurve,
    pub out_curve: FadeCurve,
    pub transport_fade_ms: u32,
    pub smart: bool,
}

impl Default for TransitionSettings {
    fn default() -> Self {
        TransitionSettings {
            crossfade: false,
            fade_in_ms: 6_000,
            fade_out_ms: 6_000,
            in_curve: FadeCurve::Smooth,
            out_curve: FadeCurve::Smooth,
            transport_fade_ms: 12,
            smart: false,
        }
    }
}

pub const PLAYBACK_TRANSITIONS: Key<TransitionSettings> = Key::new(
    "playback.transitions",
    Scope::Synced,
    TransitionSettings::default,
    |t| t.fade_in_ms <= 20_000 && t.fade_out_ms <= 20_000 && t.transport_fade_ms <= 500,
);

/// Output format stage (A16.8). Applies when the output is (re)opened.
pub const OUTPUT_FORMAT: Key<crate::dsp::output_format::OutputFormat> =
    Key::new("output.format", Scope::Device, Default::default, |f| {
        let ok = |r: Option<u32>| r.is_none_or(|r| (8_000..=768_000).contains(&r));
        ok(f.max_rate) && ok(f.fixed_rate)
    });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        assert!(PLAYED_THRESHOLD_PCT.is_valid(&PLAYED_THRESHOLD_PCT.default_value()));
        assert!(SKIP_THRESHOLD_S.is_valid(&SKIP_THRESHOLD_S.default_value()));
        assert!(QUEUES_RETAINED.is_valid(&QUEUES_RETAINED.default_value()));
        assert_eq!(QUEUES_RETAINED.default_value(), 15);
        assert!(!PLAYED_THRESHOLD_PCT.is_valid(&0));
        assert!(SORT_ARTICLES.default_value().contains(&"the".to_owned()));
        assert!(PLAYBACK_SPEED.is_valid(&PLAYBACK_SPEED.default_value()));
        assert!(!PLAYBACK_SPEED.is_valid(&4.0));
        assert!(!PLAYBACK_PITCH.is_valid(&13.0));
        assert!(PLAYBACK_TRANSITIONS.is_valid(&PLAYBACK_TRANSITIONS.default_value()));
        assert!(OUTPUT_FORMAT.is_valid(&OUTPUT_FORMAT.default_value()));
        assert!(DSP_ACTIVE_OUTPUT.is_valid(&DSP_ACTIVE_OUTPUT.default_value()));
    }
}
